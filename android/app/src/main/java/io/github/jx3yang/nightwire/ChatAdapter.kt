package io.github.jx3yang.nightwire

import android.content.ClipData
import android.content.ClipboardManager
import android.graphics.Typeface
import android.os.Build
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.BaseAdapter
import android.widget.LinearLayout
import android.widget.Toast
import org.json.JSONObject

/** Only visible rows allocate Android views. A long run of tools is one collapsed line. */
internal class ChatAdapter(private val chat: ChatView) : BaseAdapter() {
    private val k = chat.k
    private val rich = RichText(chat)
    private val history = ChatHistory()
    private val expanded = mutableSetOf<String>()
    private val rows = ArrayList<Row>()
    private var readOnly = false
    private var selected = ""
    private var matches = emptyList<Int>()
    private var source = false

    private sealed class Row(val key: String) {
        data object Earlier : Row("pager:")
        data class Bubble(val message: ChatMessage) : Row(message.key)
        data class Tools(val tools: List<ChatMessage>, val open: Boolean) : Row("tools:" + tools.first().key)
    }

    private data class Binding(val row: Row, val raw: Boolean, val selected: Boolean,
                               val locked: Boolean, val replies: Map<Int, String>?)

    fun resend() {
        val item = history.messages.lastOrNull {
            it.role.lowercase() in setOf("codex", "claude", "claude code", "koji", "assistant") &&
                it.kind != "tool" && it.text.isNotBlank()
        }
        if (item == null) {
            android.widget.Toast.makeText(k.context, "No agent reply loaded yet.", android.widget.Toast.LENGTH_SHORT).show()
            return
        }
        val body = k.column().apply { setPadding(k.dp(18), k.dp(12), k.dp(18), k.dp(16)); setBackgroundColor(k.bg) }
        rich.append(body, item.text)
        chat.present(android.app.AlertDialog.Builder(k.context).setTitle("Latest reply · " + item.role)
            .setView(android.widget.ScrollView(k.context).apply { addView(body) })
            .setPositiveButton("Close", null).create())
    }

    val messageCount get() = history.messages.size
    val hasEarlier get() = history.earlier

    fun update(page: JSONObject, id: String, agent: String, readOnly: Boolean, outgoing: MutableList<Outgoing>?): Boolean {
        if (!history.update(page, id, k.agentName(agent), outgoing) && readOnly == this.readOnly) return false
        this.readOnly = readOnly
        rebuild()
        return true
    }

    fun reset() {
        expanded.clear()
        rows.clear()
        matches = emptyList()
        selected = ""
        history.reset()
        notifyDataSetChanged()
    }

    private fun rebuild() {
        val messages = history.messages
        rows.clear()
        if (hasEarlier) rows += Row.Earlier
        var i = 0
        while (i < messages.size) {
            val message = messages[i]
            if (message.kind == "tool" && !source) {
                val start = i
                do i++ while (i < messages.size && messages[i].kind == "tool")
                val tools = messages.subList(start, i)
                val open = tools.any { it.key in expanded }
                rows += Row.Tools(tools, open)
                if (open) tools.forEach { rows += Row.Bubble(it) }
            } else {
                rows += Row.Bubble(message)
                i++
            }
        }
        notifyDataSetChanged()
    }

    fun anchor(position: Int): String? = rows.getOrNull(position)?.key
    fun position(key: String?): Int {
        if (key == null) return -1
        val position = rows.indexOfFirst { it.key == key }
        if (position >= 0) return position
        val message = key.removePrefix("tools:")
        return rows.indexOfFirst { row ->
            row.key == message || row is Row.Tools && row.tools.any { it.key == message }
        }
    }

    fun raw(enabled: Boolean) {
        source = enabled
        rebuild()
    }

