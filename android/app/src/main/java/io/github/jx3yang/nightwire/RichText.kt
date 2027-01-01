package io.github.jx3yang.nightwire

import android.graphics.Typeface
import android.text.Layout
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.TextPaint
import android.text.method.LinkMovementMethod
import android.text.style.BackgroundColorSpan
import android.text.style.ClickableSpan
import android.text.style.ForegroundColorSpan
import android.text.style.QuoteSpan
import android.text.style.RelativeSizeSpan
import android.text.style.StrikethroughSpan
import android.text.style.StyleSpan
import android.text.style.TypefaceSpan
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TableLayout
import android.widget.TableRow
import android.widget.TextView

/** Native spans for prose, with independent horizontal scrolling for code, tables and display math. */
internal class RichText(private val chat: ChatView) {
    private val k = chat.k
    private val links = ChatInline(k, chat.actions::openLink)

    private fun prose(value: CharSequence, color: Int = k.text) = k.text(value, 15.5, color).apply {
        setLineSpacing(k.dp(2).toFloat(), 1f)
        breakStrategy = Layout.BREAK_STRATEGY_SIMPLE
        setTextIsSelectable(true)
        highlightColor = k.alpha(k.live, .36)
        setLinkTextColor(k.live)
        if (value is Spanned && value.getSpans(0, value.length, ClickableSpan::class.java).isNotEmpty())
            movementMethod = LinkMovementMethod.getInstance()
    }

    fun append(parent: LinearLayout, value: String, raw: Boolean = false, plain: Boolean = false) {
        if (value.isEmpty()) return
        if (raw || plain) {
            parent.addView(prose(value).apply {
                if (raw) {
                    typeface = Typeface.MONOSPACE
                    textSize = 13.5f
                }
            }, MATCH_PARENT, WRAP_CONTENT)
            return
        }
        // Do not create thousands of child views for a large pasted build log.
        if (value.length > 96_000 || value.count { it == '\n' } > 1800) {
            append(parent, value, raw = true)
            return
        }
        val lines = value.replace("\r\n", "\n").split('\n')
        val text = SpannableStringBuilder()
        fun flush() {
            while (text.isNotEmpty() && text.last() == '\n') text.delete(text.length - 1, text.length)
            if (text.isNotBlank()) parent.addView(prose(text), MATCH_PARENT, WRAP_CONTENT)
            text.clear()
            text.clearSpans()
        }
        var i = 0
        var blocks = 0
        while (i < lines.size) {
            val original = lines[i]
            val line = original.trim()
            if (blocks >= 64) {
                flush()
                append(parent, lines.subList(i, lines.size).joinToString("\n"), raw = true)
                return
            }
            if (line.startsWith("```") || line.startsWith("~~~")) {
                flush()
                val start = ++i
                val fence = line.take(3)
                while (i < lines.size && !lines[i].trimStart().startsWith(fence)) i++
                val body = lines.subList(start, i).joinToString("\n")
                val language = line.drop(3).trim().substringBefore(' ').take(30)
                code(parent, language, body)
                i++
                blocks++
                continue
            }
            val delimiter = when {
                line.startsWith("$$") -> "$$"
                line.startsWith("\\[") -> "\\]"
                else -> null
            }
            if (delimiter != null) {
                var end = i
                while (end < lines.size && (end == i && line.length <= 2 ||
                    !lines[end].trimEnd().endsWith(delimiter))) end++
                if (end < lines.size) {
                    flush()
                    val formula = lines.subList(i, end + 1).joinToString(" ").trim().drop(2).dropLast(2).trim()
                    val math = SpannableStringBuilder()
                    math.formula(formula)
                    scroll(parent, prose(math).apply {
                        textSize = 17f
                        gravity = Gravity.CENTER
                        setPadding(k.dp(6), k.dp(8), k.dp(6), k.dp(8))
                    })
                    i = end + 1
                    blocks++
                    continue
                }
            }
            if (i + 1 < lines.size && line.contains('|') && lines[i + 1].contains('|') &&
                divider(lines[i + 1])) {
                flush()
                val start = i
                i += 2
                while (i < lines.size && '|' in lines[i]) i++
                val table = lines.subList(start, i)
                val cells = table.sumOf { row -> row.count { it == '|' } + 1 }
                if (cells > 190) code(parent, "Table", table.joinToString("\n"))
                else table(parent, table)
                blocks++
                continue
            }
            if (text.isNotEmpty()) text.append('\n')
            val start = text.length
            val level = line.indexOf(' ')
            when {
                level in 1..6 && line.take(level).all { it == '#' } -> {
                    links.append(text, line.drop(level + 1))
                    text.mark(start, StyleSpan(Typeface.BOLD))
                    text.mark(start, RelativeSizeSpan(when (level) { 1 -> 1.27f; 2 -> 1.17f; else -> 1.08f }))
                }
                line == "---" || line == "***" -> {
                    text.append("━━━━━━━━━━━━")
                    text.mark(start, ForegroundColorSpan(k.alpha(k.muted, .42)))
                }
                line.startsWith("> ") -> {
                    links.append(text, line.drop(2))
                    text.mark(start, ForegroundColorSpan(k.muted))
                    text.mark(start, QuoteSpan(k.live, k.dp(3), k.dp(9)))
                }
                line.startsWith("- ") || line.startsWith("* ") || line.startsWith("+ ") -> {
                    text.append(" ".repeat(original.indexOfFirst { !it.isWhitespace() }.coerceIn(0, 12)))
                    val prefix = when (line.take(6).lowercase()) {
                        "- [x] " -> "☑  "
                        "- [ ] " -> "☐  "
                        else -> "•  "
                    }
                    text.append(prefix)
                    text.mark(start, ForegroundColorSpan(k.accent))
                    links.append(text, line.drop(if (prefix.startsWith("•")) 2 else 6))
                }
                else -> links.append(text, original)
            }
            i++
        }
        flush()
    }

