package io.github.jx3yang.nightwire

import android.app.Activity
import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.KeyEvent
import android.widget.ImageView
import org.json.JSONArray
import org.json.JSONObject

/** Native single-window client. Jobs and chat history remain on the selected PC. */
open class MainActivity : Activity(), LibraryView.Actions, ChatView.Actions {
    internal lateinit var k: Kit
    internal var profile = Profile()
    internal var host: LiveHost? = null
        private set
    internal var screen: PhoneShell? = null
        private set
    internal var updates: AppUpdates? = null
        private set
    private var pictures: PhoneImages? = null
    private val main = Handler(Looper.getMainLooper())
    private val vault by lazy { storage() }
    private val disk get() = PhoneStore.io
    private val saveLater = Runnable { saveDraft() }
    private var menus: PhoneMenus? = null
    private val writing = mutableSetOf<String>()
    private var pending: Pending? = null
    private var settledWhileLoading: ((Boolean) -> Unit)? = null
    private var draftVersion = 0L
    private var foreground = false
    private var restoring = false
    private var generation = 0L
    private var picker: Pair<String, Location>? = null
    private var shared: Share? = null
    private var notice: android.widget.TextView? = null
    private val dismissNotice = Runnable {
        notice?.let { (it.parent as? android.view.ViewGroup)?.removeView(it) }
        notice = null
    }

