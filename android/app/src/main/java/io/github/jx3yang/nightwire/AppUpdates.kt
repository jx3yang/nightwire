package io.github.jx3yang.nightwire

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.content.res.ColorStateList
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.widget.ProgressBar
import android.widget.TextView
import org.json.JSONObject
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.lang.ref.WeakReference
import java.security.MessageDigest
import java.util.Base64
import java.util.Locale
import kotlin.concurrent.thread

/** Bound to one paired host. Only the user's Install tap starts a download. */
internal class AppUpdates(private val activity: Activity, private val host: Host) : AutoCloseable {
    interface Host {
        fun request(body: JSONObject): JSONObject
        fun available(versionCode: Int, versionName: String)
        fun message(message: String)
        fun kit(): Kit
        fun loadBuild(done: (String?) -> Unit) = done(null)
        fun saveBuild(id: String?, done: (Boolean) -> Unit) = done(true)
        fun beforeInstall(done: (Boolean) -> Unit) = done(true)
    }

    // Android may respond during an activity recreation. Keep only the OS
    // confirmation and a weak reference to the current window across rotations.
    private companion object {
        const val RESULT = "io.github.jx3yang.nightwire.INSTALL_RESULT"
        const val SESSION = "io.github.jx3yang.nightwire.INSTALL_SESSION"
        const val CHUNK = 512 * 1024
        const val MAX_APK = 256 * 1024 * 1024
        var active: WeakReference<AppUpdates>? = null
        var installing = -1
        var confirmation: Intent? = null
        var result: String? = null
    }

    internal class Identity<T>(val app: String, val code: Long, val name: String?, val signers: Set<T>)

    internal data class Release(
        val code: Int, val name: String, val hash: String, val size: Int, val notes: String
    ) {
        companion object {
            fun parse(info: JSONObject): Release? {
                if (info.opt("status") == "unavailable") return null
                require(info.opt("status") == "available")
                fun positive(key: String, max: Int): Int {
                    val value = info.get(key)
                    require(value is Int && value in 1..max || value is Long && value in 1..max.toLong())
                    return (value as Number).toInt()
                }
                val code = positive("version_code", Int.MAX_VALUE)
                val size = positive("size", MAX_APK)
                val name = info.get("version_name") as String
                val hash = info.get("sha256") as String
                val notes = info.opt("notes") as? String ?: ""
                require(name.isNotBlank() && name.none { it.isISOControl() } && name.toByteArray().size <= 128)
                require(notes.toByteArray().size <= 4096 && hash.matches(Regex("[0-9a-f]{64}")))
                return Release(code, name, hash, size, notes)
            }
        }

        fun <T> verify(current: Identity<T>, candidate: Identity<T>) {
            if (candidate.app != current.app || candidate.code != code.toLong()
                || candidate.code <= current.code || candidate.name != name
                || current.signers.isEmpty() || current.signers != candidate.signers)
                throw SecurityException()
        }

        fun fetch(file: File, request: (JSONObject) -> JSONObject, progress: (Int) -> Unit) {
            val digest = MessageDigest.getInstance("SHA-256")
            file.outputStream().use { out ->
                var at = 0
                var previous = -1
                while (at < size) {
                    if (Thread.currentThread().isInterrupted) throw InterruptedException()
                    val reply = request(JSONObject().put("op", "android_apk")
                        .put("sha256", hash).put("offset", at))
                    val offset = reply.get("offset")
                    require(reply.opt("status") == "available" && reply.opt("sha256") == hash)
                    require(offset == at || offset == at.toLong())
                    val count = minOf(CHUNK, size - at)
                    val data = reply.get("data") as String
                    require(data.length == ((count + 2) / 3) * 4)
                    val chunk = Base64.getDecoder().decode(data)
                    require(chunk.size == count)
                    out.write(chunk)
                    digest.update(chunk)
                    at += count
                    val value = (at * 100L / size).toInt()
                    if (value != previous) progress(value)
                    previous = value
                }
            }
            checkDigest(digest)
        }

        // Verify the exact bytes handed to Android too. The temporary cache
        // file might be evicted or changed after inspecting its signing info.
        fun copyVerified(input: InputStream, output: OutputStream) {
            val digest = MessageDigest.getInstance("SHA-256")
            val block = ByteArray(64 * 1024)
            var remaining = size
            while (remaining > 0) {
                if (Thread.currentThread().isInterrupted) throw InterruptedException()
                val n = input.read(block, 0, minOf(block.size, remaining))
                if (n <= 0) throw SecurityException()
                digest.update(block, 0, n)
                output.write(block, 0, n)
                remaining -= n
            }
            if (input.read() != -1) throw SecurityException()
            checkDigest(digest)
        }

        private fun checkDigest(digest: MessageDigest) {
            val expected = ByteArray(32) { i -> hash.substring(i * 2, i * 2 + 2).toInt(16).toByte() }
            if (!MessageDigest.isEqual(digest.digest(), expected)) throw SecurityException()
        }
    }

