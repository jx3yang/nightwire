package io.github.jx3yang.nightwire

import android.app.Dialog
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.net.Uri
import android.text.Editable
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.AbsListView
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ListView
import org.json.JSONArray
import org.json.JSONObject
import java.lang.ref.WeakReference

/** The activity owns the connection. Only the selected conversation mounts its visible rows. */
internal class ChatView(val k: Kit, val actions: Actions) : LinearLayout(k.context) {
    interface Actions {
        fun send(text: String, agent: String, model: String?, effort: String?, images: JSONArray)
        fun stop()
        fun clear()
        fun older()
        fun seen(version: Long)
        fun answer(key: String, text: String)
        fun pickImages()
        fun pasteImage(uri: Uri)
        fun picture(key: String, target: ImageView)
        fun openLink(path: String)
        fun lead()
        fun draftChanged(text: String)
    }

    private val details = ChatDetails(this)
    private val composer = ChatComposer(this)
    private val messages = ChatAdapter(this)
    private val timeline = ListView(context)
    private val welcome = k.column()
    private val welcomeTitle = k.text("", 22, k.text)
    private val welcomeDetail = k.text("", 13, k.muted)
    private val latest = k.action("down", "Jump to latest message") { jumpToLatest() }
    private val searchBar = k.row()
    private val search = k.input("Find in loaded messages")
    private val matches = k.text("", 12, k.muted)
    private val checkPosition = Runnable { checkScroll() }
    private val runFind = Runnable { find(0) }
    private var identity = ""
    internal var sessionId = ""
        private set
    private var machine = ""
    private var access = ""
    private var fresh = false
    private var child = false
    private var archive = false
    private var loadingEarlier = false
    private var dragging = false
    private var raw = false
    private var pin = true
    private var tailPasses = 0
    val outgoing = mutableMapOf<String, MutableList<Outgoing>>()
    private var restoring = false
    private var pendingVersion = -1L
    private var acknowledged = -1L
    private var searchIndex = -1
    private var transientDialog: WeakReference<Dialog>? = null
    var onAgentChanged: ((String) -> Unit)? = null

    fun agent(): String = composer.agent
    val showingAgentSelector get() = composer.showingAgentSelector

    init {
        orientation = VERTICAL
        setBackgroundColor(k.bg)
        isSaveFromParentEnabled = false
        initSearch()
        addView(searchBar, MATCH_PARENT, WRAP_CONTENT)
        addView(details, MATCH_PARENT, WRAP_CONTENT)
        val body = FrameLayout(context)
        addView(body, LayoutParams(MATCH_PARENT, 0, 1f))
        timeline.apply {
            setItemsCanFocus(true)
            divider = null
            dividerHeight = 0
            cacheColorHint = Color.TRANSPARENT
            selector = ColorDrawable(Color.TRANSPARENT)
            setPadding(k.dp(10), k.dp(5), k.dp(10), k.dp(5))
            clipToPadding = false
            scrollBarStyle = SCROLLBARS_OUTSIDE_OVERLAY
            isVerticalScrollBarEnabled = true
            overScrollMode = OVER_SCROLL_IF_CONTENT_SCROLLS
            adapter = messages
        }
        body.addView(timeline, MATCH_PARENT, MATCH_PARENT)
        welcome.apply {
            gravity = Gravity.CENTER
            setPadding(k.dp(18), 0, k.dp(18), k.dp(12))
            addView(k.icon("nightwire", k.text), k.dp(62), k.dp(62))
            welcomeTitle.gravity = Gravity.CENTER
            welcomeTitle.setPadding(0, k.dp(16), 0, k.dp(7))
            addView(welcomeTitle, MATCH_PARENT, WRAP_CONTENT)
            welcomeDetail.gravity = Gravity.CENTER
            addView(welcomeDetail, MATCH_PARENT, WRAP_CONTENT)
        }
        body.addView(welcome, MATCH_PARENT, MATCH_PARENT)
        latest.background = k.touch(k.mix(k.panel, k.secondary, .55), 22)
        latest.elevation = k.dp(3).toFloat()
        latest.visibility = GONE
        body.addView(latest, FrameLayout.LayoutParams(k.dp(44), k.dp(44), Gravity.END or Gravity.BOTTOM).apply {
            setMargins(0, 0, k.dp(14), k.dp(8))
        })
        addView(composer, MATCH_PARENT, WRAP_CONTENT)

        timeline.setOnScrollListener(object : AbsListView.OnScrollListener {
            override fun onScrollStateChanged(view: AbsListView, state: Int) {
                dragging = state != AbsListView.OnScrollListener.SCROLL_STATE_IDLE
                if (dragging) {
                    pin = false
                    tailPasses = 0
                }
                checkScroll()
            }
            override fun onScroll(view: AbsListView, first: Int, visible: Int, total: Int) {
                if (dragging && first == 0 && visible > 0 && total > visible && !restoring) older()
                scheduleCheck()
            }
        })
        timeline.addOnLayoutChangeListener { _, _, top, _, bottom, _, oldTop, _, oldBottom ->
            if (bottom - top != oldBottom - oldTop && pin && !dragging) {
                // ListView can discard selection requests made during layout.
                // Realign after the IME and composer have taken their final space.
                tailPasses = 3
            }
            scheduleCheck()
        }
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        // The host activity has already removed system bars and the software keyboard.
        val available = if (MeasureSpec.getMode(heightMeasureSpec) == MeasureSpec.UNSPECIFIED)
            Int.MAX_VALUE else MeasureSpec.getSize(heightMeasureSpec)
        var room = available - if (searchBar.visibility == VISIBLE) k.dp(44) else 0
        details.compact(room < k.dp(220))
        if (room < k.dp(420) && details.visibility == VISIBLE) {
            details.measure(widthMeasureSpec, MeasureSpec.makeMeasureSpec(room.coerceAtLeast(0), MeasureSpec.AT_MOST))
            room -= details.measuredHeight
        }
        composer.fit(room)
        super.onMeasure(widthMeasureSpec, heightMeasureSpec)
    }