    fun find(term: String): Int {
        var changed = false
        if (!source) {
            for (row in rows.filterIsInstance<Row.Tools>()) {
                if (!row.open && row.tools.any { it.text.contains(term, ignoreCase = true) }) {
                    expanded.add(row.tools.first().key)
                    changed = true
                }
            }
        }
        if (changed) rebuild()
        matches = rows.mapIndexedNotNull { index, row ->
            if (row is Row.Bubble && row.message.text.contains(term, ignoreCase = true)) index else null
        }
        return matches.size
    }

    fun matchPosition(index: Int) = matches[index]

    fun highlight(position: Int) {
        val next = anchor(position).orEmpty()
        if (next != selected) {
            selected = next
            notifyDataSetChanged()
        }
    }

    override fun getCount() = rows.size
    override fun getItem(position: Int): Any = rows[position]
    override fun getItemId(position: Int) = position.toLong()

    override fun getView(position: Int, convertView: View?, parent: ViewGroup): View {
        val row = rows[position]
        val root = convertView as? LinearLayout ?: k.column()
        val bind = Binding(row, source, row.key == selected, readOnly, chat.choicesFor(row.key))
        if (bind == root.tag) return root
        root.tag = bind
        root.removeAllViews()
        root.setPadding(0, k.dp(4), 0, k.dp(4))
        root.gravity = Gravity.START
        when (row) {
            Row.Earlier -> root.addView(k.button("Load earlier messages") { chat.older() },
                MATCH_PARENT, WRAP_CONTENT)
            is Row.Tools -> tools(root, row)
            is Row.Bubble -> when (row.message.kind) {
                "compaction" -> marker(root, "Older context summarized", row.message)
                "clear" -> marker(root, "Context cleared", row.message)
                "tool" -> tool(root, row.message)
                else -> bubble(root, row.message)
            }
        }
        return root
    }

    private fun marker(root: LinearLayout, text: String, entry: ChatMessage) {
        val line = k.row()
        line.setPadding(k.dp(4), k.dp(6), k.dp(4), k.dp(6))
        line.addView(k.divider(), LinearLayout.LayoutParams(0, 1, 1f))
        line.addView(k.text(text, 12, if (selected == entry.key) k.text else k.muted).apply {
            setPadding(k.dp(12), 0, k.dp(12), 0)
            tooltipText = entry.stamp()
        })
        line.addView(k.divider(), LinearLayout.LayoutParams(0, 1, 1f))
        root.addView(line, MATCH_PARENT, WRAP_CONTENT)
    }

    private fun tools(root: LinearLayout, bundle: Row.Tools) {
        val tools = bundle.tools
        val first = tools.first()
        val failed = tools.count { it.status == "failed" }
        val active = tools.any { it.status == "running" }
        val shell = tools.all { it.shell }
        val status = when {
            failed > 0 -> "$failed failed"
            active -> "Running"
            else -> ""
        }
        val color = if (failed > 0) k.danger else if (active) k.live else k.muted
        val label = when {
            tools.size == 1 -> first.text.lineSequence().firstOrNull()?.take(160).orEmpty()
                .ifBlank { if (shell) "Command" else "Tool call" }
            shell -> "${tools.size} commands"
            else -> "${tools.size} tool calls"
        }
        val line = k.row().apply {
            minimumHeight = k.dp(44)
            setPadding(k.dp(12), 0, k.dp(9), 0)
            background = k.touch(k.alpha(k.panel, .68), 13)
            addView(k.icon(if (shell) "terminal" else "code", k.accent), k.dp(18), k.dp(18))
            addView(k.text(label, 13, k.accent).apply {
                setPadding(k.dp(9), 0, k.dp(6), 0)
                setSingleLine()
                ellipsize = TextUtils.TruncateAt.END
            }, chatWeight())
            if (status.isNotEmpty()) addView(k.text(status, 12, color).apply {
                setPadding(0, 0, k.dp(8), 0)
            })
            addView(k.icon(if (bundle.open) "up" else "down", color), k.dp(18), k.dp(18))
            contentDescription = label + if (bundle.open) " · Collapse" else " · Expand"
            setOnClickListener {
                if (bundle.open) tools.forEach { expanded.remove(it.key) }
                else expanded.add(first.key)
                rebuild()
            }
        }
        root.addView(line, MATCH_PARENT, WRAP_CONTENT)
    }

