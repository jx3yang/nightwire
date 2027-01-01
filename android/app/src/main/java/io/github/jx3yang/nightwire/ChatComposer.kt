package io.github.jx3yang.nightwire

import android.content.res.Configuration
import android.text.Editable
import android.text.TextWatcher
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject

/** Keep the composer editable during a request. A reply only clears its own draft. */
internal class ChatComposer(private val chat: ChatView) : LinearLayout(chat.context) {
    private val k = chat.k
    private val actions = chat.actions
    private val choices = ChatChoices()
    val agent get() = choices.agent
    private val commands = k.column()
    private val card = k.column()
    private val editor = ChatEditor(k, actions::pasteImage, ::submit)
    private val attach = k.action("attach", "Attach images") {
        if (compactTray && hasImages()) reviewPhotos() else actions.pickImages()
    }
    val voice = PhoneVoice(k, editor)
    private val imageCount = k.text("", 11, k.bg)
    // When the keyboard leaves no room for a separate row, keep the same
    // choices within reach beside the attachment button.
    private val compactMenu = k.action("tune", "Agent, model and effort") { showSettings() }.apply {
        visibility = GONE
    }
    private val stop = k.action("stop", "Stop this turn") { if (stoppable && !busy) actions.stop() }
    private val send = k.action("send", "Send message") { submit() }
    private val agentIcon = k.agent("codex")
    private val agentArrow = k.icon("down", k.muted)
    private val provider = k.row()
    private val controls = k.row()
    val showingAgentSelector get() = fresh && controls.visibility == VISIBLE
    private val model = selector(::chooseModel)
    private val effort = selector(::chooseEffort)
    private val tray = k.row()
    private val previews = HorizontalScrollView(context)
    private val lead = k.button("Open lead session") { actions.lead() }
    private val images = mutableListOf<JSONObject>()
    private var sessionKey = ""
    private var busy = false
    private var fresh = false
    private var running = false
    private var steering = false
    private var writable = false
    private var stoppable = false
    private var clearable = false
    private var silent = false
    private var compactTray = false
    private data class Replies(val key: String, val answers: Map<Int, String>)
    private var replies: Replies? = null
        set(value) {
            if (field == value) return
            field = value
            chat.refreshSuggestions()
        }

    private data class Submission(
        val text: String, val images: List<JSONObject>, val settings: ChatChoices.Pending?,
        val option: Boolean = false
    )

    private var pending: Submission? = null