    fun render(listResponse: JSONObject, session: JSONObject, page: JSONObject, busy: Boolean,
               machineName: String, machineKey: String = machineName, locationKey: String = session.chatString("id")) {
        val id = session.chatString("id")
        sessionId = id
        machine = machineName.ifEmpty { "Nightwire" }
        val next = "$machineKey\n$id"
        val switched = identity != next
        if (switched) {
            clearView()
            identity = next
        }
        fresh = id.startsWith("new:")
        child = session.isChild()
        archive = session.optBoolean("archive")
        val state = page.chatString("state").ifEmpty { session.chatString("state") }
        val agent = session.chatString("agent").ifEmpty { "codex" }.lowercase()
        val owned = page.optBoolean("owned")
        val token = page.turnToken().orEmpty()
        val running = page.working(session)
        val steer = token.isNotEmpty() && agent != "koji"
        val legacy = session.optBoolean("linked") && !id.startsWith("linked:")
        val writable = !child && !archive && id.isNotEmpty()
        val canSend = writable && (!running || steer || legacy)
        val canClear = writable && !fresh && !running && !busy && state != "External" &&
            page.optJSONObject("context")?.optBoolean("cleared") != true
        access = when (listResponse.chatString("desktop_access")) {
            "full" -> "Full host"
            "workspace-online" -> "Workspace + network"
            "workspace" -> "Workspace write"
            "read" -> "Read-only"
            "ask" -> "Approval required"
            else -> ""
        }
        composer.bind(identity, listResponse, session, agent, fresh, child, archive, busy,
            running, steer, canSend, owned || legacy && running, canClear)
        details.bind(page, agent, state, token, fresh, child, busy, running, canClear)

        pendingVersion = if (child || archive) -1L else page.optLong("unread_version", -1L)
        if (pendingVersion < 0) acknowledged = -1
        loadingEarlier = false
        val echoes = if (archive || child || page.optBoolean("preview")) null else outgoing[locationKey]
        preservePosition { messages.update(page, id, agent, child || archive, echoes) }
        if (echoes?.isEmpty() == true) outgoing.remove(locationKey)
        welcome.visibility = if (messages.count == 0) VISIBLE else GONE
        if (welcome.visibility == VISIBLE) {
            welcomeTitle.text = when {
                fresh -> "What are we building?"
                page.length() == 0 -> "Opening conversation…"
                running -> "Working…"
                else -> "No messages yet"
            }
            updateWelcome()
        }
        scheduleCheck()
    }

