package io.github.jx3yang.nightwire

import android.graphics.Canvas
import android.graphics.Paint
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.LinearLayout
import org.json.JSONArray
import org.json.JSONObject
import java.text.NumberFormat
import java.util.Locale

/** Receiving an active question never replaces the ordinary draft. */
internal class ChatDetails(private val chat: ChatView) : LinearLayout(chat.context) {
    private val k = chat.k
    private val status = k.row()
    private val summary = k.text("", 12.5, k.muted)
    private val percent = k.text("", 12, k.accent)
    private val meter = Meter(k)
    private val question = k.button("") { answer() }
    private val receipt = k.text("", 12, k.muted)
    private var usage = JSONObject()
    private var questionData: JSONObject? = null
    private var token = ""
    private var replyText = ""
    private var canClear = false
    private var sending = false
    private var dialog: ChatSheet? = null
    private var compact = false

    init {
        orientation = VERTICAL
        visibility = GONE
        status.minimumHeight = k.dp(36)
        status.setPadding(k.dp(15), 0, k.dp(12), 0)
        status.background = k.touch(0, 10)
        status.setOnClickListener { showContext() }
        summary.setSingleLine()
        summary.ellipsize = TextUtils.TruncateAt.END
        status.addView(summary, chatWeight())
        status.addView(meter, LayoutParams(k.dp(46), k.dp(16)).apply { leftMargin = k.dp(6) })
        percent.setPadding(k.dp(6), 0, 0, 0)
        status.addView(percent, WRAP_CONTENT, WRAP_CONTENT)
        addView(status, MATCH_PARENT, WRAP_CONTENT)
        receipt.setPadding(k.dp(15), 0, k.dp(12), k.dp(6))
        addView(receipt, MATCH_PARENT, WRAP_CONTENT)
        question.setTextColor(k.accent)
        question.gravity = Gravity.CENTER_VERTICAL
        question.background = k.touch(k.alpha(k.live, .14), 13)
        addView(question, LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply {
            setMargins(k.dp(10), 0, k.dp(10), k.dp(5))
        })
    }

    fun bind(page: JSONObject, agent: String, state: String, currentToken: String, fresh: Boolean,
             child: Boolean, busy: Boolean, running: Boolean, allowClear: Boolean) {
        usage = page.optJSONObject("context") ?: JSONObject()
        canClear = allowClear
        val label = k.agentName(agent)
        val detail = when {
            child -> "Subagent"
            running -> progress(page).ifEmpty { state.ifEmpty { "Working" } }
            else -> state.ifEmpty { "Ready" }
        }
        summary.text = detail
        summary.setTextColor(if (running) k.live else k.muted)
        meter.bind(usage)
        if (child) meter.visibility = GONE
        percent.text = contextTitle()
        percent.visibility = if (child) GONE else VISIBLE
        status.isClickable = !child
        status.contentDescription = if (child) detail else "$label  $detail. Session context  ${percent.text}"
        receipt.text = delivery(page.optJSONArray("followups"), label, running)
        receipt.visibility = if (receipt.text.isEmpty() || compact) GONE else VISIBLE

        val next = page.optJSONObject("question")?.takeIf {
            currentToken.isNotEmpty() && !child && it.chatString("key").isNotEmpty()
        }
        if (currentToken != token || next.chatString("key") != questionData.chatString("key")) {
            close()
            replyText = ""
        }
        token = currentToken
        questionData = next
        sending = busy
        if (next != null) {
            question.text = "Answer  ›   " + next.chatString("text").replace('\n', ' ')
            question.isEnabled = !busy
        }
        question.visibility = if (next == null) GONE else VISIBLE
        visibility = if (fresh) GONE else VISIBLE
    }

    fun compact(enabled: Boolean) {
        if (compact == enabled) return
        compact = enabled
        // Preserve the actionable question even in a short landscape window.
        status.visibility = if (enabled) GONE else VISIBLE
        receipt.visibility = if (enabled || receipt.text.isEmpty()) GONE else VISIBLE
    }

    private fun progress(page: JSONObject): String {
        val event = page.optJSONObject("progress")
        val detail = event.chatString("text")
        if (detail.isNotEmpty()) {
            return if ((event?.optLong("age") ?: 0) >= 30) "Last update · $detail" else detail
        }
        val rows = page.optJSONArray("messages") ?: return ""
        val last = rows.optJSONObject(rows.length() - 1)
        if (last.chatString("kind") != "tool") return ""
        return when (last.chatString("status")) {
            "running" -> ""
            "pending" -> "Requested · "
            "failed" -> "Last tool failed · "
            else -> "Last tool · "
        } + last.chatString("text")
    }

    private fun delivery(rows: JSONArray?, agent: String, running: Boolean): String {
        rows.eachObject {
            when (it.chatString("state")) {
                "rejected" -> return "Follow-up failed · Copy the message to resend"
                "unconfirmed" -> return "Delivery uncertain · Check before resending"
            }
        }
        val state = rows?.optJSONObject(0).chatString("state")
        return when {
            state == "sending" -> "Follow-up sent · Awaiting agent receipt"
            !running -> ""
            state == "accepted" -> (if (agent == "Claude") "Written to Claude" else "$agent accepted") +
                " · Awaiting transcript"
            state == "recorded" -> "Follow-up recorded in this turn"
            else -> ""
        }
    }