    init {
        orientation = VERTICAL
        setPadding(k.dp(9), k.dp(4), k.dp(9), k.dp(8))
        addView(lead, MATCH_PARENT, WRAP_CONTENT)
        addView(commands, MATCH_PARENT, WRAP_CONTENT)
        for ((name, description) in listOf("/clear" to "Start fresh, keep history", "/resend" to "Show the latest reply again")) {
            val row = k.button("$name   ·   $description") { editor.setText(name); editor.setSelection(name.length); submit() }
            row.tag = name
            commands.addView(row, MATCH_PARENT, k.dp(42))
        }
        commands.visibility = GONE
        addView(controls, MATCH_PARENT, WRAP_CONTENT)
        card.background = k.glass(21)
        card.setPadding(k.dp(5), k.dp(3), k.dp(5), k.dp(3))
        addView(card, MATCH_PARENT, WRAP_CONTENT)
        previews.apply {
            isHorizontalScrollBarEnabled = false
            visibility = GONE
            addView(tray, WRAP_CONTENT, WRAP_CONTENT)
        }
        card.addView(previews, MATCH_PARENT, WRAP_CONTENT)
        val box = k.row().apply {
            isBaselineAligned = false
            gravity = Gravity.CENTER_VERTICAL
        }
        for ((button, icon) in listOf(attach to "attach", voice.button to "mic", compactMenu to "tune",
            stop to "stop", send to "send")) {
            button.setImageDrawable(Glyph(icon, k.text, k.dp(25)))
        }
        val attachments = FrameLayout(context).apply {
            addView(attach, MATCH_PARENT, MATCH_PARENT)
            imageCount.apply {
                background = k.round(k.accent, 10)
                gravity = Gravity.CENTER
                visibility = GONE
            }
            addView(imageCount, FrameLayout.LayoutParams(k.dp(18), k.dp(18), Gravity.END or Gravity.TOP))
        }
        box.addView(attachments, k.dp(44), k.dp(50))
        box.addView(compactMenu, k.dp(48), k.dp(50))
        editor.addTextChangedListener(object : TextWatcher {
            override fun afterTextChanged(value: Editable?) {
                if (!silent) actions.draftChanged(value?.toString().orEmpty())
                updateAction()
            }
            override fun beforeTextChanged(text: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(text: CharSequence?, start: Int, before: Int, count: Int) {}
        })
        box.addView(editor, chatWeight())
        box.addView(voice.button, k.dp(44), k.dp(50))
        stop.setColorFilter(k.danger)
        stop.background = k.touch(k.alpha(k.danger, .11), 22)
        box.addView(stop, k.dp(48), k.dp(48))
        editor.setOnLongClickListener {
            if (editor.hasSelection() || busy) return@setOnLongClickListener false
            editor.parent.requestDisallowInterceptTouchEvent(true)
            voice.hold()
            true
        }
        editor.setOnTouchListener { _, event ->
            when (event.actionMasked) {
                android.view.MotionEvent.ACTION_UP -> voice.release(false)
                android.view.MotionEvent.ACTION_CANCEL -> voice.release(true)
            }
            false
        }
        send.setColorFilter(k.bg)
        // Preserve a generous tap target while matching the optical weight of the mic.
        send.background = android.graphics.drawable.InsetDrawable(k.touch(k.accent, 19), k.dp(6))
        send.setPadding(k.dp(12), k.dp(12), k.dp(12), k.dp(12))
        box.addView(send, LayoutParams(k.dp(50), k.dp(50)).apply {
            setMargins(k.dp(4), 0, k.dp(2), 0)
        })
        card.addView(box, MATCH_PARENT, WRAP_CONTENT)
        provider.apply {
            setPadding(k.dp(2), 0, k.dp(2), 0)
            gravity = Gravity.CENTER
            addView(agentIcon, k.dp(24), k.dp(24))
            addView(agentArrow, k.dp(12), k.dp(12))
            background = k.touch(0, 12)
            setOnClickListener { chooseAgent() }
        }
        controls.apply {
            setPadding(0, k.dp(2), 0, k.dp(6))
            addView(provider, LayoutParams(k.dp(48), k.dp(40)).apply { marginEnd = k.dp(4) })
            addView(model, LayoutParams(0, k.dp(40), 1f).apply { marginEnd = k.dp(6) })
            addView(effort, WRAP_CONTENT, k.dp(40))
        }
    }

    /** Keep the editor, send and stop reachable above a landscape keyboard. */
    override fun onDetachedFromWindow() {
        voice.cancel()
        super.onDetachedFromWindow()
    }

    fun fit(available: Int) {
        val compact = available < k.dp(182)
        val trayHidden = hasImages() && available < k.dp(260)
        val editable = visibility == VISIBLE && card.visibility == VISIBLE
        controls.visibility = if (editable && !compact) VISIBLE else GONE
        compactMenu.visibility = if (editable && compact) VISIBLE else GONE
        if (compactTray != trayHidden) {
            compactTray = trayHidden
            updateTrayVisibility()
        }
        val lines = when {
            compact -> 1
            available < k.dp(275) -> 2
            resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE -> 2
            else -> 5
        }
        if (editor.maxLines != lines) editor.maxLines = lines
    }

    private fun showSettings() {
        if (busy) return
        chat.present(ChatSheet(k, "Session settings").apply {
            if (fresh) choice("Agent · ${k.agentName(agent)}") { chooseAgent() }
            choice("Model · ${model.text}") { chooseModel() }
            choice("Effort · ${effort.text}") { chooseEffort() }
            if (!fresh) choice("Session context") { chat.showContext() }
        })
    }

    private fun reviewPhotos() {
        chat.present(ChatSheet(k, "Attached images").apply {
            choice("Attach more images") { actions.pickImages() }
            for ((index, image) in images.withIndex()) {
                val line = k.row()
                val name = image.chatString("name").ifEmpty { "Image ${index + 1}" }
                line.addView(ChatPictures.draft(chat, image), k.dp(50), k.dp(50))
                line.addView(k.text(name, 13, k.text).apply { setPadding(k.dp(8), 0, 0, 0) }, chatWeight())
                line.addView(k.action("close", "Remove $name") {
                    if (images.remove(image)) {
                        body.removeView(line)
                        rebuildTray()
                        actions.draftChanged(this@ChatComposer.text())
                    }
                })
                body.addView(line, LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = k.dp(7) })
            }
        })
    }