    private fun cells(line: String): List<String> =
        line.trim().removePrefix("|").removeSuffix("|").split('|').map { it.trim() }

    private fun divider(line: String) = cells(line).all {
        val value = it.removePrefix(":").removeSuffix(":")
        value.isNotEmpty() && value.all { mark -> mark == '-' }
    }

    private fun table(parent: LinearLayout, rows: List<String>) {
        val grid = TableLayout(k.context)
        grid.isStretchAllColumns = true
        grid.clipToOutline = true
        val rules = cells(rows[1])
        grid.background = k.round(k.alpha(k.bg, .72), 10)
        rows.forEachIndexed { index, line ->
            if (index == 1) return@forEachIndexed
            val row = TableRow(k.context)
            if (index == 0 || index % 2 == 0)
                row.setBackgroundColor(k.alpha(k.live, if (index == 0) .15 else .043))
            for ((column, value) in cells(line).withIndex()) {
                val part = SpannableStringBuilder()
                links.append(part, value)
                row.addView(prose(part).apply {
                    textSize = 13.5f
                    maxWidth = k.dp(238)
                    setPadding(k.dp(10), k.dp(8), k.dp(10), k.dp(8))
                    if (index == 0) typeface = Typeface.DEFAULT_BOLD
                    val rule = rules.getOrNull(column).orEmpty()
                    gravity = when {
                        rule.startsWith(':') && rule.endsWith(':') -> Gravity.CENTER
                        rule.endsWith(':') -> Gravity.END
                        else -> Gravity.START
                    }
                })
            }
            grid.addView(row)
        }
        scroll(parent, grid, padded = true)
    }

