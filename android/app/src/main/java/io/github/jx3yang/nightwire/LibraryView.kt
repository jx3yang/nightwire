package io.github.jx3yang.nightwire

import android.content.ClipData
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.text.Editable
import android.text.TextUtils
import android.text.TextWatcher
import android.view.DragEvent
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.BaseAdapter
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.TextView
import org.json.JSONObject

/** Drawer contents. Only visible rows own Android views, even on hosts with years of history. */
internal class LibraryView(private val k: Kit, private val actions: Actions) : LinearLayout(k.context) {
    interface Actions {
        fun open(id: String)
        fun create(folder: String)
        fun home()
        fun settings()
        fun machines()
        fun refresh()
        fun organize(revision: Long, library: JSONObject)
    }

    private var model = LibraryModel.read(null)
    private var snapshot: JSONObject? = null
    private var revision = -1L
    private var online = false
    private var selection: String? = null
    private var latest = false
    private data class Position(val id: String?, val folder: String, val top: Int)
    private val positions = mutableMapOf<Boolean, Position>()
    private var moved: Position? = null
    private val folded = mutableSetOf<String>()
    private val expanded = mutableSetOf<String>()
    private val editable get() = online && revision >= 0
    private var rows = emptyList<LibraryRow>()
    private val adapter = Rows()
    private val list = TreeList()
    private val heading = k.row()
    val closeDrawer = k.action("close", "Close sessions") {}.apply { visibility = GONE }
    private val modes = k.row()
    private val footer = k.row()
    private val separator = k.divider()
    private val machine = caption(14, k.text)
    private val status = caption(12, k.muted)
    private val empty = k.text("", 14, k.muted)
    private val homeButton = k.button("Home") { actions.home() }
    private val foldersTab = k.button("Folders") { switch(false) }
    private val latestTab = k.button("Latest") { switch(true) }
    private val addFolder = k.action("folder_add", "New folder") { newFolder() }
    private val search = k.input("Search sessions")
    private val reload = k.action("refresh", "Refresh sessions") { actions.refresh() }
    private val clear = k.action("close", "Clear search") { search.setText("") }