    private fun selector(clicked: () -> Unit) = k.text("", 13, k.text).apply {
        gravity = Gravity.CENTER
        background = k.touch(k.alpha(k.accent, .10), 12)
        setPadding(k.dp(11), 0, k.dp(11), 0)
        maxLines = 1
        ellipsize = TextUtils.TruncateAt.END
        setCompoundDrawablesWithIntrinsicBounds(null, null, Glyph("down", k.muted, k.dp(12)), null)
        compoundDrawablePadding = k.dp(4)
        setOnClickListener { clicked() }
    }

    fun bind(identity: String, listResponse: JSONObject, session: JSONObject,
             agent: String, fresh: Boolean, child: Boolean, archive: Boolean, busy: Boolean,
             running: Boolean, steer: Boolean, canSend: Boolean, canStop: Boolean, canClear: Boolean) {
        if (sessionKey != identity || child || archive) voice.cancel()
        if (sessionKey != identity) {
            sessionKey = identity
            replies = null
        }
        choices.bind(identity, listResponse.optJSONObject("catalog"), session, agent, fresh)
        this.busy = busy
        this.fresh = fresh
        this.running = running
        steering = steer
        writable = canSend
        stoppable = canStop
        clearable = canClear
        visibility = if (archive && !child) GONE else VISIBLE
        lead.visibility = if (child) VISIBLE else GONE
        card.visibility = if (child) GONE else VISIBLE
        if (child || archive) {
            commands.visibility = GONE
            controls.visibility = GONE
            compactMenu.visibility = GONE
            return
        }
        val hint = when {
            steering -> "Steer…"
            running && !writable -> "Draft…"
            else -> "Message…"
        }
        if (editor.hint != hint) editor.hint = hint
        stop.visibility = if (canStop) VISIBLE else GONE
        stop.isEnabled = !busy
        stop.alpha = if (busy) .4f else 1f
        bindChoices()
        updateAction()
    }

    private fun bindChoices() {
        val name = k.agentName(agent)
        k.bindAgent(agentIcon, agent)
        // Existing sessions already identify the agent in the title bar.
        provider.visibility = if (fresh) VISIBLE else GONE
        provider.contentDescription = "Agent · $name"
        provider.tooltipText = provider.contentDescription
        provider.isEnabled = fresh && !busy
        compactMenu.isEnabled = !busy
        val label = choices.modelName.ifEmpty { "Model" }
        val level = choices.effort.ifEmpty { choices.defaultEffort }.ifEmpty { "Effort" }
        if (model.text != label) model.text = label
        if (effort.text != level) effort.text = level
        model.contentDescription = "Model · $label"
        effort.contentDescription = "Effort · $level"
        effort.maxWidth = maxOf(k.dp(90), (resources.displayMetrics.widthPixels * .45f).toInt())
        for (control in listOf(model, effort)) {
            control.tooltipText = control.contentDescription
            control.isEnabled = !busy
            control.setTextColor(if (control == model && choices.pending.model != null ||
                control == effort && choices.pending.effort != null) k.live else k.text)
        }
        chat.updateWelcome()
    }

    private fun chooseAgent() {
        if (!fresh || busy) return
        val key = sessionKey
        chat.present(ChatSheet(k, "New session").apply {
            for (item in listOf("codex", "claude", "koji")) {
                choice(k.agentName(item), item == agent) {
                    if (key == sessionKey && fresh && !busy) {
                        choices.pickAgent(item)
                        bindChoices()
                    }
                }
            }
        })
    }

    private fun chooseModel() = choose("Model", choices.models, choices.model,
        choices.defaultModel, choices::pickModel)

