package io.github.jx3yang.nightwire

import android.Manifest
import android.content.ClipboardManager
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.os.Build
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import org.json.JSONObject
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread

/** Pairing, navigation and app settings. Machine IDs also namespace local drafts. */
internal class PhoneMenus(private val a: MainActivity) {
    companion object { const val CAMERA_REQUEST = 508 }
    private val k = a.k
    private var active: ChatSheet? = null
    private var scanner: PairScanner? = null
    private var awaitingPermission = false

    fun dismiss() {
        awaitingPermission = false
        pauseScanner()
        scanner = null
        val old = active
        active = null
        old?.dismiss()
    }

    private fun sheet(title: String, setup: ChatSheet.() -> Unit) {
        dismiss()
        val next = ChatSheet(k, title)
        active = next
        next.setOnDismissListener { if (active === next) active = null }
        next.setup()
        next.show()
    }

    private fun block(margin: Int = 0) =
        LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = k.dp(margin) }

    private fun primary(title: String, act: () -> Unit) = k.button(title) { act() }.apply {
        typeface = Typeface.DEFAULT_BOLD
        setTextColor(k.bg)
        background = k.touch(k.accent, 14)
    }

    fun welcome(): View {
        val form = k.column().apply {
            gravity = Gravity.CENTER_HORIZONTAL
            addView(k.icon("nightwire", k.text), k.dp(68), k.dp(68))
            addView(k.text("Nightwire", 31, k.text).apply { gravity = Gravity.CENTER }, block(12))
            addView(k.text("Your sessions, wherever you are.", 15, k.muted).apply {
                gravity = Gravity.CENTER
            }, block(6))
            addView(addressForm().apply {
                background = k.glass(22)
                setPadding(k.dp(18), k.dp(18), k.dp(18), k.dp(10))
            }, block(30))
        }
        return object : ScrollView(a) {
            init {
                setBackgroundColor(k.bg)
                isFillViewport = true
                isVerticalScrollBarEnabled = false
                isFocusableInTouchMode = true
                addView(k.column().apply {
                    gravity = Gravity.CENTER
                    addView(form, block())
                }, MATCH_PARENT, WRAP_CONTENT)
                setOnApplyWindowInsetsListener { view, insets ->
                    if (Build.VERSION.SDK_INT >= 30) {
                        val padding = insets.getInsets(WindowInsets.Type.systemBars() or
                            WindowInsets.Type.displayCutout() or WindowInsets.Type.ime())
                        view.setPadding(padding.left, padding.top, padding.right, padding.bottom)
                    }
                    insets
                }
            }

            override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
                val w = MeasureSpec.getSize(widthMeasureSpec) - paddingLeft - paddingRight
                val side = maxOf(k.dp(16), (w - k.dp(460)) / 2)
                form.setPadding(side, k.dp(24), side, k.dp(24))
                super.onMeasure(widthMeasureSpec, heightMeasureSpec)
            }
        }
    }

    private fun field(hint: String, kind: Int) = k.input(hint).apply {
        setSingleLine()
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or kind
        minHeight = k.dp(48)
        imeOptions = EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING or EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_ACTION_DONE
        importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
        isSaveEnabled = false
        if (Build.VERSION.SDK_INT >= 30) importantForContentCapture = View.IMPORTANT_FOR_CONTENT_CAPTURE_NO
    }

    private fun LinearLayout.labeled(label: String, control: EditText) {
        control.id = View.generateViewId()
        addView(k.text(label, 13, k.muted).apply { labelFor = control.id }, block(16))
        addView(control, block(6))
    }

    private fun addressForm(expanded: Boolean = false) = k.column().apply {
        if (a.profile.current == null) {
            addView(k.text("Connect your PC", 19, k.text), block())
        }
        addView(k.text("Connect both devices to Tailscale. On your PC, open Nightwire → Settings → Pair phone.",
            14, k.muted).apply { setLineSpacing(k.dp(2).toFloat(), 1f) }, block(8))
        addView(primary("Scan QR code") { scan() }, block(18))
        val manual = k.column().apply { if (!expanded) visibility = View.GONE }
        addView(k.button("Enter address and key instead") {
            it.visibility = View.GONE
            manual.visibility = View.VISIBLE
        }.apply {
            if (expanded) visibility = View.GONE
            background = k.touch(0, 12)
            setTextColor(k.accent)
        }, block(4))
        addView(manual, block())
        val name = field("Studio PC", InputType.TYPE_TEXT_VARIATION_NORMAL)
        name.imeOptions = (name.imeOptions and EditorInfo.IME_MASK_ACTION.inv()) or EditorInfo.IME_ACTION_NEXT
        val address = field("https://pc.example.ts.net:8443", InputType.TYPE_TEXT_VARIATION_URI).apply {
            textDirection = View.TEXT_DIRECTION_LTR
        }
        manual.labeled("PC name · optional", name)
        manual.labeled("Tailscale HTTPS address", address)

        fun verifyAddress() {
            val origin = try { Machine.normalize(address.text.toString()) } catch (_: Exception) {
                address.error = "Use the full https://…ts.net address with its port, without a path or key."
                address.requestFocus()
                return
            }
            val existing = a.profile.machines.find { it.origin == origin }
            val nickname = name.text.toString().trim().ifBlank {
                existing?.name ?: origin.removePrefix("https://").substringBefore('.').take(48)
            }
            if (nickname.length > 48 || nickname.any(Char::isISOControl)) {
                name.error = "Use up to 48 characters on one line."
                name.requestFocus()
                return
            }
            keyForm(nickname, origin, existing)
        }

        address.setOnEditorActionListener { _, action, _ ->
            (action == EditorInfo.IME_ACTION_DONE).also { if (it) verifyAddress() }
        }
        manual.addView(primary("Continue") { verifyAddress() }, block(18))
        manual.addView(k.button("Find the address and key") { pairingHelp() }.apply {
            background = k.touch(0, 12)
            setTextColor(k.accent)
        }, block(4))
    }

    private fun pairingHelp() = sheet("On your PC") {
        text("1. Start the Nightwire host. Connect the PC and phone to the same private Tailscale network.")
        text("2. In PowerShell, check for a private HTTPS route to 127.0.0.1:8420.")
        text("tailscale serve status", k.text)
        text("If you need a route and port 8443 is free, run")
        text("tailscale serve --bg --https=8443 http://127.0.0.1:8420", k.text)
        text("3. Use the HTTPS address shown by Serve. To see your pairing key, run this privately on the PC.")
        text("nightwire.exe mesh key", k.text)
        text("The key grants access to this host. Keep it out of chat, links and shared clipboard history.")
    }

    private fun cameraAllowed() = a.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    private fun scan() {
        if (cameraAllowed()) showScanner()
        else if (!awaitingPermission) {
            awaitingPermission = true
            a.requestPermissions(arrayOf(Manifest.permission.CAMERA), CAMERA_REQUEST)
        }
    }

    fun cameraPermissionResult() {
        if (!awaitingPermission || a.isFinishing || a.isDestroyed) return
        awaitingPermission = false
        if (cameraAllowed()) showScanner()
        else sheet("Camera access is off") {
            text("Allow camera access in Android settings to scan a code, or enter the address and key manually.")
            choice("Enter address and key") { sheet("Add a PC") { body.addView(addressForm(true)) } }
        }
    }

    fun pauseScanner() = scanner?.pause()
    fun resumeScanner() { scanner?.let { if (cameraAllowed()) it.resume() } }

    private fun showScanner() = sheet("Scan QR code") {
        val dialog = this
        window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        text("Point your camera at the code in Nightwire → Settings → Pair phone on your PC.")
        val status = k.text("Keep the entire code in view.", 14, k.muted).apply {
            gravity = Gravity.CENTER
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        val preview = PairScanner(a, { payload ->
            if (active === dialog && dialog.isShowing && !scanned(payload)) {
                status.text = "Use the pairing code shown by Nightwire."
            }
        }, {
            status.text = "Camera unavailable. Close other camera apps or use manual pairing."
        })
        scanner = preview
        body.addView(preview, block(4).apply { gravity = Gravity.CENTER_HORIZONTAL })
        body.addView(status, block(14))
        choice("Enter address and key instead") { sheet("Add a PC") { body.addView(addressForm(true)) } }
        setOnShowListener { if (active === dialog) resumeScanner() }
        setOnDismissListener {
            preview.pause()
            if (scanner === preview) scanner = null
            if (active === dialog) active = null
        }
    }

    internal fun scanned(payload: String): Boolean {
        val invite = PhoneInvite.parse(payload) ?: return false
        val existing = a.profile.machines.find { it.origin == invite.origin }
        val name = existing?.name ?: invite.origin.removePrefix("https://").substringBefore('.').take(48)
        keyForm(name, invite.origin, existing, invite)
        return true
    }

    private fun keyForm(name: String, origin: String, existing: Machine?, invite: PhoneInvite? = null) = sheet(
        if (existing == null) "Pair $name" else "Pair $name again"
    ) {
        val dialog = this
        window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        text(if (invite != null) "Check that this address matches the one on your PC."
            else "Match the full address below with Tailscale Serve on your PC before entering the key.")
        body.addView(k.text(origin, 16, k.text).apply {
            textDirection = View.TEXT_DIRECTION_LTR
            setPadding(k.dp(12), k.dp(12), k.dp(12), k.dp(12))
            background = k.round(k.alpha(k.accent, .09), 12)
        }, block())
        if (existing != null) text("Pairing again replaces the saved key and keeps your drafts.")
        val key = field("64 hexadecimal characters", InputType.TYPE_TEXT_VARIATION_PASSWORD)
        if (invite == null) body.labeled("Pairing key", key)
        val notice = k.text("", 14, k.danger).apply {
            visibility = View.GONE
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        val paste = k.button("Paste key") {
            // Only a deliberate tap reads the clipboard. Never resolve a pasted URI or Intent.
            val clip = try {
                a.getSystemService(ClipboardManager::class.java)?.primaryClip
            } catch (_: SecurityException) {
                null
            }
            val value = clip?.takeIf { it.itemCount == 1 }?.getItemAt(0)?.text?.toString()?.trim()
            if (value == null || !value.matches(Regex("[0-9a-fA-F]{64}"))) {
                key.error = "The clipboard needs a single pairing key."
            } else {
                key.setText(value)
                key.setSelection(key.length())
            }
        }
        val connect = primary("Pair PC") {}
        val pending = AtomicReference<SessionTransport?>()
        var probe: Thread? = null
        var registration: PhoneInvite.Registration? = null
        fun submit() {
            if (probe != null) return
            val machine = try {
                val secret = key.text.toString()
                if (invite != null) {
                    val attempt = registration ?: invite.prepare(name, existing).also { registration = it }
                    attempt.device
                } else if (existing == null) Machine.create(name, origin, secret)
                else Machine.create(name, origin, secret, existing.id)
            } catch (_: Exception) {
                if (invite == null) {
                    key.error = "Enter the 64-character pairing key from this PC."
                    key.requestFocus()
                } else {
                    notice.text = "Couldn’t prepare pairing. Scan a new code."
                    notice.visibility = View.VISIBLE
                }
                return
            }
            notice.visibility = View.GONE
            connect.text = "Checking…"
            connect.isEnabled = false
            key.isEnabled = false
            paste.isEnabled = false
            probe = thread(name = "Nightwire pairing") {
                fun send(target: Machine, body: JSONObject): JSONObject {
                    if (Thread.currentThread().isInterrupted) throw InterruptedException()
                    val api = a.connect(target)
                    pending.set(api as? SessionTransport)
                    try {
                        if (Thread.currentThread().isInterrupted) throw InterruptedException()
                        return api.request(body)
                    } finally {
                        pending.set(null)
                        (api as? AutoCloseable)?.close()
                    }
                }
                var expired = false
                val failure = try {
                    val list = registration?.verify(::send) ?: send(machine, operation("list"))
                    if (list.optJSONArray("sessions") == null) "That address did not return a Nightwire session list."
                    else null
                } catch (_: InvalidInvite) {
                    expired = true
                    "That code is no longer available. Show a new code on your PC."
                } catch (e: Exception) {
                    LiveHost.friendlyFailure(e)
                }
                a.runOnUiThread {
                    if (active !== dialog || !dialog.isShowing || a.isFinishing || a.isDestroyed) return@runOnUiThread
                    probe = null
                    if (failure != null) {
                        connect.text = if (expired) "Scan again" else "Try again"
                        if (expired) connect.setOnClickListener { scan() }
                        connect.isEnabled = true
                        paste.isEnabled = true
                        key.isEnabled = true
                        notice.text = failure
                        notice.visibility = View.VISIBLE
                    } else {
                        val profile = a.profile
                        val paired = if (existing == null) profile.machines + machine
                            else profile.machines.map { if (it.id == machine.id) machine else it }
                        a.change(profile.copy(machines = paired, selected = machine.id,
                            last = profile.last.takeIf { profile.current?.id == machine.id }))
                    }
                }
            }
        }
        key.setOnEditorActionListener { _, action, _ ->
            (action == EditorInfo.IME_ACTION_DONE).also { if (it) submit() }
        }
        connect.setOnClickListener { submit() }
        body.addView(notice, block(8))
        body.addView(k.row().apply {
            if (invite == null) addView(paste)
            addView(connect, chatWeight().apply { if (invite == null) marginStart = k.dp(8) })
        }, block(14))
        text("Pairing gives this phone access to your PC’s Nightwire sessions.")
        setOnDismissListener {
            key.text.clear()
            if (active === dialog) active = null
            probe?.interrupt()
            pending.getAndSet(null)?.let { api -> thread(name = "Cancel pairing") { api.close() } }
        }
    }

    fun machines() = sheet("Machines") {
        for (machine in a.profile.machines) {
            val selected = machine.id == a.profile.current?.id
            body.addView(k.row().apply {
                background = k.touch(k.alpha(k.accent, if (selected) .15 else .05), 13)
                addView(k.column().apply {
                    isFocusable = true
                    setPadding(k.dp(12), k.dp(12), k.dp(6), k.dp(12))
                    addView(k.text(machine.name, 16, if (selected) k.accent else k.text))
                    addView(k.text(machine.origin, 12, k.muted).apply {
                        textDirection = View.TEXT_DIRECTION_LTR
                    }, block(4))
                    setOnClickListener {
                        dismiss()
                        if (!selected) a.change(a.profile.copy(selected = machine.id, last = null))
                        else a.refresh()
                    }
                }, chatWeight())
                if (selected) addView(k.icon("check", k.accent), k.dp(18), k.dp(18))
                addView(k.action("more", "Manage ${machine.name}") { manage(machine) })
            }, block(6))
        }
        body.addView(primary("Pair another PC") { sheet("Add a PC") { body.addView(addressForm()) } }, block(14))
    }

    private fun manage(machine: Machine) = sheet(machine.name) {
        text(machine.origin, k.text)
        choice("Scan a new QR code") { scan() }
        choice("Pair again") { keyForm(machine.name, machine.origin, machine) }
        choice("Forget on this phone") {
            sheet("Forget ${machine.name}?") {
                text("This removes the pairing key and unsent drafts from this phone. Sessions keep running on the PC.")
                choice("Forget PC and local drafts") {
                    val profile = a.profile
                    val others = profile.machines.filterNot { it.id == machine.id }
                    val next = if (profile.current?.id == machine.id) {
                        profile.copy(machines = others, selected = others.firstOrNull()?.id.orEmpty(), last = null)
                    } else profile.copy(machines = others)
                    a.change(next, forget = machine)
                }
            }
        }
    }

    fun settings() = sheet("Settings") {
        choice("Machines · ${a.profile.current?.name.orEmpty()}") { machines() }
        choice("Appearance · " + if (a.profile.blue) "Midnight blue" else "Black glass") {
            sheet("Appearance") {
                choice("Black glass", !a.profile.blue) { if (a.profile.blue) a.change(a.profile.copy(blue = false)) }
                choice("Midnight blue", a.profile.blue) { if (!a.profile.blue) a.change(a.profile.copy(blue = true)) }
            }
        }
        if (a.host?.list?.has("library") == true) choice("New folder") { a.screen?.library?.newFolder() }
        choice("Shortcuts") { shortcuts() }
        choice("QR scanner license") {
            sheet("ZXing") {
                text(a.resources.openRawResource(R.raw.zxing_license).bufferedReader().use { it.readText() })
            }
        }
        @Suppress("DEPRECATION")
        val version = a.packageManager.getPackageInfo(a.packageName, 0).versionName.orEmpty()
        body.addView(k.divider(), block(15))
        text("Nightwire for Android  ·  $version")
        choice("Check for updates") { a.checkUpdate() }
        if (a.host?.list?.optInt("android_build") == 1) {
            choice("Build and install") { a.updates?.build() }
        }
    }

    private fun shortcuts() = sheet("Shortcuts") {
        text("Swipe in from the left to open Sessions. In Folders, hold a lead session or folder to drag it. Tap its menu to rename or move it.")
        text("With a hardware keyboard", k.text)
        pair("New session", "Ctrl + N")
        pair("Find a session", "Ctrl + K")
        pair("Find in chat", "Ctrl + F")
        pair("Refresh", "Ctrl + R")
        pair("Settings", "Ctrl + ,")
        pair("Back", "Alt + Left")
        pair("Send", "Enter")
        pair("New line", "Shift + Enter")
    }

    fun chatMenu() {
        val host = a.host ?: return
        val location = host.location ?: return
        val row = host.row ?: return
        val screen = a.screen ?: return
        val chat = screen.chat
        sheet(if (location.new) "New session" else host.list?.titleFor(row).orEmpty().ifBlank { "Session" }) {
            if (!location.new) {
                choice("Find in chat") { chat.showSearch() }
                choice("Jump to latest") { chat.jumpToLatest() }
                choice("Session context") { chat.showContext() }
                if (row.isChild()) choice("Open lead session") { a.lead() }
                if (host.list?.has("library") == true) {
                    choice(if (row.isChild()) "Rename session" else "Rename or move session") {
                        screen.library.edit(location.id)
                    }
                }
                if (location.id.startsWith("linked:")) {
                    choice(if (location.discord) "Show agent history" else "Show Discord history") {
                        a.toggleDiscord()
                    }
                }
                host.page.optJSONObject("autoresume")?.let { policy ->
                    val enabled = policy.optBoolean("enabled")
                    val due = policy.optLong("due")
                    choice("Five-hour auto-resume · " + if (enabled) "On" else "Off", enabled) {
                        if (a.host === host && host.location == location) a.toggleResume(!enabled)
                    }
                    val now = System.currentTimeMillis() / 1000
                    val detail = if (enabled && due in (now + 1)..253402300799L) {
                        val time = DateTimeFormatter.ofPattern("MMM d, HH:mm")
                            .withZone(ZoneId.systemDefault()).format(Instant.ofEpochSecond(due))
                        "Scheduled for $time. "
                    } else ""
                    text(detail + "Continuing after the limit resets uses quota.")
                }
                if (host.ready && !row.isChild() && !row.optBoolean("archive") && !host.page.working(row)
                    && row.chatString("state") != "External"
                    && host.page.optJSONObject("context")?.optBoolean("cleared") != true
                ) choice("Clear context") { if (host.location == location) chat.clear() }
            }
            choice("Refresh") { a.refresh() }
            choice("Settings") { settings() }
        }
    }

    fun offerShare(continueCurrent: Boolean, choose: (Boolean) -> Unit) = sheet("Add to a draft") {
        val host = a.host
        text("Choose where to put the shared content. You can review it before sending.", k.text)
        if (continueCurrent) {
            val title = host?.row?.let { host.list?.titleFor(it) }.orEmpty()
            choice("Current session" + if (title.isBlank()) "" else " · $title") { choose(true) }
        }
        choice("New session · ${host?.machine?.name.orEmpty()}") { choose(false) }
    }
}