    private var closed = false
    private var foreground = false
    private var showOffer = false
    private var nextCheck = 0L
    private var announced = 0
    private var staged = -1
    private var savingDraft = false
    private var work: Thread? = null
    private val main = Handler(Looper.getMainLooper())
    private val poll = Runnable { pollBuild() }
    private var building: AndroidBuild? = null
    private var loadingBuild = true
    private var savingBuild = false
    private var afterLoad: (() -> Unit)? = null
    private var buildText = ""
    private var waiting: Release? = null
    private var downloading = false
    private var sheet: ChatSheet? = null
    private var progress: ProgressBar? = null
    private var label: TextView? = null
    private var percent = 0
    private val packages get() = activity.packageManager
    private val installer get() = packages.packageInstaller

    init {
        active = WeakReference(this)
        host.loadBuild { id ->
            if (closed) return@loadBuild
            loadingBuild = false
            building = AndroidBuild.recover(id)
            if (building != null) buildText = "Checking the previous build on this PC…"
            if (foreground) resumeBuild()
        }
    }

    private fun latest(): Release? = Release.parse(host.request(JSONObject().put("op", "android_update")))

    @Suppress("DEPRECATION")
    private fun installed(): PackageInfo =
        packages.getPackageInfo(activity.packageName, PackageManager.GET_SIGNING_CERTIFICATES)

    /** Share any pending check. No background service, timer or idle worker. */
    fun check(explicit: Boolean) {
        if (closed || !foreground) return
        if (loadingBuild) {
            // A tap during startup must take precedence over silent discovery.
            if (explicit || afterLoad == null) afterLoad = { check(explicit) }
            return
        }
        if (explicit) clearFinishedSession()
        if (installing != -1 || waiting != null) {
            if (explicit) host.message("An update is already in progress.")
            return
        }
        if (sheet?.isShowing == true) return
        if (building != null) {
            if (explicit) showBuild()
            return
        }
        if (downloading) {
            if (explicit) showProgress()
            return
        }
        if (work != null) {
            showOffer = showOffer || explicit
            return
        }
        val now = SystemClock.elapsedRealtime()
        if (!explicit && now < nextCheck) return
        nextCheck = now + 60_000
        showOffer = explicit
        if (explicit) host.message("Checking for Android updates…")
        work = thread(name = "Nightwire update check") {
            try {
                val release = latest()
                val current = installed().longVersionCode
                post {
                    work = null
                    if (release != null && release.code > current) {
                        if (announced != release.code) host.available(release.code, release.name)
                        announced = release.code
                        if (showOffer && foreground) offer(release)
                    } else if (showOffer && foreground) {
                        host.message(if (release == null) "No Android build is published on this host."
                                     else "You’re running the latest Android build.")
                    }
                }
            } catch (_: Exception) {
                post {
                    work = null
                    if (showOffer && foreground) host.message("Couldn’t check this host for updates.")
                }
            }
        }
    }