    private fun code(parent: LinearLayout, language: String, body: String) {
        val wrap = k.column().apply {
            background = k.round(k.mix(k.bg, k.panel, .2), 11)
            setPadding(k.dp(9), 0, k.dp(4), k.dp(9))
        }
        val heading = k.row()
        heading.addView(k.text(language.ifEmpty { "Code" }, 12, k.muted), chatWeight())
        heading.addView(k.action("copy", "Copy code") { copyChatText(k, body) }
            .apply { setColorFilter(k.muted) }, k.dp(36), k.dp(36))
        wrap.addView(heading, MATCH_PARENT, WRAP_CONTENT)
        val content: CharSequence = if (language.equals("diff", true)) {
            val result = SpannableStringBuilder()
            for (line in body.lineSequence()) {
                if (result.isNotEmpty()) result.append('\n')
                val start = result.length
                result.append(line)
                val color = when (line.firstOrNull()) {
                    '+' -> 0xff94d4af.toInt()
                    '-' -> k.danger
                    '@' -> k.live
                    else -> continue
                }
                result.mark(start, ForegroundColorSpan(color))
            }
            result
        } else codeTokens(body)
        val code = prose(content).apply {
            typeface = Typeface.MONOSPACE
            textSize = 13.5f
            maxWidth = k.dp(3400)
            setPadding(k.dp(3), 0, k.dp(8), 0)
        }
        val source = body.trim()
        val diagram = language.equals("mermaid", true) ||
            (language.lowercase() in listOf("", "text", "plaintext") &&
                listOf("graph ", "flowchart ", "sequenceDiagram").any { source.startsWith(it) })
        if (diagram && source.isNotEmpty() && source.toByteArray().size <= 16384 && source.lines().size <= 256) {
            val key = operation("picture", chat.sessionId).put("mermaid", source).toString()
            wrap.addView(ChatPictures.gallery(chat, listOf(key)), MATCH_PARENT, WRAP_CONTENT)
            val toggle = k.text("Show diagram source", 13, k.accent)
            toggle.gravity = Gravity.CENTER
            wrap.addView(toggle, MATCH_PARENT, k.dp(44))
            scroll(wrap, code)
            val panel = code.parent as View
            panel.visibility = View.GONE
            toggle.setOnClickListener {
                val show = panel.visibility == View.GONE
                panel.visibility = if (show) View.VISIBLE else View.GONE
                toggle.text = if (show) "Hide diagram source" else "Show diagram source"
            }
        } else scroll(wrap, code)
        parent.addView(wrap, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT)
            .apply { topMargin = k.dp(5); bottomMargin = k.dp(6) })
    }

    // Color only text that can be identified without a full language grammar.
    // The raw source stays selectable and the copy button always uses the original.
    private fun codeTokens(body: String): CharSequence {
        if (body.length > 28_000) return body
        val text = SpannableStringBuilder(body)
        var i = 0
        var spans = 0
        while (i < body.length && spans < 800) {
            val start = i
            val first = body[i++]
            val color = when {
                first == '#' || first == '/' && body.getOrNull(i) == '/' -> {
                    while (i < body.length && body[i] != '\n') i++
                    k.muted
                }
                first == '"' || first == '\'' -> {
                    while (i < body.length && body[i] != '\n') {
                        val c = body[i++]
                        if (c == first) break
                        if (c == '\\' && i < body.length) i++
                    }
                    0xff94d4af.toInt()
                }
                first.isLetterOrDigit() || first == '_' -> {
                    while (i < body.length && (body[i].isLetterOrDigit() || body[i] == '_')) i++
                    when {
                        first.isDigit() -> k.claude
                        body.substring(start, i) in keywords -> k.koji
                        body.getOrNull(i) == '(' -> k.live
                        else -> continue
                    }
                }
                else -> continue
            }
            text.setSpan(ForegroundColorSpan(color), start, i, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            spans++
        }
        return text
    }

    private companion object {
        val keywords = setOf("if", "else", "return", "true", "false", "null", "let", "match",
            "const", "for", "in", "while", "from", "use", "fun", "fn", "val", "var", "def",
            "import", "export", "class", "struct", "function", "try", "catch", "async", "await",
            "public", "private", "internal", "pub", "static", "final", "new", "void", "mut")
    }

    private fun scroll(parent: LinearLayout, child: View, padded: Boolean = false) {
        parent.addView(HorizontalScrollView(k.context).apply {
            isFillViewport = true
            isHorizontalScrollBarEnabled = true
            scrollBarStyle = View.SCROLLBARS_INSIDE_OVERLAY
            addView(child, WRAP_CONTENT, WRAP_CONTENT)
        }, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply {
            if (padded) { topMargin = k.dp(8); bottomMargin = k.dp(9) }
        })
    }
}