    private fun tool(root: LinearLayout, entry: ChatMessage) {
        val box = k.column().apply {
            setPadding(k.dp(11), 0, k.dp(9), k.dp(11))
            background = k.round(k.mix(k.bg, k.panel, .6), 12).apply {
                setStroke(k.dp(1), k.alpha(k.live, if (entry.key == selected) .95 else .18))
            }
        }
        val label = listOf(if (entry.shell) "Command" else "Tool", entry.result())
            .filter { it.isNotBlank() }.joinToString(" · ")
        box.addView(k.row().apply {
            addView(k.text(label, 12, if (entry.status == "failed") k.danger else k.muted), chatWeight())
            addView(copyButton(entry.text), k.dp(36), k.dp(36))
        }, MATCH_PARENT, WRAP_CONTENT)
        rich.append(box, entry.text, raw = true)
        root.addView(box, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply {
            marginStart = k.dp(14)
        })
    }

    private fun bubble(root: LinearLayout, entry: ChatMessage) {
        val user = entry.role == "You"
        val color = if (user) k.accent else k.agentColor(entry.role)
        val fill = if (user) k.mix(k.panel, k.secondary, .48) else k.mix(k.bg, k.panel, .76)
        val bubble = k.column().apply {
            val rim = when {
                selected == entry.key -> k.live
                user -> k.alpha(color, .28)
                else -> k.alpha(color, .14)
            }
            background = k.round(fill, 17).apply { setStroke(maxOf(1, k.dp(.8)), rim) }
            setPadding(k.dp(13), k.dp(2), k.dp(10), k.dp(12))
        }
        val header = k.row()
        val stamp = entry.stamp()
        header.minimumHeight = k.dp(38)
        if (entry.role.lowercase() in listOf("codex", "claude", "claude code", "koji")) {
            header.addView(k.agent(entry.role), LinearLayout.LayoutParams(k.dp(19), k.dp(19))
                .apply { marginEnd = k.dp(6) })
        }
        header.addView(k.text(entry.role, 13, color).apply {
            typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
            setSingleLine()
            ellipsize = TextUtils.TruncateAt.END
            maxWidth = (root.resources.displayMetrics.widthPixels * .38f).toInt()
        })
        val failed = entry.delivery == "Not delivered"
        if (entry.delivery == "Sending…") {
            header.addView(android.widget.ProgressBar(chat.context, null, android.R.attr.progressBarStyleSmall).apply {
                indeterminateTintList = android.content.res.ColorStateList.valueOf(color)
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, LinearLayout.LayoutParams(k.dp(15), k.dp(15)).apply { marginStart = k.dp(7) })
        }
        header.addView(k.text(stamp, 11, if (failed) k.danger else k.muted).apply {
            setPadding(k.dp(7), 0, 0, 0)
            setSingleLine()
            ellipsize = TextUtils.TruncateAt.END
            tooltipText = stamp
        }, chatWeight())
        if (entry.text.isNotEmpty()) {
            if (!readOnly) header.addView(k.action("reply", "Quote message") {
                chat.quote(entry.text)
            }.apply { setColorFilter(k.muted) }, k.dp(35), k.dp(38))
            header.addView(copyButton(entry.text), k.dp(35), k.dp(38))
        }
        bubble.addView(header, MATCH_PARENT, WRAP_CONTENT)
        if (entry.previews.isNotEmpty()) {
            val strip = k.row()
            entry.previews.take(3).forEach { strip.addView(ChatPictures.draft(chat, it), k.dp(66), k.dp(66)) }
            bubble.addView(strip)
            if (entry.previews.size > 3) bubble.addView(k.text("${entry.previews.size} photos", 12, k.muted))
        }
        if (!source && !readOnly && entry.questions.isNotEmpty()) questions(bubble, entry)
        else if (entry.text.isNotBlank())
            rich.append(bubble, entry.text, raw = source, plain = user || entry.role == "Lead")
        if (entry.images.isNotEmpty()) {
            bubble.addView(ChatPictures.gallery(chat, entry.images), MATCH_PARENT, WRAP_CONTENT)
        }
        root.addView(bubble, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply {
            if (user) marginStart = k.dp(30) else marginEnd = k.dp(10)
        })
    }

    private fun questions(parent: LinearLayout, entry: ChatMessage) {
        val multiple = entry.questions.size > 1
        val chosen = chat.choicesFor(entry.key)
        var remaining = entry.text.replace("\r\n", "\n").trim()
        for ((index, question) in entry.questions.withIndex()) {
            // Only substitute the generated block, never matching bullets elsewhere in the answer.
            val list = question.options.joinToString("\n") { "- $it" }
            val block = "${question.title}\n$list"
            val start = remaining.indexOf(block)
            val before = if (start >= 0) remaining.substring(0, start).trim()
                else if (!multiple) remaining.removeSuffix("\n$list") else ""
            if (before.isNotBlank()) rich.append(parent, before)
            remaining = if (start >= 0) remaining.substring(start + block.length).trim()
                else if (!multiple) "" else remaining
            if (multiple) parent.addView(k.text("Question ${index + 1}", 12, k.muted).apply {
                setPadding(0, k.dp(9), 0, k.dp(3))
            })
            if (question.title.isNotBlank() && (start >= 0 || !before.contains(question.title)))
                rich.append(parent, question.title)
            for (answer in question.options) {
                val value = when {
                    multiple -> "${index + 1}. $answer"
                    answer.trim() == "/clear" -> "My reply is $answer"
                    else -> answer
                }
                val option = k.button(answer) { chat.suggest(entry.key, index, entry.questions.size, value) }.apply {
                    setSingleLine(false)
                    ellipsize = null
                    gravity = Gravity.START or Gravity.CENTER_VERTICAL
                    contentDescription = if (multiple) "Choose · $answer" else "Send reply · $answer"
                    isSelected = chosen?.get(index) == value
                    if (isSelected) {
                        background = k.touch(k.alpha(k.live, .24), 13)
                        setCompoundDrawablesWithIntrinsicBounds(null, null, Glyph("check", k.live, k.dp(18)), null)
                        compoundDrawablePadding = k.dp(6)
                    }
                }
                parent.addView(option, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT)
                    .apply { topMargin = k.dp(5) })
            }
        }
        if (remaining.isNotBlank()) rich.append(parent, remaining)
        val hint = if (multiple) "Select one per question. The last choice sends all answers." else "Tap an option to send it."
        parent.addView(k.text(hint, 12, k.muted).apply {
            setPadding(0, k.dp(7), 0, 0)
        })
    }

    private fun copyButton(text: String) = k.action("copy", "Copy message") {
        copyChatText(k, text)
    }.apply { setColorFilter(k.muted) }
}

internal fun copyChatText(k: Kit, text: String) {
    try {
        val clipboard = requireNotNull(k.context.getSystemService(ClipboardManager::class.java))
        clipboard.setPrimaryClip(ClipData.newPlainText("Nightwire", text))
        if (Build.VERSION.SDK_INT < 33) Toast.makeText(k.context, "Copied", Toast.LENGTH_SHORT).show()
    } catch (_: RuntimeException) {
        // The clipboard service can reject an oversized tool result or restricted profile.
        Toast.makeText(k.context, "Copy failed. Try selecting a shorter section.", Toast.LENGTH_SHORT).show()
    }
}