    private fun post(callback: () -> Unit) {
        val task = Thread.currentThread()
        activity.runOnUiThread { if (!closed && task === work) callback() }
    }

    /** The Settings action explicitly authorizes installation of this build only. */
    fun build() {
        if (closed || !foreground || sheet?.isShowing == true) return
        if (loadingBuild) {
            afterLoad = ::build
            return
        }
        clearFinishedSession()
        if (downloading || waiting != null || installing != -1 || building != null) {
            check(true)
            return
        }
        cancel() // Supersede an idle discovery request.
        val job = AndroidBuild()
        building = job
        savingBuild = true
        buildText = "Requesting a build from the local checkout…"
        showBuild()
        host.saveBuild(job.key) { saved ->
            if (closed || building !== job) return@saveBuild
            savingBuild = false
            if (saved) pollBuild()
            else {
                cancel()
                host.message("Couldn’t save the build request. Check free space on your phone and try again.")
            }
        }
    }

    private fun showBuild() {
        val job = building ?: return
        val kit = host.kit()
        sheet = ChatSheet(kit, if (job.installWhenReady) "Build and install" else "Build in progress").apply {
            label = kit.text(buildText, 14, kit.accent).also { body.addView(it, -1, -2) }
            if (job.installWhenReady) {
                text("Nightwire will install the verified build when ready. Your agents keep running on the PC.")
            } else {
                text("Nightwire reconnected to your earlier build. You’ll be notified when it’s ready.")
                choice("Install when ready") { job.installWhenReady = true }
            }
            choice("Keep working") {}
            choice("Stop waiting") {
                this@AppUpdates.cancel()
                host.message("The PC can finish the build. Check for updates to install it later.")
            }
            show()
        }
    }

    private fun resumeBuild() {
        if (loadingBuild) return
        val action = afterLoad
        afterLoad = null
        action?.invoke()
        pollBuild()
    }

    private fun pollBuild() {
        val job = building ?: return
        if (closed || !foreground || savingBuild || work != null) return
        work = thread(name = "Nightwire build") {
            val state = try { job.poll(host::request) { installed().longVersionCode } }
            catch (error: Rejected) {
                if (error.code == 401 || error.code == 403)
                    AndroidBuild.Failed("The PC rejected this pairing. Pair it again to check for updates.")
                else AndroidBuild.Waiting("Waiting for the PC to accept requests…", 15_000)
            }
            catch (_: java.io.IOException) { AndroidBuild.Waiting("Reconnecting to the PC…", 15_000) }
            catch (_: Exception) { AndroidBuild.Failed("Couldn’t verify this build. Check for updates to try again.") }
            post {
                work = null
                if (!foreground || building !== job) return@post
                if (state is AndroidBuild.Waiting) {
                    buildText = state.text
                    label?.text = buildText
                    main.postDelayed(poll, state.delayMs)
                } else {
                    cancel()
                    if (state is AndroidBuild.Ready) {
                        if (job.installWhenReady) beginInstall(state.release)
                        else {
                            announced = state.release.code
                            host.available(state.release.code, state.release.name)
                            offer(state.release)
                        }
                    }
                    if (state is AndroidBuild.Failed) host.message(state.message)
                }
            }
        }
    }

    private fun offer(release: Release) {
        val kit = host.kit()
        sheet = ChatSheet(kit, "Nightwire " + release.name).apply {
            text(String.format(Locale.US, "Build %d   ·   %.1f MiB", release.code, release.size / 1048576.0), kit.accent)
            if (release.notes.isNotEmpty()) text(release.notes, kit.text)
            text("Android may ask for confirmation. Your agents keep running on the host.", kit.muted)
            choice("Download and install") { beginInstall(release) }
            choice("Later", false) {}
            show()
        }
    }