private fun SpannableStringBuilder.mark(start: Int, span: Any) {
    if (length > start) setSpan(span, start, length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
}

private fun SpannableStringBuilder.formula(value: String) {
    val start = length
    append(value)
    MathSpan.parse(value)?.let { mark(start, it) }
}

/** Bounded, line-local markup scanner. Never interprets HTML or executes Markdown images. */
internal class ChatInline(private val k: Kit, private val open: (String) -> Unit) {
    private val schemes = Regex("^[A-Za-z][A-Za-z0-9+.-]*:")
    private val drive = Regex("^[A-Za-z]:[/\\\\]")
    private val styles = listOf("**", "__", "~~", "*", "_")

    fun append(result: SpannableStringBuilder, line: String, depth: Int = 0) {
        if (depth >= 5 || line.length > 12_000) {
            result.append(line)
            return
        }
        var i = 0
        var count = 0
        while (i < line.length) {
            if (count > 260) {
                result.append(line, i, line.length)
                break
            }
            val start = result.length
            val ch = line[i]
            if (ch == ':' && line.startsWith(":codex-file-citation{", i)) {
                val end = line.indexOf('}', i)
                if (end > i) {
                    val path = line.substring(i, end).substringAfter("path=\"", "").substringBefore('"')
                        .replace("\\\\", "\\")
                    if (path.isNotBlank() && permitted(path)) {
                        result.append(path.substringAfterLast('/').substringAfterLast('\\').ifEmpty { path })
                        link(result, start, path)
                        i = end + 1
                        count++
                        continue
                    }
                }
            }
            if (ch == '`') {
                val stop = line.indexOf('`', i + 1)
                if (stop > i + 1) {
                    val token = line.substring(i + 1, stop)
                    result.append(token)
                    result.mark(start, TypefaceSpan("monospace"))
                    result.mark(start, RelativeSizeSpan(.91f))
                    result.mark(start, BackgroundColorSpan(k.alpha(k.accent, .11)))
                    if (drive.containsMatchIn(token) || token.startsWith("file:///"))
                        link(result, start, token)
                    i = stop + 1
                    count++
                    continue
                }
            }
            if (ch == '[' || ch == '!' && line.getOrNull(i + 1) == '[') {
                val index = if (ch == '!') i + 1 else i
                val labelEnd = labelEnd(line, index)
                if (labelEnd > index) {
                    var level = 1
                    var end = labelEnd + 2
                    while (end < line.length && level > 0) {
                        if (line[end] == '(') level++
                        if (line[end] == ')') level--
                        end++
                    }
                    if (level == 0) {
                        val path = line.substring(labelEnd + 2, end - 1).trim().removeSurrounding("<", ">")
                        if (permitted(path)) {
                            val label = line.substring(index + 1, labelEnd).trim()
                            result.append(label.removeSurrounding("**").ifEmpty { path.substringAfterLast('/') })
                            link(result, start, path)
                            i = end
                            count++
                            continue
                        }
                    }
                }
            }
            if ((ch == 'h' || ch == 'H') &&
                (line.startsWith("https://", i, true) || line.startsWith("http://", i, true))) {
                var end = i
                var parentheses = 0
                var brackets = 0
                while (end < line.length && !line[end].isWhitespace() && line[end] !in "<>\"`") {
                    when (line[end]) {
                        '(' -> parentheses++
                        '[' -> brackets++
                        ')' -> if (parentheses-- == 0) break
                        ']' -> if (brackets-- == 0) break
                    }
                    end++
                }
                val raw = line.substring(i, end).trimEnd('.', ',', '!', '?', '*')
                result.append(raw)
                link(result, start, raw)
                i += raw.length
                count++
                continue
            }
            if (ch == '$' || ch == '\\') {
                val opener = when {
                    line.startsWith("\\(", i) -> "\\("
                    line.startsWith("\\[", i) -> "\\["
                    line.startsWith("$$", i) -> "$$"
                    ch == '$' -> "$"
                    else -> ""
                }
                val closer = when (opener) {
                    "\\(" -> "\\)"
                    "\\[" -> "\\]"
                    else -> opener
                }
                val begin = i + opener.length
                val end = if (opener.isEmpty()) -1 else line.indexOf(closer, begin)
                if (end > begin && end - begin <= 1200 &&
                    (opener != "$" || !line[begin].isWhitespace() && !line[end - 1].isWhitespace())) {
                    result.formula(line.substring(begin, end))
                    i = end + closer.length
                    count++
                    continue
                }
                if (ch == '\\' && i + 1 < line.length && line[i + 1] in "*_$`[]") {
                    result.append(line[i + 1])
                    i += 2
                    continue
                }
            }
            if (ch == '*' || ch == '~' || ch == '_' && line.getOrNull(i - 1)?.isLetterOrDigit() != true) {
                val marker = styles.firstOrNull { line.startsWith(it, i) }
                if (marker != null) {
                    val begin = i + marker.length
                    val end = line.indexOf(marker, begin)
                    if (end > begin && !line[begin].isWhitespace() && !line[end - 1].isWhitespace()) {
                        append(result, line.substring(begin, end), depth + 1)
                        result.mark(start, when (marker) {
                            "~~" -> StrikethroughSpan()
                            "**", "__" -> StyleSpan(Typeface.BOLD)
                            else -> StyleSpan(Typeface.ITALIC)
                        })
                        i = end + marker.length
                        count++
                        continue
                    }
                }
            }
            result.append(ch)
            i++
        }
    }

    // A checkbox or bracketed note before the link must not become part of its hit target.
    private fun labelEnd(line: String, start: Int): Int {
        var level = 1
        var index = start + 1
        val stop = minOf(start + 1000, line.length)
        while (index < stop) {
            when (line[index]) {
                '\\' -> index++
                '[' -> level++
                ']' -> if (--level == 0) return if (line.getOrNull(index + 1) == '(') index else -1
            }
            index++
        }
        return -1
    }

    private fun permitted(path: String): Boolean {
        if (path.isBlank() || path.any { it.code < 32 }) return false
        return !schemes.containsMatchIn(path) || drive.containsMatchIn(path) ||
            path.startsWith("file:///", true) || path.startsWith("http://", true) ||
            path.startsWith("https://", true) || path.startsWith("mailto:", true)
    }

    private fun link(result: SpannableStringBuilder, start: Int, path: String) {
        result.mark(start, object : ClickableSpan() {
            override fun onClick(widget: View) { open(path) }
            override fun updateDrawState(paint: TextPaint) {
                paint.color = k.live
                paint.isUnderlineText = true
            }
        })
    }
}