    private fun answer() {
        val data = questionData ?: return
        if (sending || token.isEmpty()) return
        close()
        val key = data.chatString("key")
        val turn = token
        fun submit(text: String) {
            if (!sending && key == questionData.chatString("key") && turn == token) {
                sending = true
                question.isEnabled = false
                chat.actions.answer(key, text)
            }
        }
        val sheet = ChatSheet(k, "Codex has a question")
        dialog = sheet
        sheet.text(data.chatString("text"), k.text)
        data.optJSONArray("options")?.let { choices ->
            for (i in 0 until choices.length()) {
                val option = choices.opt(i) as? String ?: continue
                if (option.isNotBlank()) sheet.choice(option) { submit(option) }
            }
        }
        val reply = k.input("Type your own answer…").apply {
            setSingleLine(false)
            maxLines = 4
            setText(replyText)
            setSelection(replyText.length)
        }
        fun margin() = LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = k.dp(10) }
        sheet.body.addView(reply, margin())
        sheet.body.addView(k.button("Answer") {
            val value = reply.text.toString()
            if (value.isNotBlank()) {
                sheet.dismiss()
                submit(value)
            } else reply.requestFocus()
        }, margin())
        sheet.setOnDismissListener {
            if (turn == token && key == questionData.chatString("key")) replyText = reply.text.toString()
        }
        sheet.show()
    }

    private fun contextTitle(): String = when {
        usage.optBoolean("cleared") -> "Fresh context"
        usage.optBoolean("compacted") -> "Summarized"
        usage.opt("percent") !is Number -> "Context"
        else -> (if (usage.optBoolean("window_estimate")) "≈" else "") +
            String.format(Locale.getDefault(), "%.1f%%", usage.optDouble("percent"))
    }

    fun showContext() {
        close()
        val sheet = ChatSheet(k, "Session context")
        dialog = sheet
        if (summary.text.isNotBlank() && summary.text != "Ready")
            sheet.text(summary.text.toString(), k.text)
        if (receipt.text.isNotEmpty()) sheet.text(receipt.text.toString())
        val used = usage.optLong("used", -1L)
        val window = usage.optLong("window", -1L)
        val total = usage.optLong("total_window", -1L)
        val threshold = usage.optLong("compact_at", -1L)
        val estimated = usage.optBoolean("window_estimate")
        val source = usage.chatString("compact_source")
        val formatter = NumberFormat.getIntegerInstance()
        fun tokens(n: Long, estimate: Boolean = false) = when {
            n < 0 -> "Unknown"
            estimate -> "≈" + formatter.format(n)
            else -> formatter.format(n)
        }
        if (contextTitle() != "Context") sheet.text(contextTitle(), k.accent)
        sheet.body.addView(Meter(k).apply { bind(usage) }, MATCH_PARENT, k.dp(20))
        usage.chatString("model").takeIf { it.isNotBlank() }?.let { sheet.pair("Model", it) }
        sheet.pair("Tokens used", tokens(used))
        sheet.pair("Total window", tokens(total, estimated))
        sheet.pair("Usable window", tokens(window, estimated))
        if (used >= 0 && window > 0) sheet.pair("Tokens free", tokens(maxOf(0, window - used)))
        sheet.body.addView(k.divider(), MATCH_PARENT, 1)
        sheet.pair("Auto-compact", when (source) {
            "disabled" -> "Disabled"
            "replay" -> "Replay"
            else -> tokens(threshold, source == "estimated")
        })
        if (threshold > 0 && used >= 0) {
            sheet.pair("Until threshold", tokens(maxOf(0, threshold - used)))
        }
        when {
            usage.optBoolean("cleared") -> sheet.text("Your next message starts fresh.")
            usage.optBoolean("compacted") -> sheet.text("Awaiting usage after compaction.")
            source == "replay" -> sheet.text("Koji trims older tool output by size.")
            estimated || source == "estimated" ->
                sheet.text("≈ Estimated from model settings. Actual compaction can vary.")
            used < 0 -> sheet.text("Waiting for the agent to report usage.")
        }
        if (canClear) sheet.choice("Clear context") { if (canClear) chat.clear() }
        sheet.show()
    }

    fun close() {
        dialog?.dismiss()
        dialog = null
    }

    private class Meter(private val k: Kit) : View(k.context) {
        private val ink = Paint(Paint.ANTI_ALIAS_FLAG)
        private var ratio = 0f
        private var mark = -1f

        fun bind(usage: JSONObject) {
            val percent = usage.optDouble("percent", -1.0)
            val window = usage.optLong("window", -1L)
            val threshold = usage.optLong("compact_at", -1L)
            visibility = if (percent >= 0 && !usage.optBoolean("cleared") &&
                !usage.optBoolean("compacted")) VISIBLE else GONE
            ratio = (percent.toFloat() / 100f).coerceIn(0f, 1f)
            mark = if (window > 0 && threshold > 0) threshold.toFloat() / window else -1f
            invalidate()
        }

        override fun onDraw(canvas: Canvas) {
            val mid = height / 2f
            val r = k.dp(2).toFloat()
            ink.color = k.alpha(k.muted, .24)
            canvas.drawRoundRect(0f, mid - r, width.toFloat(), mid + r, r, r, ink)
            ink.color = k.accent
            canvas.drawRoundRect(0f, mid - r, width * ratio, mid + r, r, r, ink)
            if (mark > 0 && mark <= 1) {
                val x = minOf(width - 1f, width * mark)
                ink.strokeWidth = maxOf(1, k.dp(1)).toFloat()
                ink.color = k.text
                canvas.drawLine(x, mid - 2 * r, x, mid + 2 * r, ink)
            }
        }
    }
}