    private fun beginInstall(release: Release) {
        if (packages.canRequestPackageInstalls()) {
            download(release)
        } else {
            waiting = release
            try {
                activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.fromParts("package", activity.packageName, null)))
            } catch (_: RuntimeException) {
                waiting = null
                host.message("Allow Nightwire to install unknown apps in Android settings.")
            }
        }
    }

    private fun showProgress() {
        val kit = host.kit()
        sheet = ChatSheet(kit, "Updating Nightwire").apply {
            label = kit.text("", 14, kit.text).also {
                it.setPadding(kit.dp(6), kit.dp(6), kit.dp(6), kit.dp(8))
                body.addView(it, -1, -2)
            }
            progress = ProgressBar(activity, null, android.R.attr.progressBarStyleHorizontal).also {
                it.progressTintList = ColorStateList.valueOf(kit.accent)
                body.addView(it, -1, kit.dp(16))
            }
            showPercent(percent)
            choice("Keep working", false) {}
            choice("Cancel download", false) { this@AppUpdates.cancel() }
            show()
        }
    }

    private fun showPercent(value: Int) {
        percent = value
        progress?.progress = value
        label?.text = if (value == 100) "Verifying the signed package…" else "Downloading $value%"
    }

    private fun cancel(keepReceipt: Boolean = false) {
        main.removeCallbacks(poll)
        if (!keepReceipt && building != null) host.saveBuild(null) {}
        building = null
        savingBuild = false
        savingDraft = false
        work?.interrupt()
        work = null
        downloading = false
        if (staged != -1) abandon(staged)
        staged = -1
        sheet?.dismiss()
        sheet = null
        progress = null
        label = null
    }

    private fun download(release: Release) {
        if (closed || work != null) return
        downloading = true
        percent = 0
        showProgress()
        work = thread(name = "Nightwire download") {
            try {
                val file = File.createTempFile("nw-update-", ".apk", activity.cacheDir)
                val id = try {
                    release.fetch(file, host::request) { value -> post { showPercent(value) } }
                    if (Thread.currentThread().isInterrupted) throw InterruptedException()
                    verifyIdentity(release, file)
                    require(latest() == release)
                    stage(file, release)
                } finally {
                    file.delete()
                }
                val task = Thread.currentThread()
                activity.runOnUiThread {
                    if (closed || task !== work) {
                        abandon(id)
                    } else {
                        work = null
                        staged = id
                        if (foreground) commit()
                    }
                }
            } catch (e: Exception) {
                post {
                    cancel()
                    host.message(if (e is SecurityException)
                        "The download failed Nightwire’s identity or integrity check."
                    else "Couldn’t prepare the update. Check the connection, free space and latest build.")
                }
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun verifyIdentity(release: Release, file: File) {
        fun identity(info: PackageInfo) = Identity(
            info.packageName, info.longVersionCode, info.versionName,
            info.signingInfo?.apkContentsSigners?.toSet().orEmpty()
        )
        val apk = packages.getPackageArchiveInfo(file.path, PackageManager.GET_SIGNING_CERTIFICATES)
            ?: throw SecurityException()
        release.verify(identity(installed()), identity(apk))
    }

    private fun abandon(id: Int) {
        runCatching { installer.abandonSession(id) }
    }

    private fun stage(file: File, release: Release): Int {
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        params.setAppPackageName(activity.packageName)
        params.setSize(release.size.toLong())
        if (Build.VERSION.SDK_INT >= 31)
            params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        val id = installer.createSession(params)
        try {
            installer.openSession(id).use { session ->
                session.openWrite("base.apk", 0, release.size.toLong()).use { output ->
                    file.inputStream().use { release.copyVerified(it, output) }
                    session.fsync(output)
                }
            }
            return id
        } catch (e: Exception) {
            abandon(id)
            throw e
        }
    }

    // Only commit from the same foreground host after preserving the draft.
    private fun commit() {
        val id = staged
        if (closed || !foreground || id == -1 || savingDraft) return
        savingDraft = true
        label?.text = "Saving your draft…"
        host.beforeInstall { saved ->
            if (closed || staged != id) return@beforeInstall
            savingDraft = false
            if (!saved) {
                cancel()
                host.message("Couldn’t save your draft. Check free space before installing.")
            } else if (foreground) install(id)
        }
    }

    private fun install(id: Int) {
        staged = -1
        downloading = false
        sheet?.dismiss()
        try {
            installer.openSession(id).use { session ->
                val intent = Intent(activity, InstallReceiver::class.java).setAction(RESULT).putExtra(SESSION, id)
                var flags = PendingIntent.FLAG_UPDATE_CURRENT
                if (Build.VERSION.SDK_INT >= 31) flags = flags or PendingIntent.FLAG_MUTABLE
                val sink = PendingIntent.getBroadcast(activity, id, intent, flags)
                installing = id
                session.commit(sink.intentSender)
            }
            host.message("Installing the verified update…")
        } catch (_: Exception) {
            installing = -1
            abandon(id)
            host.message("Android couldn’t start the installation. Check install access for Nightwire.")
        }
    }

    /** Explicit, non-exported receiver for Android's installer only. */
    class InstallReceiver : BroadcastReceiver() {
        @Suppress("DEPRECATION")
        override fun onReceive(context: Context, event: Intent) {
            if (event.action != RESULT) return
            val expected = event.getIntExtra(SESSION, -1)
            val id = event.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, expected)
            if (id < 0 || (expected != -1 && id != expected) || (installing != -1 && id != installing)) return
            val status = event.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
            if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                confirmation = if (Build.VERSION.SDK_INT >= 33)
                    event.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                else event.getParcelableExtra(Intent.EXTRA_INTENT)
                installing = if (confirmation != null) id else -1
                if (confirmation == null) result = "Android couldn’t open the installer."
            } else {
                installing = -1
                confirmation = null
                result = when (status) {
                    PackageInstaller.STATUS_SUCCESS -> "Nightwire updated."
                    PackageInstaller.STATUS_FAILURE_ABORTED -> "Update cancelled."
                    PackageInstaller.STATUS_FAILURE_STORAGE -> "Free some space on this phone and retry the update."
                    PackageInstaller.STATUS_FAILURE_BLOCKED -> "Android blocked the update. Check install access and device policy."
                    PackageInstaller.STATUS_FAILURE_INCOMPATIBLE -> "This build is incompatible with this phone."
                    PackageInstaller.STATUS_FAILURE_INVALID -> "Android rejected the APK. Try a fresh build."
                    PackageInstaller.STATUS_FAILURE_CONFLICT -> "Android reported a package conflict. Check the signing PC."
                    PackageInstaller.STATUS_FAILURE_TIMEOUT -> "Android’s installation timed out. Try installing again."
                    else -> "Android couldn’t install the update. Your existing app is unchanged."
                }
            }
            active?.get()?.deliver()
        }
    }

    private fun deliver() {
        if (!foreground || closed || activity.isFinishing || activity.isDestroyed) return
        confirmation?.let { prompt ->
            confirmation = null
            try {
                activity.startActivity(prompt)
            } catch (_: RuntimeException) {
                abandon(installing)
                installing = -1
                result = "Android couldn’t open the installer."
            }
        }
        result?.let(host::message)
        result = null
    }

    // If an installer closed without its final broadcast, an explicit retry
    // should work once the old system session is gone.
    private fun clearFinishedSession() {
        if (installing != -1 && confirmation == null &&
            runCatching { installer.getSessionInfo(installing) == null }.getOrDefault(false))
            installing = -1
    }

    fun onPause() {
        foreground = false
        main.removeCallbacks(poll)
    }

    fun onResume() {
        if (closed) return
        foreground = true
        deliver()
        resumeBuild()
        val release = waiting
        if (release != null) {
            waiting = null
            if (packages.canRequestPackageInstalls()) download(release)
            else host.message("Install access is off. You can retry from Settings.")
        } else if (staged != -1) {
            commit()
        }
    }

    override fun close() {
        closed = true
        afterLoad = null
        cancel(keepReceipt = true)
        if (active?.get() === this) active = null
    }
}