    internal fun updateWelcome() {
        onAgentChanged?.invoke(composer.agent)
        val parts = mutableListOf(k.agentName(composer.agent), machine)
        if (fresh && access.isNotEmpty()) parts += access
        welcomeDetail.text = parts.joinToString("   ·   ")
    }

    private fun atEnd(): Boolean {
        val last = timeline.getChildAt(timeline.childCount - 1) ?: return messages.count == 0
        return timeline.lastVisiblePosition == messages.count - 1 &&
            last.bottom <= timeline.height - timeline.paddingBottom + k.dp(5)
    }

    private inline fun preservePosition(update: () -> Boolean) {
        val follow = pin || atEnd()
        // Once a page is prepended the loader moves. Anchor the first real message.
        val first = timeline.firstVisiblePosition
        val skip = if (first == 0 && messages.hasEarlier && timeline.childCount > 1) 1 else 0
        val offset = (timeline.getChildAt(skip)?.top ?: 0) - timeline.paddingTop
        val anchor = messages.anchor(first + skip)
        if (!update()) return
        if (follow && !dragging) {
            jumpToLatest()
            return
        }
        val position = messages.position(anchor)
        if (position >= 0) {
            restoring = true
            // A collapsed tools header is much shorter than an individual raw command.
            timeline.setSelectionFromTop(position, if (messages.anchor(position) == anchor) offset else 0)
        }
    }

    private fun scheduleCheck() {
        removeCallbacks(checkPosition)
        postOnAnimation(checkPosition)
    }

    /** Called after the activity uncovers the conversation or a read receipt failed. */
    fun retrySeen() {
        acknowledged = -1
        scheduleCheck()
    }

    internal fun present(dialog: Dialog) {
        transientDialog?.get()?.dismiss()
        transientDialog = WeakReference(dialog)
        dialog.show()
    }

    fun closeDialogs() {
        transientDialog?.get()?.dismiss()
        transientDialog = null
        details.close()
    }

    private fun checkScroll() {
        restoring = false
        if (!isShown || !isAttachedToWindow || timeline.height <= 0) return
        if (tailPasses > 0 && pin && !dragging && messages.count > 0) {
            if (timeline.isLayoutRequested) {
                scheduleCheck()
                return
            }
            tailPasses--
            val index = messages.count - 1
            val row = timeline.getChildAt(timeline.childCount - 1)
            val bottom = timeline.height - timeline.paddingBottom
            // ListView.scrollListBy clamps its delta to a single viewport. Align
            // the measured row directly, including replies many screens tall.
            if (row == null || timeline.lastVisiblePosition != index) {
                timeline.setSelectionFromTop(index, 0)
                scheduleCheck()
                return
            }
            if (row.bottom > bottom) {
                timeline.setSelectionFromTop(index, bottom - row.height - timeline.paddingTop)
                scheduleCheck()
                return
            }
            tailPasses = 0
        }
        val bottom = atEnd()
        if (!dragging) pin = bottom
        latest.visibility = if (bottom || messages.count == 0) GONE else VISIBLE
        if (!bottom || dragging || child || archive || !hasWindowFocus() ||
            timeline.childCount == 0 || pendingVersion < 0 || pendingVersion == acknowledged ||
            messages.messageCount == 0) return
        if (isLayoutRequested || timeline.isLayoutRequested) {
            scheduleCheck()
            return
        }
        acknowledged = pendingVersion
        actions.seen(pendingVersion)
    }

    internal fun older() {
        if (loadingEarlier || !messages.hasEarlier) return
        loadingEarlier = true
        actions.older()
    }

    fun jumpToLatest() {
        pin = true
        scrollToEnd()
    }

    private fun scrollToEnd() {
        if (messages.count == 0) return
        tailPasses = 3
        timeline.setSelection(messages.count - 1)
        scheduleCheck()
    }

    fun reset(draft: String) {
        clearView()
        identity = ""
        composer.reset(draft)
    }

    private fun clearView() {
        pin = true
        tailPasses = 0
        dragging = false
        pendingVersion = -1
        acknowledged = -1
        restoring = false
        loadingEarlier = false
        latest.visibility = GONE
        hideSearch()
        closeDialogs()
        messages.reset()
    }

    override fun onWindowFocusChanged(focused: Boolean) {
        super.onWindowFocusChanged(focused)
        if (focused) scheduleCheck()
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        scheduleCheck()
    }