    private fun chooseEffort() = choose("Reasoning effort", choices.efforts, choices.effort,
        choices.defaultEffort, choices::pickEffort)

    private fun choose(title: String, values: List<String>, selected: String, default: String,
                       onSelect: (String) -> Unit) {
        val key = sessionKey
        chat.present(ChatSheet(k, title).apply {
            if (running) text("Changes apply to the next turn. Steering keeps the current settings.")
            for (value in values) {
                val label = value.ifEmpty { if (default.isEmpty()) "Use host setting" else "$default · host setting" }
                choice(label, value == selected) {
                    if (sessionKey == key && !busy) {
                        onSelect(value)
                        bindChoices()
                    }
                }
            }
        })
    }

    private fun updateAction() {
        val prefix = text().lowercase()
        var shown = false
        for (i in 0 until commands.childCount) {
            val row = commands.getChildAt(i)
            val match = !busy && !fresh && card.visibility == VISIBLE && prefix.startsWith("/") && (row.tag as String).startsWith(prefix)
            row.visibility = if (match) VISIBLE else GONE
            shown = shown || match
        }
        commands.visibility = if (shown) VISIBLE else GONE
        val clear = prefix.trim() == "/clear"
        val replay = prefix.trim() == "/resend"
        val label = when {
            replay -> "Show latest reply"
            clear -> "Clear conversation context"
            steering -> "Steer this turn"
            else -> "Send message"
        }
        if (send.contentDescription != label) {
            send.contentDescription = label
            send.tooltipText = label
        }
        val enabled = !busy && (if (replay) true else if (clear) clearable else writable) &&
            (hasImages() || !editor.text.isNullOrBlank())
        send.isEnabled = enabled
        send.alpha = if (enabled) 1f else .38f
    }

    private fun submit() {
        if (busy) return
        val original = text()
        voice.cancel()
        if (original.trim().equals("/resend", true)) {
            editor.setText("")
            chat.resend()
            return
        }
        if (original.trim().equals("/clear", true)) {
            if (!clearable) {
                Toast.makeText(context, "Clear is available after the turn finishes.", Toast.LENGTH_SHORT).show()
                return
            }
            if (!hasImages()) pending = Submission(original, emptyList(), null)
            chat.clear()
            return
        }
        if (!writable || original.isBlank() && !hasImages()) return
        val settings = if (running) null else choices.pending
        pending = Submission(original, images.toList(), settings)
        actions.send(original, agent, settings?.model, settings?.effort, draftImages())
    }

    private var lifted = false

    fun showOutgoing() {
        if (pending == null) return
        lifted = true
        if (pending?.option == true) return
        silent = true
        editor.text?.clear()
        silent = false
        images.clear()
        rebuildTray()
        updateAction()
    }

    // Keep the retry copy in encrypted draft storage even though its
    // contents have already moved from the editor to a bubble.
    fun savedDraft(retry: Pending?): Draft {
        val sent = pending?.takeIf { lifted } ?: return Draft(text(), draftImages(), retry)
        return Draft(sent.text + text(), JSONArray().apply {
            sent.images.forEach { put(it) }
            images.forEach { put(it) }
        }, retry)
    }

    fun failed() {
        if (!lifted) return
        val saved = savedDraft(null)
        reset(saved.text)
        restoreImages(saved.images)
        updateAction()
    }

    fun sent() {
        val sent = pending ?: return
        pending = null
        sent.settings?.let(choices::sent)
        if (lifted) {
            lifted = false
            return
        }
        // Users often type the next instruction while the first one is in flight.
        val current = text()
        if (sent.text.isNotEmpty() && current.startsWith(sent.text)) {
            editor.editableText.delete(0, sent.text.length)
        }
        if (sent.images.isNotEmpty()) {
            images.removeAll { picture -> sent.images.any { it === picture } }
            rebuildTray()
            actions.draftChanged(text())
        }
        replies = null
        updateAction()
    }

    fun reset(draft: String) {
        voice.cancel()
        lifted = false
        pending = null
        silent = true
        editor.setText(draft)
        editor.setSelection(draft.length)
        silent = false
        images.clear()
        rebuildTray()
        replies = null
    }