    internal open fun storage() = PhoneStore(this)
    internal open fun connect(machine: Machine): Transport = SessionTransport(machine)
    internal fun message(text: String) {
        if (isDestroyed || !foreground) return
        main.removeCallbacks(dismissNotice)
        dismissNotice.run()
        val parent = screen ?: findViewById<android.widget.FrameLayout>(android.R.id.content)
        val label = k.text(text, 14, k.text).apply {
            background = k.round(k.panel, 14)
            elevation = k.dp(8).toFloat()
            setPadding(k.dp(14), k.dp(10), k.dp(14), k.dp(10))
            accessibilityLiveRegion = android.view.View.ACCESSIBILITY_LIVE_REGION_POLITE
            maxLines = 3
            ellipsize = android.text.TextUtils.TruncateAt.END
            setOnClickListener { dismissNotice.run() }
        }
        notice = label
        parent.addView(label, android.widget.FrameLayout.LayoutParams(-2, -2,
            android.view.Gravity.TOP or android.view.Gravity.CENTER_HORIZONTAL).apply {
            setMargins(k.dp(12), k.dp(6), k.dp(12), 0)
        })
        main.postDelayed(dismissNotice, 3500)
    }

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        if (Build.VERSION.SDK_INT >= 30) {
            @Suppress("DEPRECATION")
            window.setDecorFitsSystemWindows(false)
        }
        if (Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(0) { back() }
        }
        k = Kit(this, false)
        setContentView(k.column().apply {
            gravity = android.view.Gravity.CENTER
            addView(k.icon("nightwire", k.text), k.dp(56), k.dp(56))
        })
        if (state == null) acceptShare(intent)
        disk.execute {
            val result = runCatching { vault.profile() }
            main.post {
                if (isDestroyed || isFinishing) return@post
                result.onSuccess { activate(it) }.onFailure {
                    // Never silently discard unreadable pairings or overwrite them on resume.
                    setContentView(k.text("Couldn’t unlock Nightwire storage. Unlock your phone and reopen Nightwire.", 16, k.text).apply {
                        gravity = android.view.Gravity.CENTER
                        setPadding(k.dp(26), 0, k.dp(26), 0)
                    })
                }
            }
        }
    }

    override fun onResume() {
        super.onResume()
        foreground = true
        menus?.resumeScanner()
        host?.resume()
        updates?.onResume()
        screen?.chat?.retrySeen()
    }
    override fun onPause() {
        main.removeCallbacks(dismissNotice)
        dismissNotice.run()
        menus?.pauseScanner()
        screen?.chat?.pauseVoice()
        saveDraft()
        foreground = false
        host?.pause()
        updates?.onPause()
        super.onPause()
    }
    @Deprecated("Platform permission callback")
    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, permissions, results)
        if (code == PhoneVoice.REQUEST) screen?.chat?.micPermission(
            results.firstOrNull() == android.content.pm.PackageManager.PERMISSION_GRANTED)
        if (code == PhoneMenus.CAMERA_REQUEST) menus?.cameraPermissionResult()
    }
    override fun onDestroy() {
        generation++
        main.removeCallbacksAndMessages(null)
        disconnect()
        super.onDestroy()
    }
    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level >= 10) pictures?.trim()
    }
    override fun onConfigurationChanged(config: Configuration) {
        super.onConfigurationChanged(config)
        screen?.requestApplyInsets()
    }

    private fun disconnect() {
        deliverReceipt(false)
        menus?.dismiss()
        screen?.chat?.closeDialogs()
        pictures?.close()
        updates?.close()
        host?.close()
        pictures = null
        updates = null
        host = null
        screen = null
        pending = null
        writing.clear()
        uploads = 0
        pendingShare = null
        restoring = false
    }

    internal fun change(next: Profile, forget: Machine? = null) {
        saveDraft()
        activate(next)
        store {
            vault.save(next)
            if (forget != null) vault.forget(forget)
        }
    }

    private fun activate(next: Profile) {
        disconnect()
        generation++
        profile = next
        k = Kit(this, next.blue)
        val menu = PhoneMenus(this)
        menus = menu
        val machine = next.current
        if (machine == null) {
            setContentView(menu.welcome())
            return
        }
        val surface = PhoneShell(k, this)
        screen = surface
        setContentView(surface)
        val api = connect(machine)
        val live = LiveHost(machine, api, ::render, ::message, vault)
        host = live
        pictures = PhoneImages(this, api::request, ::message)
        updates = AppUpdates(this, object : AppUpdates.Host {
            override fun request(body: JSONObject) = api.request(body)
            override fun available(versionCode: Int, versionName: String) = surface.updateAvailable(versionName)
            override fun message(message: String) = this@MainActivity.message(message)
            override fun kit() = k
            override fun loadBuild(done: (String?) -> Unit) {
                disk.execute {
                    val result = runCatching { vault.loadBuild(machine) }
                    main.post {
                        if (host === live) {
                            if (result.isFailure) message("Couldn’t read the previous build receipt.")
                            done(result.getOrNull())
                        }
                    }
                }
            }
            override fun saveBuild(id: String?, done: (Boolean) -> Unit) {
                if (host === live) store({ if (host === live) done(it) }) { vault.saveBuild(machine, id) }
            }
            override fun beforeInstall(done: (Boolean) -> Unit) {
                flushBeforeInstall(live, done)
            }
        })
        val target = next.last
        if (foreground) { live.resume(); updates?.onResume() }
        navigate(target, save = false)
    }

    // Disk writes are serialized. Check that the last save still describes
    // the visible draft if the user kept typing or changed chats during IO.
    internal fun flushBeforeInstall(live: LiveHost, done: (Boolean) -> Unit) {
        if (host !== live) return
        val stamp = generation
        val version = draftVersion
        saveDraft { saved ->
            if (host !== live) return@saveDraft
            if (saved && (version != draftVersion || generation != stamp)) flushBeforeInstall(live, done)
            else done(saved && uploads == 0)
        }
    }

    private fun deliverReceipt(visible: Boolean) {
        val action = settledWhileLoading ?: return
        settledWhileLoading = null
        action(visible)
        if (visible) render()
    }

    private fun render() {
        val live = host ?: return
        val surface = screen ?: return
        if (live.list != null && live.online) {
            updates?.check(false)
            if (live.location != null && live.row == null && live.location?.new == false) {
                message("This session is no longer available on that PC.")
                navigate(null)
                return
            }
        }
        surface.render(live, restoring || live.location?.key in writing)
        if (live.online && !restoring && foreground && shared != null) offerShare()
    }

    private fun navigate(
        location: Location?, save: Boolean = true, fallback: JSONObject? = null, initial: Draft? = null
    ) {
        val live = host ?: return
        val s = screen ?: return
        s.showLibrary(false)
        if (save && live.location == location && initial == null) return
        deliverReceipt(false)
        if (save) saveDraft()
        val stamp = ++generation
        pending = null
        s.chat.closeDialogs()
        restoring = location != null
        s.chat.reset("")
        val row = if (location?.new == true)
            operation("new", location.id).put("agent", location.id.substringAfter(':')) else fallback
        live.select(location, row)
        if (location == null) s.hideKeyboard()
        if (profile.last != location) {
            profile = profile.copy(last = location)
            val current = profile
            store { vault.save(current) }
        }
        render()
        if (location != null) {
            fun restore(d: Draft) {
                if (isDestroyed || stamp != generation) return
                val chat = s.chat
                val early = chat.draftText()
                val earlyImages = chat.draftImages()
                pending = d.retry
                chat.reset(d.text + early)
                chat.restoreImages(JSONArray().apply {
                    d.images.eachObject { put(it) }
                    earlyImages.eachObject { put(it) }
                })
                restoring = false
                render()
                val sharedDraft = pendingShare
                pendingShare = null
                if (sharedDraft?.first == stamp) attachShare(sharedDraft.second)
                if (d.retry != null && location.key !in writing && settledWhileLoading == null)
                    message("Previous delivery unconfirmed. Check the chat before retrying.")
                if (location.new && save && shared == null) chat.focusDraft()
                deliverReceipt(true)
            }
            if (initial != null) restore(initial)
            else disk.execute {
                val loaded = runCatching { vault.load(live.machine, location) }
                main.post {
                    if (stamp != generation || isDestroyed) return@post
                    if (loaded.isFailure) message("Couldn’t read this draft.")
                    restore(loaded.getOrDefault(Draft()))
                }
            }
        }
    }

    private fun store(done: ((Boolean) -> Unit)? = null, block: () -> Unit) {
        disk.execute {
            val success = runCatching(block).isSuccess
            if (!success || done != null) main.post {
                if (!success) message("Couldn’t save changes on this phone. Check free space.")
                done?.invoke(success)
            }
        }
    }
    private fun draft(): Draft {
        val chat = screen?.chat ?: return Draft()
        return chat.savedDraft(pending)
    }
    private fun saveDraft(done: ((Boolean) -> Unit)? = null) {
        main.removeCallbacks(saveLater)
        val live = host ?: return
        val target = live.location
        if (restoring) {
            done?.invoke(false)
            return
        }
        if (target == null || live.row?.isChild() == true) {
            if (done != null) store(done) {} // wait for earlier saves before app replacement
            return
        }
        val value = draft()
        store(done) { vault.save(live.machine, target, value) }
    }
    override fun draftChanged(text: String) {
        draftVersion++
        if (restoring || host?.location == null) return
        main.removeCallbacks(saveLater)
        main.postDelayed(saveLater, 450)
    }

    override fun home() = navigate(null)
    override fun open(id: String) = navigate(Location(id))
    override fun create(folder: String) = navigate(Location("new:codex", folder))
    override fun lead() {
        var row = host?.row ?: return
        val visited = mutableSetOf<String>()
        while (row.isChild()) {
            val parent = row.chatString("parent")
            if (!visited.add(parent)) return
            row = host?.list?.findSession(parent) ?: return message("Refresh the list to find the lead.")
        }
        open(row.chatString("id"))
    }
    override fun organize(revision: Long, library: JSONObject) { host?.organize(revision, library) }
    override fun refresh() { host?.refresh(); host?.report() }
    override fun settings() { menus?.settings() }
    override fun machines() { menus?.machines() }
    internal fun chatMenu() { menus?.chatMenu() }
    internal fun checkUpdate() { updates?.check(true) }
    internal fun toggleResume(enabled: Boolean) {
        val live = host ?: return
        val target = live.location ?: return
        if (!live.page.has("autoresume") || target.new) return
        live.request(operation("autoresume", target.id).put("enabled", enabled)) { reply, _ ->
            val status = reply?.optJSONObject("autoresume")
            message(when {
                status == null -> "Couldn’t change auto-resume. Refresh the session and retry."
                !status.optBoolean("enabled") -> "Five-hour auto-resume off"
                status.optLong("due") > 0 -> "Continuation scheduled after the five-hour reset."
                else -> "Auto-resume on for future five-hour limits."
            })
            if (live.location == target) live.read()
        }
    }
    internal fun toggleDiscord() { host?.location?.let { navigate(it.copy(discord = !it.discord)) } }

    override fun older() { host?.read(older = true) }
    override fun seen(version: Long) {
        val live = host ?: return
        val id = live.location?.id ?: return
        if (!foreground || live.row?.isChild() != false || screen?.drawer != false ||
            !hasWindowFocus() || live.page.optLong("unread_version", -1) != version) return
        live.request(operation("seen", id).put("version", version)) { result, _ ->
            if (result != null) live.refresh()
            else main.postDelayed({ if (live === host && foreground) screen?.chat?.retrySeen() }, 5000)
        }
    }

    override fun send(text: String, agent: String, model: String?, effort: String?, images: JSONArray) {
        val live = host ?: return
        val target = live.location ?: return
        val list = live.list ?: return
        val row = live.row ?: return
        if (uploads > 0) return message("Finishing the photo import…")
        if (images.length() > 0 && list.optInt("pictures") != 1) return message("Update this PC to send photos.")
        if (!live.ready || target.key in writing) return message("Waiting for this chat to reconnect.")
        val earlier = pending?.takeIf { it.sameDraft(text, images) }
        val input = earlier ?: try {
            Pending(buildInput(target, row, live.page, list, text, agent, model, effort, images).requestId())
        } catch (_: IllegalArgumentException) {
            live.refresh()
            return message("Chat or folder changed. Review the refreshed list. Your draft is safe.")
        }
        val stamp = generation
        writing.add(target.key)
        pending = input
        val chat = screen!!.chat
        val rows = live.page.optJSONArray("messages")
        val before = rows?.optJSONObject(rows.length() - 1)?.chatString("mid")
        val echo = Outgoing(input.id, text, buildList { images.eachObject { add(it) } }, before)
        chat.outgoing.getOrPut(target.key) { mutableListOf() }.add(echo)
        fun finishEcho(reply: JSONObject?) {
            val list = chat.outgoing[target.key] ?: return
            if (echo !in list) return // Already present in a live read.
            echo.delivery = when (reply.chatString("status")) {
                "started", "accepted", "steering" -> "Sent"
                else -> {
                    list.remove(echo)
                    return
                }
            }
            val newId = reply.chatString("id")
            if (target.new && newId.isNotBlank()) {
                list.remove(echo)
                chat.outgoing.getOrPut(Location(newId).key) { mutableListOf() }.add(echo)
            }
        }
        render()
        chat.showOutgoing()
        val recoverable = chat.savedDraft(input)
        main.removeCallbacks(saveLater)
        // Preserve the original request ID before the first byte is sent. An
        // interrupted install or lost response must not cause a second turn.
        disk.execute {
            val persisted = runCatching { vault.save(live.machine, target, recoverable) }.isSuccess
            main.post {
                if (host !== live || isDestroyed) return@post
                if (!persisted) {
                    finishEcho(null)
                    if (generation == stamp) chat.failed()
                    writing.remove(target.key)
                    message("Couldn’t save this message on your phone. Free up storage and retry.")
                    render()
                    return@post
                }
                live.request(input.body) { reply, problem ->
                    finishEcho(reply)
                    writing.remove(target.key)
                    val here = live.location?.key == target.key
                    val ok = reply?.received() == true
                    val certain = reply != null && reply.chatString("status").isNotEmpty()
                    fun settle(visible: Boolean) {
                        if (visible) {
                            if (certain) pending = null
                            if (!ok && generation == stamp) chat.failed()
                            if (ok) {
                                if (generation == stamp) chat.sent()
                                else {
                                    val next = draft().without(input)
                                    chat.reset(next.text)
                                    chat.restoreImages(next.images)
                                }
                                val newId = reply.chatString("id")
                                if (target.new && newId.isNotBlank()) {
                                    val fallback = JSONObject().put("id", newId).put("agent", input.body.getString("id").substringAfter(':'))
                                        .put("name", text.take(60).ifBlank { "Image" }).put("state", "Starting")
                                    val next = draft()
                                    store { vault.save(live.machine, target, Draft()) }
                                    navigate(Location(newId), save = false, fallback = fallback, initial = next)
                                }
                            }
                            saveDraft()
                            if (reply == null) {
                                message(if (problem is TooLarge) "Message too large. Split it into smaller groups."
                                    else "Delivery unconfirmed. Retrying the unchanged draft targets the original turn.")
                            } else reply.notice()?.let(::message)
                        } else if (certain) {
                            store {
                                val d = vault.load(live.machine, target)
                                if (d.retry?.id == input.id || d.retry == null) {
                                    vault.save(live.machine, target, if (ok) d.without(input) else Draft(d.text, d.images))
                                }
                            }
                        }
                    }
                    // A -> B -> A can finish loading an older, persisted draft
                    // after the receipt arrives. Apply that receipt after restore,
                    // or to storage only if we navigate away again.
                    if (here && restoring) settledWhileLoading = ::settle
                    else settle(here)
                    if (here && ok) live.read()
                    live.refresh()
                    render()
                }
            }
        }
    }

    private fun control(op: String, setup: (JSONObject, JSONObject) -> Boolean) {
        val live = host ?: return
        val target = live.location ?: return
        if (!live.ready || target.new || live.row?.isChild() != false || target.key in writing) return
        val body = operation(op, target.id).requestId()
        if (!setup(body, live.page)) return message("This action is no longer available.")
        val typedClear = op == "clear" && screen?.chat?.draftText()?.trim() == "/clear"
        val chat = screen?.chat
        val answer = if (op == "answer" && chat != null) {
            val rows = live.page.optJSONArray("messages")
            val before = rows?.optJSONObject(rows.length() - 1)?.chatString("mid")
            Outgoing(body.getString("request_id"), body.getString("prompt"), emptyList(), before).also {
                chat.outgoing.getOrPut(target.key) { mutableListOf() }.add(it)
            }
        } else null
        writing.add(target.key)
        render()
        if (answer != null) chat?.jumpToLatest()
        live.request(body) { result, _ ->
            writing.remove(target.key)
            if (answer != null) {
                if (result?.received() == true) answer.delivery = "Sent"
                else chat?.outgoing?.get(target.key)?.remove(answer)
            }
            if (op == "clear" && result?.received() == true) live.invalidatePreview(target)
            if (target == live.location) {
                if (typedClear && result?.received() == true) {
                    screen?.chat?.sent()
                    saveDraft()
                }
                if (result == null) message("Action unconfirmed. Refreshing conversation.")
                else result.notice()?.let(::message)
                live.read()
            }
            live.refresh()
            render()
        }
    }
    override fun clear() = control("clear") { _, page -> !page.working(host?.row ?: JSONObject()) }
    override fun answer(key: String, text: String) = control("answer") { body, page ->
        val turn = page.turnToken() ?: return@control false
        body.put("steer", turn).put("question", key).put("prompt", text)
        key.isNotEmpty() && text.isNotBlank()
    }
    override fun stop() = control("stop") { body, page ->
        val token = page.turnToken()
        if (token != null) body.put("target_turn", token)
        page.optBoolean("owned") || host?.row?.optBoolean("linked") == true
    }

    private var uploads = 0
    override fun picture(key: String, target: ImageView) { pictures?.load(key, target) }
    override fun openLink(path: String) {
        val uri = browserLink(path)?.data
        if (uri != null && uri.host?.lowercase() !in listOf("localhost", "127.0.0.1")) {
            followLink(path)
            return
        }
        val live = host ?: return
        val target = live.location ?: return
        val stamp = generation
        live.request(operation("open_link", target.id).put("path", path)) { reply, _ ->
            if (!foreground || generation != stamp || host !== live || live.location != target) return@request
            val url = reply?.optString("url").orEmpty()
            val dest = browserLink(url)?.data
            if (dest?.scheme == "http" && dest.host?.matches(Regex("""100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}""")) == true)
                followLink(url)
            else message("Link unavailable. Check Tailscale and the file on the host.")
        }
    }
    @Suppress("DEPRECATION")
    override fun pickImages() {
        val live = host ?: return
        val target = live.location ?: return
        picker = live.machine.id to target
        try {
            startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                type = "image/*"
                addCategory(Intent.CATEGORY_OPENABLE)
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
            }, PICK)
        } catch (_: Exception) { picker = null; message("No photo picker is available.") }
    }

    @Deprecated("Platform Activity callback")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != PICK) return
        val dest = picker
        picker = null
        if (resultCode != RESULT_OK || dest == null) return
        if (host?.machine?.id != dest.first || host?.location != dest.second) {
            message("Chat changed. Select the photos again in the intended chat.")
            return
        }
        pickerImages(data).forEach(::pasteImage)
    }

    override fun pasteImage(uri: Uri) {
        val live = host ?: return
        val target = live.location ?: return
        val images = pictures ?: return
        val stamp = generation
        uploads++
        images.importImage(uri) { image ->
            if (host !== live) return@importImage
            uploads--
            if (image == null) return@importImage
            if (generation == stamp && live.location == target) screen?.chat?.addImage(image)
            else message("Chat changed during import. Select that photo again to attach it.")
        }
    }
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        acceptShare(intent)
        render()
    }
    private fun acceptShare(intent: Intent?) {
        if (intent == null) return
        shared = Share.from(intent)
        setIntent(Intent(Intent.ACTION_MAIN))
    }
    private fun offerShare() {
        val value = shared ?: return
        val live = host ?: return
        shared = null
        val available = live.row?.let { !it.isChild() && !it.optBoolean("archive") } == true
        menus?.offerShare(available) { current ->
            if (host !== live) return@offerShare
            if (!current) create("")
            if (restoring) pendingShare = generation to value else attachShare(value)
        }
    }
    private var pendingShare: Pair<Long, Share>? = null
    private fun attachShare(share: Share) {
        val chat = screen?.chat ?: return
        if (share.text.isNotBlank()) chat.insertText((if (chat.draftText().isBlank()) "" else "\n") + share.text)
        share.images.forEach(::pasteImage)
        chat.focusDraft()
    }

    @Deprecated("Platform back handler through Android 12")
    override fun onBackPressed() = back()
    private fun back() {
        val s = screen
        when {
            s?.drawer == true -> s.showLibrary(false)
            s?.chat?.hideSearch() == true -> Unit
            host?.row?.isChild() == true -> lead()
            host?.location != null -> home()
            else -> moveTaskToBack(true)
        }
    }

    override fun dispatchKeyEvent(e: KeyEvent): Boolean {
        if (e.action == KeyEvent.ACTION_DOWN && e.repeatCount == 0) {
            if (e.isCtrlPressed && screen != null) when (e.keyCode) {
                KeyEvent.KEYCODE_N -> { create(""); return true }
                KeyEvent.KEYCODE_K -> { screen?.showLibrary(true); screen?.library?.openSearch(); return true }
                KeyEvent.KEYCODE_F -> if (host?.location != null) { screen?.chat?.showSearch(); return true }
                KeyEvent.KEYCODE_R -> { refresh(); return true }
                KeyEvent.KEYCODE_COMMA -> { settings(); return true }
            }
            if (e.isAltPressed && e.keyCode == KeyEvent.KEYCODE_DPAD_LEFT) { back(); return true }
        }
        return super.dispatchKeyEvent(e)
    }

    private companion object { const val PICK = 433 }
}