    override fun onDetachedFromWindow() {
        removeCallbacks(checkPosition)
        removeCallbacks(runFind)
        closeDialogs()
        super.onDetachedFromWindow()
    }

    private fun initSearch() {
        searchBar.visibility = GONE
        searchBar.setPadding(k.dp(8), 0, k.dp(4), 0)
        search.setSingleLine()
        search.imeOptions = EditorInfo.IME_ACTION_SEARCH
        search.setOnEditorActionListener { _, action, _ ->
            (action == EditorInfo.IME_ACTION_SEARCH).also { if (it) find(1) }
        }
        search.addTextChangedListener(object : TextWatcher {
            override fun afterTextChanged(value: Editable?) {
                removeCallbacks(runFind)
                if (searchBar.visibility == VISIBLE) postDelayed(runFind, 120)
            }
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
        })
        searchBar.addView(search, chatWeight())
        matches.setPadding(k.dp(6), 0, 0, 0)
        searchBar.addView(matches, WRAP_CONTENT, WRAP_CONTENT)
        searchBar.addView(k.action("up", "Previous match") { find(-1) }, k.dp(40), k.dp(44))
        searchBar.addView(k.action("down", "Next match") { find(1) }, k.dp(40), k.dp(44))
        searchBar.addView(k.action("close", "Close search") { hideSearch() }, k.dp(40), k.dp(44))
    }

    fun showSearch() {
        searchBar.visibility = VISIBLE
        search.requestFocus()
        search.selectAll()
        search.post {
            context.getSystemService(InputMethodManager::class.java)
                ?.showSoftInput(search, InputMethodManager.SHOW_IMPLICIT)
        }
    }

    fun hideSearch(): Boolean {
        if (searchBar.visibility != VISIBLE) return false
        context.getSystemService(InputMethodManager::class.java)
            ?.hideSoftInputFromWindow(search.windowToken, 0)
        searchBar.visibility = GONE
        search.setText("")
        matches.text = ""
        searchIndex = -1
        messages.highlight(-1)
        return true
    }

    private fun find(direction: Int) {
        if (searchBar.visibility != VISIBLE) return
        val term = search.text.toString().trim()
        val count = if (term.isEmpty()) 0 else messages.find(term)
        if (count == 0) {
            matches.text = if (term.isEmpty()) "" else "0"
            messages.highlight(-1)
            return
        }
        searchIndex = if (direction == 0) 0 else Math.floorMod(searchIndex + direction, count)
        val position = messages.matchPosition(searchIndex)
        matches.text = "${searchIndex + 1}/$count"
        pin = false
        messages.highlight(position)
        timeline.setSelectionFromTop(position, k.dp(6))
    }

    fun toggleRaw() {
        raw = !raw
        preservePosition {
            messages.raw(raw)
            true
        }
    }
    fun isRaw() = raw
    fun showContext() = details.showContext()
    fun sent() { composer.sent(); jumpToLatest() }
    fun showOutgoing() { composer.showOutgoing(); jumpToLatest() }
    fun failed() = composer.failed()
    fun savedDraft(retry: Pending?) = composer.savedDraft(retry)
    fun addImage(image: JSONObject) = composer.addImage(image)
    fun draftImages(): JSONArray = composer.draftImages()
    fun restoreImages(images: JSONArray) = composer.restoreImages(images)
    fun draftText(): String = composer.text()
    fun hasDraft(): Boolean = composer.text().isNotEmpty() || composer.hasImages()
    fun resend() = messages.resend()
    fun micPermission(granted: Boolean) = composer.voice.permission(granted)
    fun pauseVoice() = composer.voice.pause()
    fun insertText(text: String) = composer.insertText(text)
    fun focusDraft() = composer.focusDraft()

    internal fun quote(value: String) {
        if (archive || child) return
        composer.appendQuote("> " + value.trimEnd().replace("\n", "\n> ") + "\n\n")
        composer.focusDraft()
    }

    internal fun suggest(key: String, question: Int, total: Int, text: String) {
        if (!archive && !child) composer.suggest(key, question, total, text)
    }

    internal fun choicesFor(key: String) = composer.choicesFor(key)
    internal fun refreshSuggestions() = messages.notifyDataSetChanged()

    internal fun clear() {
        if (!composer.hasImages()) actions.clear()
        else android.widget.Toast.makeText(context, "Remove images before clearing context.",
            android.widget.Toast.LENGTH_SHORT).show()
    }
}