    fun text() = editor.text?.toString().orEmpty()
    fun hasImages() = images.isNotEmpty()
    fun draftImages() = JSONArray().also { result -> images.forEach { result.put(it) } }

    fun restoreImages(saved: JSONArray) {
        images.clear()
        saved.eachObject { if (it.chatString("data").isNotEmpty()) images += it }
        rebuildTray()
    }

    fun addImage(image: JSONObject) {
        if (image.chatString("data").isEmpty()) return
        if (!ChatPictures.fits(images, image)) {
            Toast.makeText(context,
                "Photo skipped. The combined images exceed the host limit. Send this batch first.",
                Toast.LENGTH_LONG).show()
            return
        }
        images += image
        rebuildTray()
        actions.draftChanged(text())
        previews.post { previews.fullScroll(View.FOCUS_RIGHT) }
    }

    private fun updateTrayVisibility() {
        previews.visibility = if (hasImages() && !compactTray) VISIBLE else GONE
        imageCount.visibility = if (hasImages() && compactTray) VISIBLE else GONE
        imageCount.text = images.size.toString()
        attach.contentDescription = if (hasImages() && compactTray)
            "Review ${images.size} attached images" else "Attach images"
    }

    private fun rebuildTray() {
        // Imports finish one by one. Reusing an existing tile avoids decoding the
        // first photo ten times when a user shares a whole batch from the gallery.
        val tiles = (0 until tray.childCount).map { tray.getChildAt(it) }.toMutableList()
        tray.removeAllViews()
        updateTrayVisibility()
        for (image in images) {
            val existing = tiles.indexOfFirst { it.tag === image }
            if (existing >= 0) {
                tray.addView(tiles.removeAt(existing))
                continue
            }
            val name = image.chatString("name").ifEmpty { "image" }
            val frame = FrameLayout(context).apply { tag = image }
            val picture = ChatPictures.draft(chat, image)
            frame.addView(picture, FrameLayout.LayoutParams(k.dp(66), k.dp(66)).apply {
                setMargins(k.dp(4), k.dp(8), k.dp(6), k.dp(4))
            })
            val remove = k.action("close", "Remove $name") {
                images.remove(image)
                rebuildTray()
                actions.draftChanged(text())
            }
            remove.background = k.touch(k.alpha(k.bg, .91), 17)
            frame.addView(remove, FrameLayout.LayoutParams(k.dp(32), k.dp(32), Gravity.END or Gravity.TOP))
            tray.addView(frame, WRAP_CONTENT, WRAP_CONTENT)
        }
        updateAction()
    }

    fun insertText(text: String) {
        val data = editor.editableText
        val start = editor.selectionStart.takeIf { it >= 0 } ?: data.length
        val end = editor.selectionEnd.takeIf { it >= 0 } ?: start
        data.replace(minOf(start, end), maxOf(start, end), text)
        editor.setSelection(minOf(start, end) + text.length)
    }

    fun appendQuote(value: String) {
        val draft = editor.editableText
        editor.setSelection(draft.length)
        insertText(if (draft.isEmpty() || draft.last() == '\n') value else "\n$value")
    }

    fun choicesFor(key: String): Map<Int, String>? = replies?.takeIf { it.key == key }?.answers

    fun suggest(key: String, question: Int, total: Int, text: String) {
        if (busy || !writable) return
        val block = replies?.takeIf { it.key == key }
        val answers = sortedMapOf<Int, String>()
        block?.let { answers.putAll(it.answers) }
        answers[question] = text
        if (answers.size < total) {
            replies = Replies(key, answers)
            return
        }
        replies = null
        val value = answers.values.joinToString("\n")
        val settings = if (running) null else choices.pending
        pending = Submission(value, emptyList(), settings, option = true)
        actions.send(value, agent, settings?.model, settings?.effort, JSONArray())
    }

    fun focusDraft() {
        if (!editor.requestFocus()) return
        editor.post {
            context.getSystemService(InputMethodManager::class.java)
                ?.showSoftInput(editor, InputMethodManager.SHOW_IMPLICIT)
        }
    }
}