    init {
        orientation = VERTICAL
        setPadding(k.dp(10), k.dp(10), k.dp(10), k.dp(4))
        background = k.glass(22)
        addView(heading.apply {
            addView(homeButton.apply {
                setCompoundDrawablesWithIntrinsicBounds(Glyph("home", k.accent, k.dp(18)), null, null, null)
                contentDescription = "Home"
                compoundDrawablePadding = k.dp(8)
                background = k.touch(0, 14)
            })
            addView(k.row().apply {
                gravity = Gravity.CENTER
                minimumHeight = k.dp(48)
                setPadding(k.dp(8), k.dp(7), k.dp(8), k.dp(7))
                background = k.touch(k.accent, 14)
                addView(k.icon("new", k.bg), k.dp(18), k.dp(18))
                addView(k.text("New session", 14, k.bg).apply {
                    typeface = Typeface.DEFAULT_BOLD
                    gravity = Gravity.CENTER
                    setPadding(k.dp(6), 0, 0, 0)
                })
                isFocusable = true
                contentDescription = "New session"
                setOnClickListener { actions.create("") }
            }, chatWeight())
            addView(closeDrawer)
        }, MATCH_PARENT, WRAP_CONTENT)
        search.apply {
            setSingleLine()
            minHeight = k.dp(48)
            imeOptions = EditorInfo.IME_ACTION_SEARCH or EditorInfo.IME_FLAG_NO_EXTRACT_UI
            setPadding(k.dp(8), 0, 0, 0)
            background = null
            setOnFocusChangeListener { _, _ -> this@LibraryView.requestLayout() }
            setOnEditorActionListener { _, action, _ ->
                if (action != EditorInfo.IME_ACTION_SEARCH) false
                else {
                    context.getSystemService(InputMethodManager::class.java)?.hideSoftInputFromWindow(windowToken, 0)
                    clearFocus()
                    val term = text.toString().trim()
                    if (term.isNotEmpty()) {
                        rows.firstNotNullOfOrNull {
                            (it as? LibraryRow.Chat)?.entry?.takeIf { entry -> model.matches(entry, term) }
                        }?.let(::openChat)
                    }
                    true
                }
            }
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    clear.visibility = if (s.isNullOrEmpty()) GONE else VISIBLE
                    reload.visibility = if (s.isNullOrEmpty()) VISIBLE else GONE
                    refresh(top = true)
                }
            })
        }
        addView(k.row().apply {
            setPadding(k.dp(12), 0, 0, 0)
            background = k.round(k.alpha(k.bg, .55), 14)
            addView(k.icon("search", k.muted), k.dp(19), k.dp(19))
            addView(search, chatWeight())
            addView(reload)
            addView(clear.apply { visibility = GONE })
        }, LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = k.dp(10) })
        addView(modes.apply {
            addView(k.row().apply {
                background = k.round(k.alpha(k.bg, .55), 14)
                addView(foldersTab, chatWeight())
                addView(latestTab, chatWeight())
            }, chatWeight())
            addView(addFolder.apply {
                setOnDragListener { view, event -> dragFolderTarget(view, event) }
            })
        }, LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { setMargins(0, k.dp(8), 0, k.dp(4)) })
        addView(FrameLayout(context).apply {
            addView(empty.apply {
                gravity = Gravity.CENTER
                setPadding(k.dp(12), 0, k.dp(12), 0)
            }, MATCH_PARENT, MATCH_PARENT)
            addView(list, MATCH_PARENT, MATCH_PARENT)
        }, LayoutParams(MATCH_PARENT, 0, 1f))
        list.emptyView = empty
        list.adapter = adapter
        addView(separator)
        addView(footer.apply {
            setPadding(0, k.dp(4), 0, 0)
            addView(k.row().apply {
                isFocusable = true
                minimumHeight = k.dp(56)
                setPadding(k.dp(8), 0, k.dp(4), 0)
                background = k.touch(0, 13)
                addView(k.icon("machine", k.muted), k.dp(20), k.dp(20))
                addView(k.column().apply {
                    setPadding(k.dp(10), 0, 0, 0)
                    addView(machine)
                    status.setPadding(0, k.dp(3), 0, 0)
                    addView(status)
                }, chatWeight())
                addView(k.icon("down", k.muted), k.dp(16), k.dp(16))
                setOnClickListener { actions.machines() }
            }, chatWeight())
            addView(k.action("gear", "Settings") { actions.settings() })
        }, MATCH_PARENT, WRAP_CONTENT)
        switch(false, initial = true)
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val width = MeasureSpec.getSize(widthMeasureSpec)
        val small = width - (if (closeDrawer.visibility == VISIBLE) k.dp(48) else 0) < k.dp(300 * resources.configuration.fontScale)
        if (small != homeButton.text.isEmpty()) {
            homeButton.text = if (small) "" else "Home"
            homeButton.compoundDrawablePadding = if (small) 0 else k.dp(8)
            val inset = k.dp(if (small) 5 else 14)
            for (tab in listOf(foldersTab, latestTab)) tab.setPadding(inset, k.dp(7), inset, k.dp(7))
        }
        // Preserve room for results when a landscape keyboard takes most of the display.
        val h = MeasureSpec.getSize(heightMeasureSpec)
        val typing = search.hasFocus() && h in 1 until k.dp(345)
        heading.visibility = if (typing) GONE else VISIBLE
        footer.visibility = heading.visibility
        separator.visibility = heading.visibility
        modes.visibility = if (typing && h < k.dp(210)) GONE else VISIBLE
        super.onMeasure(widthMeasureSpec, heightMeasureSpec)
    }

    fun render(listResponse: JSONObject?, selectedId: String?, machineName: String, online: Boolean) {
        // The host controller gives us immutable snapshots. Chat events may redraw this
        // drawer several times while the session list itself stays unchanged.
        val changed = listResponse !== snapshot
        if (machine.text != machineName) machine.text = machineName
        if (online != this.online || changed || status.text.isEmpty()) {
            status.text = if (online) listResponse.chatString("health").ifBlank { "Connected" } else "Offline"
            status.setTextColor(if (online) k.muted else k.danger)
        }
        if (!changed && selection == selectedId && this.online == online) return
        val reveal = selectedId != null && (selection != selectedId || selectedId !in model.byId)
        this.online = online
        selection = selectedId
        val previousRevision = revision
        if (changed) {
            snapshot = listResponse
            revision = if (listResponse?.optJSONObject("library") != null) listResponse.optLong("revision", -1) else -1
            model = LibraryModel.read(listResponse)
            if (listResponse != null) {
                expanded.retainAll(model.byId.keys)
                folded.retainAll(model.book.folders.toSet())
            }
        }
        val destination = if (revision != previousRevision) moved.also { moved = null } else null
        if (destination != null && destination.id?.let(model.byId::get)?.let(model.book::folder) == destination.folder) {
            if (!latest && search.text.isBlank() && !reveal) {
                refresh(revealId = destination.id)
                return
            }
        }
        refresh(revealId = if (reveal) selectedId else null)
    }

    private fun openChat(entry: ChatEntry) {
        if (search.text.isNotEmpty()) {
            search.setText("")
            refresh(revealId = entry.id)
        }
        actions.open(entry.id)
    }

    fun openSearch() {
        search.requestFocus()
        search.post { context.getSystemService(InputMethodManager::class.java)?.showSoftInput(search, 0) }
    }

    private fun switch(byActivity: Boolean, initial: Boolean = false, reveal: String? = null) {
        if (!initial && latest == byActivity && reveal == null) return
        if (search.text.isBlank() && !initial) {
            val row = rows.getOrNull(list.firstVisiblePosition)
            val top = list.getChildAt(0)?.top
            // At the top, always show the newest result rather than anchoring to an old lead.
            if (row == null || top == null || list.firstVisiblePosition == 0 && top >= 0) positions.remove(latest)
            else positions[latest] = Position((row as? LibraryRow.Chat)?.entry?.id, row.folder, top)
        }
        latest = byActivity
        moved = null
        for (tab in listOf(foldersTab, latestTab)) {
            val chosen = latest == (tab === latestTab)
            tab.isSelected = chosen
            tab.setTextColor(if (chosen) k.text else k.muted)
            tab.background = k.touch(if (chosen) k.alpha(k.accent, .16) else 0, 13)
        }
        refresh(top = true, revealId = reveal)
        val pos = positions[latest] ?: return
        if (reveal != null || search.text.isNotBlank()) return
        val index = rows.indexOfFirst {
            if (pos.id == null) it is LibraryRow.Header && it.folder == pos.folder
            else it is LibraryRow.Chat && it.entry.id == pos.id
        }
        if (index >= 0) list.setSelectionFromTop(index, pos.top)
    }

    private fun refresh(top: Boolean = false, revealId: String? = null) {
        // Reveal a newly selected chat, but never reopen a fold just because a host polled again.
        revealId?.let { model.byId[it] }?.let { entry ->
            val parents = model.parents(entry)
            parents.forEach { expanded.add(it.id) }
            if (!latest) folded.remove(model.book.folder(parents.lastOrNull() ?: entry))
        }
        addFolder.visibility = if (editable && !latest) VISIBLE else GONE
        rows = if (snapshot == null) emptyList() else model.rows(
            latest, search.text.toString(), folded, expanded, foldersOnly = drag?.source is LibraryRow.Header
        )
        empty.text = when {
            search.text.isNotBlank() -> "No matching sessions"
            !online -> "Choose a machine to connect"
            else -> "Start a new session"
        }
        adapter.notifyDataSetChanged()
        if (top) list.setSelection(0)
        if (revealId != null) {
            val index = rows.indexOfFirst { it is LibraryRow.Chat && it.entry.id == revealId }
            if (index >= 0 && (top || index !in list.firstVisiblePosition..list.lastVisiblePosition)) {
                list.setSelectionFromTop(maxOf(0, index - 1), 0)
            }
        }
    }

    private fun caption(size: Int, color: Int) = k.text("", size, color).apply {
        maxLines = 1
        ellipsize = TextUtils.TruncateAt.END
    }

    private fun titleLabel() = k.text("", 15, k.text).apply {
        maxLines = 2
        ellipsize = TextUtils.TruncateAt.END
    }

    private fun toggle(set: MutableSet<String>, key: String) {
        if (!set.add(key)) set.remove(key)
        refresh()
    }

    private inner class Rows : BaseAdapter() {
        override fun getCount() = rows.size
        override fun getItem(position: Int) = rows[position]
        override fun getItemId(position: Int) = position.toLong()
        override fun getViewTypeCount() = 2
        override fun getItemViewType(position: Int) = if (rows[position] is LibraryRow.Header) 0 else 1
        override fun getView(position: Int, convertView: View?, parent: ViewGroup): View =
            when (val row = rows[position]) {
                is LibraryRow.Header -> (convertView as? HeaderView ?: HeaderView()).apply { bind(row) }
                is LibraryRow.Chat -> (convertView as? ChatRow ?: ChatRow()).apply { bind(row) }
            }
    }

    private fun mark(icon: View, dot: View, inset: Int = 0) = FrameLayout(context).apply {
        addView(icon, FrameLayout.LayoutParams(k.dp(30), k.dp(30), Gravity.CENTER))
        addView(dot, FrameLayout.LayoutParams(k.dp(11), k.dp(11), Gravity.TOP or Gravity.END).apply {
            topMargin = k.dp(inset)
            marginEnd = k.dp(inset)
        })
    }

    private fun unreadDot() = View(context).apply {
        background = k.round(k.dot, 6).apply { setStroke(k.dp(1.5), k.panel) }
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    private inner class HeaderView : LinearLayout(k.context) {
        private lateinit var value: LibraryRow.Header
        private val arrow = k.icon("right", k.muted)
        private val name = titleLabel()
        private val count = caption(12, k.muted)
        private val dot = unreadDot()
        private val plus = k.action("new", "New session") { actions.create(value.folder) }
        private val options = k.action("more", "Folder options") { folderMenu(value.folder) }

        init {
            gravity = Gravity.CENTER_VERTICAL
            minimumHeight = k.dp(50)
            background = k.touch(0, 13)
            isFocusable = true
            addView(arrow, k.dp(18), k.dp(18))
            addView(mark(k.icon("folder", k.accent).apply { setPadding(k.dp(4), k.dp(4), k.dp(4), k.dp(4)) }, dot, 3),
                k.dp(34), k.dp(34))
            addView(name, chatWeight())
            addView(count)
            addView(plus)
            addView(options.apply { imageAlpha = 184 })
            setOnClickListener { toggle(folded, value.folder) }
            setOnLongClickListener { startDrag(this, value) }
        }

        fun bind(row: LibraryRow.Header) {
            value = row
            val title = folderLabel(row.folder)
            name.text = title
            name.typeface = if (row.unread) Typeface.DEFAULT_BOLD else Typeface.DEFAULT
            count.text = row.count.toString()
            dot.visibility = if (row.unread) VISIBLE else GONE
            arrow.rotation = if (row.folded) 0f else 90f
            isClickable = search.text.isBlank()
            plus.contentDescription = "New session in $title"
            options.contentDescription = "$title folder options"
            val archived = row.folder.equals("Archived", true)
            plus.visibility = if (archived) GONE else VISIBLE
            options.visibility = if (editable && !archived) VISIBLE else GONE
            contentDescription = listOfNotNull(
                title, "${row.count} sessions", if (row.unread) "Unread" else null,
                if (row.folded) "Collapsed" else "Expanded"
            ).joinToString(", ")
        }
    }

    private inner class ChatRow : LinearLayout(k.context) {
        private lateinit var value: LibraryRow.Chat
        private val icon = k.agent(null)
        private val dot = unreadDot()
        private val title = titleLabel()
        private val state = caption(12, k.muted)
        private val branch = k.button("") { toggle(expanded, value.entry.id) }
        private val options = k.action("more", "Session options") { edit(value.entry.id) }
        private val connector = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = k.alpha(k.accent, .36)
            strokeWidth = maxOf(1f, k.dp(1).toFloat())
        }
        private val normal = k.touch(0, 14)
        private val selected = k.touch(k.alpha(k.accent, .16), 14)
        private var indent = k.dp(15)

        init {
            gravity = Gravity.CENTER_VERTICAL
            isFocusable = true
            minimumHeight = k.dp(58)
            setWillNotDraw(false)
            addView(mark(icon, dot), k.dp(34), k.dp(34))
            addView(k.column().apply {
                setPadding(k.dp(8), k.dp(6), k.dp(4), k.dp(6))
                addView(title)
                state.setPadding(0, k.dp(3), 0, 0)
                addView(state)
            }, chatWeight())
            branch.setPadding(k.dp(4), 0, k.dp(4), 0)
            branch.textSize = 12f
            branch.background = k.touch(0, 12)
            addView(branch)
            addView(options.apply { imageAlpha = 184 })
            setOnClickListener { openChat(value.entry) }
            setOnLongClickListener { startDrag(this, value) }
        }

        fun bind(row: LibraryRow.Chat) {
            value = row
            val entry = row.entry
            val active = selection == entry.id
            val unread = entry.showUnread
            background = if (active) selected else normal
            isActivated = active
            k.bindAgent(icon, entry.agent)
            title.text = model.book.title(entry).ifBlank { k.agentName(entry.agent) }
            title.typeface = if (unread) Typeface.DEFAULT_BOLD else Typeface.DEFAULT
            val current = when (entry.state) {
                "Running" -> "Working"
                "Completed", "Complete", "Succeeded" -> "Done"
                "External" -> "Open elsewhere"
                "Idle", "" -> "Ready"
                else -> entry.state
            }
            val location = if (latest && row.folder.isNotEmpty()) "  ·  ${row.folder}" else ""
            state.text = "${k.agentName(entry.agent)}  ·  $current$location"
            state.setTextColor(when (current) {
                "Working" -> k.live
                "Failed" -> k.danger
                else -> if (active) k.accent else k.muted
            })
            dot.visibility = if (unread) VISIBLE else GONE
            contentDescription = listOfNotNull(
                title.text, state.text, if (unread) "Unread" else null, if (active) "Current session" else null
            ).joinToString(", ")
            branch.visibility = if (row.children > 0 && search.text.isBlank()) VISIBLE else GONE
            if (branch.visibility == VISIBLE) {
                branch.text = if (row.children > 99) "99+" else row.children.toString()
                val dir = if (row.expanded) "down" else "right"
                branch.setCompoundDrawablesWithIntrinsicBounds(Glyph(dir, k.accent, k.dp(16)), null, null, null)
                val label = if (row.children == 1) "subagent" else "subagents"
                branch.contentDescription = (if (row.expanded) "Collapse" else "Expand") + " ${row.children} $label"
            }
            options.contentDescription = "${title.text} options"
            options.visibility = if (editable) VISIBLE else GONE
            invalidate()
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            val w = MeasureSpec.getSize(widthMeasureSpec)
            val depth = value.depth.coerceAtMost(4)
            val narrow = w < k.dp(300 * resources.configuration.fontScale)
            val lines = if (narrow) 2 else 1
            if (state.maxLines != lines) state.maxLines = lines
            indent = if (narrow) k.dp(8) else k.dp(15)
            val start = k.dp(9) + depth * indent
            if (paddingLeft != start) setPadding(start, 0, 0, 0)
            super.onMeasure(widthMeasureSpec, heightMeasureSpec)
        }

        override fun onDraw(canvas: Canvas) {
            super.onDraw(canvas)
            if (!::value.isInitialized || value.depth == 0) return
            val center = height / 2f
            val depth = minOf(value.depth, 4)
            for (i in 1..depth) {
                val x = k.dp(9) + (i - 1) * indent + indent / 3f
                if (i == depth) {
                    canvas.drawLine(x, 0f, x, if (value.last) center else height.toFloat(), connector)
                    canvas.drawLine(x, center, paddingLeft.toFloat(), center, connector)
                } else if ((value.guides and (1L shl i)) != 0L) {
                    canvas.drawLine(x, 0f, x, height.toFloat(), connector)
                }
            }
        }
    }

    private fun commit(book: LibraryBook, changed: ChatEntry? = null) {
        if (!editable || book == model.book) return
        moved = changed?.let { Position(it.id, book.folder(it), 0) }
        actions.organize(revision, book.json())
    }

    private fun unavailable() {
        (context as? MainActivity)?.message("Connect to a host with shared folders to organize sessions.")
    }

    fun edit(id: String) {
        if (!editable) return unavailable()
        val item = model.byId[id] ?: return
        val book = model.book
        val name = book.title(item)
        val folder = book.folder(item)
        ChatSheet(k, name).apply {
            if ((latest || search.text.isNotBlank()) && this@LibraryView.visibility == VISIBLE) {
                choice("Show in Folders") {
                    search.setText("")
                    switch(false, reveal = id)
                }
            }
            choice("Rename session") {
                prompt("Rename session", name, "Session name", "Save") { value ->
                    if (model.byId[id] != null) commit(model.book.label(item, value))
                    null
                }
            }
            if (item.key in book.titles) choice("Use original name") { commit(model.book.label(item, "")) }
            if (item.isLead) {
                choice(if (folder.equals("Archived", true)) "Restore to Default" else "Archive session") {
                    commit(model.toggleArchive(item), item)
                }
                choice("Move to folder") {
                    ChatSheet(k, "Move to folder").apply {
                        choice("＋  New folder") { folderPrompt(move = item) }
                        model.book.folders.forEach { dest ->
                            choice(folderLabel(dest), dest == folder) {
                                if (dest != folder) commit(model.move(item, dest), item)
                            }
                        }
                    }.show()
                }
                val leads = model.groups[folder].orEmpty()
                val position = leads.indexOf(item)
                if (!latest && search.text.isBlank()) {
                    if (position > 0) choice("Move up") { commit(model.move(item, folder, leads[position - 1]), item) }
                    if (position in 0 until leads.lastIndex) choice("Move down") {
                        commit(model.move(item, folder, leads[position + 1], after = true), item)
                    }
                }
            }
        }.show()
    }

    fun newFolder() {
        if (!editable) return unavailable()
        folderPrompt()
    }

    private fun folderMenu(folder: String) {
        if (folder.equals("Archived", true)) return
        if (!editable) return unavailable()
        val folders = model.book.folders
        val index = folders.indexOf(folder)
        ChatSheet(k, folderLabel(folder)).apply {
            choice("New session") { actions.create(folder) }
            if (folder.isNotEmpty()) choice("Rename folder") { folderPrompt(old = folder) }
            if (search.text.isBlank()) {
                if (index > 0) choice("Move up") { commit(model.book.moveFolder(folder, folders[index - 1], false)) }
                if (index in 0 until folders.lastIndex) choice("Move down") {
                    commit(model.book.moveFolder(folder, folders[index + 1], true))
                }
            }
            if (folder.isNotEmpty()) choice("Remove folder") {
                ChatSheet(k, "Remove $folder?").apply {
                    text("Sessions move to Default. Their names and history stay intact.")
                    choice("Remove folder") {
                        if (folder in model.book.folders) commit(model.book.withoutFolder(folder))
                    }
                }.show()
            }
        }.show()
    }

    private fun folderPrompt(old: String? = null, move: ChatEntry? = null) {
        prompt(if (old == null) "New folder" else "Rename folder", old.orEmpty(), "Folder name",
            if (move != null) "Create and move" else if (old == null) "Create folder" else "Save"
        ) { name ->
            val book = model.book
            val error = book.folderError(old, name)
            if (error != null) return@prompt error
            if (old != null && old !in book.folders) return@prompt "This folder has changed. Reopen its menu."
            val changed = book.withFolder(name, old)
            commit(if (move == null) changed else LibraryModel(changed, model.byId.values.toList()).move(move, name), move)
            null
        }
    }

    private fun prompt(
        title: String, initial: String, hint: String, submit: String, save: (String) -> String?,
    ) {
        val form = ChatSheet(k, title)
        val field = k.input(hint).apply {
            setSingleLine()
            minHeight = k.dp(48)
            imeOptions = EditorInfo.IME_ACTION_DONE
            setText(initial)
            selectAll()
        }
        fun done() {
            val value = field.text.toString().trim()
            val error = when {
                !editable -> "Reconnect to edit the library."
                value.isEmpty() -> "Enter a name."
                value.any { it.isISOControl() } -> "Use one line without control characters."
                else -> save(value)
            }
            if (error == null) form.dismiss() else field.error = error
        }
        field.setOnEditorActionListener { _, action, _ ->
            (action == EditorInfo.IME_ACTION_DONE).also { if (it) done() }
        }
        form.body.addView(field, MATCH_PARENT, WRAP_CONTENT)
        form.body.addView(k.button(submit) { done() }, LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply {
            topMargin = k.dp(10)
        })
        form.show()
        field.requestFocus()
        field.post { context.getSystemService(InputMethodManager::class.java)?.showSoftInput(field, 0) }
    }

    // Drag state is local to this drawer. No session ID, chat text or folder name enters ClipData.
    private class Drag(val source: LibraryRow, val rev: Long, val top: Int)
    private var drag: Drag? = null

    private fun startDrag(view: View, row: LibraryRow): Boolean {
        if (!editable) return false
        if (latest || search.text.isNotBlank() || row is LibraryRow.Chat && !row.entry.isLead) {
            when (row) {
                is LibraryRow.Chat -> edit(row.entry.id)
                is LibraryRow.Header -> folderMenu(row.folder)
            }
            return true
        }
        val state = Drag(row, revision, view.top)
        drag = state
        val started = view.startDragAndDrop(ClipData.newPlainText("", ""), DragShadowBuilder(view), state, 0)
        if (!started) {
            drag = null
            // A launcher or accessibility service may not permit drag and drop.
            if (row is LibraryRow.Chat) edit(row.entry.id) else folderMenu(row.folder)
        } else if (row is LibraryRow.Header) post {
            if (drag === state) restoreFolderPosition(state)
        }
        return true
    }

    private fun restoreFolderPosition(state: Drag) {
        refresh()
        val index = rows.indexOfFirst { it is LibraryRow.Header && it.folder == state.source.folder }
        if (index >= 0) list.setSelectionFromTop(index, state.top)
    }

    private fun dragFolderTarget(view: View, event: DragEvent): Boolean {
        val state = drag ?: return false
        val source = state.source as? LibraryRow.Chat ?: return false
        if (event.localState !== state || !editable || revision != state.rev) return false
        when (event.action) {
            DragEvent.ACTION_DRAG_ENTERED -> view.background = k.touch(k.alpha(k.accent, .2), 13)
            DragEvent.ACTION_DRAG_EXITED, DragEvent.ACTION_DRAG_ENDED -> view.background = k.touch(0, 13)
            DragEvent.ACTION_DROP -> folderPrompt(move = source.entry)
        }
        return true
    }

    private inner class TreeList : ListView(k.context) {
        private val ink = Paint().apply { color = k.accent; strokeWidth = k.dp(2).toFloat() }
        private var line = -1f
        private var pointerY = 0
        private var direction = 0
        // Drag events only fire when the pointer moves. Keep scrolling under a stationary finger.
        private val advance = object : Runnable {
            override fun run() {
                if (direction == 0 || drag?.rev != revision || !editable || !isShown) {
                    direction = 0
                    return
                }
                if (!canScrollList(direction)) {
                    direction = 0
                    return
                }
                scrollListBy(direction * k.dp(7))
                highlight()
                postOnAnimation(this)
            }
        }
        init {
            divider = null
            selector = ColorDrawable(Color.TRANSPARENT)
            isVerticalScrollBarEnabled = false
            itemsCanFocus = true
        }

        override fun onDragEvent(event: DragEvent): Boolean {
            val state = drag ?: return false
            if (event.localState !== state && event.action != DragEvent.ACTION_DRAG_ENDED) return false
            when (event.action) {
                DragEvent.ACTION_DRAG_ENDED, DragEvent.ACTION_DRAG_EXITED -> {
                    stopScrolling()
                    if (event.action == DragEvent.ACTION_DRAG_ENDED) {
                        drag = null
                        addFolder.background = k.touch(0, 13)
                        if (state.source is LibraryRow.Header) restoreFolderPosition(state)
                    }
                    line = -1f
                    invalidate()
                    return true
                }
                DragEvent.ACTION_DRAG_LOCATION, DragEvent.ACTION_DROP -> {
                    if (state.rev != revision || !editable || latest || search.text.isNotBlank()) {
                        stopScrolling()
                        return false
                    }
                    pointerY = event.y.toInt()
                    if (event.action == DragEvent.ACTION_DRAG_LOCATION) {
                        val next = when {
                            pointerY < k.dp(36) -> -1
                            pointerY > height - k.dp(36) -> 1
                            else -> 0
                        }
                        if (next != direction) {
                            stopScrolling()
                            direction = next
                            if (next != 0) postOnAnimation(advance)
                        }
                        highlight()
                    } else {
                        stopScrolling()
                        val target = highlight() ?: return false
                        val book = model.drop(state.source, target, after)
                        commit(book, (state.source as? LibraryRow.Chat)?.entry)
                    }
                }
            }
            return true
        }

        private var after = false
        private fun highlight(): LibraryRow? {
            if (childCount == 0) return null
            // A long list compressed to its headers leaves empty space below the last folder.
            val index = if (pointerY >= getChildAt(childCount - 1).bottom) lastVisiblePosition
                else pointToPosition(width / 2, pointerY)
            val target = rows.getOrNull(index) ?: return null
            val view = getChildAt(index - firstVisiblePosition) ?: return null
            after = pointerY > (view.top + view.bottom) / 2
            val intoFolder = drag?.source is LibraryRow.Chat && target is LibraryRow.Header
            val child = target is LibraryRow.Chat && !target.entry.isLead
            // Never draw an insertion line between a lead and its children.
            var end = index
            if (target is LibraryRow.Chat && (child || after)) {
                while (end < lastVisiblePosition) {
                    val next = rows.getOrNull(end + 1) as? LibraryRow.Chat ?: break
                    if (next.depth == 0) break
                    end++
                }
            }
            val edge = if (intoFolder || child || after) getChildAt(end - firstVisiblePosition).bottom else view.top
            val nextLine = edge.coerceIn(0, height).toFloat()
            if (line != nextLine) {
                line = nextLine
                postInvalidateOnAnimation()
            }
            return target
        }

        private fun stopScrolling() {
            removeCallbacks(advance)
            direction = 0
        }

        override fun onDetachedFromWindow() {
            stopScrolling()
            drag = null
            line = -1f
            super.onDetachedFromWindow()
        }

        override fun dispatchDraw(canvas: Canvas) {
            super.dispatchDraw(canvas)
            if (line >= 0) canvas.drawLine(k.dp(8).toFloat(), line, width - k.dp(8).toFloat(), line, ink)
        }
    }
}
