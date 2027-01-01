package io.github.jx3yang.nightwire

import android.graphics.Canvas
import android.graphics.Paint
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONObject
import java.time.Clock
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

/** Host usage from /v1 home. Countdowns run locally while this page is visible. */
internal class HomeView(
    private val k: Kit,
    private val clock: Clock = Clock.systemDefaultZone(),
    showHeader: Boolean = true,
) : ScrollView(k.context) {
    private val content = k.column()
    private val machine = if (showHeader) k.text("", 15, k.text) else null
    private val connection = if (showHeader) k.text("", 12, k.muted) else null
    private val message = k.text("", 15, k.muted)
    private val cards = k.column()
    private val codex = Quota("codex", "Codex")
    private val claude = Quota("claude", "Claude Code")
    private val credits = k.text("", 14, k.text).apply {
        val padding = k.dp(16)
        setPadding(padding, padding, padding, padding)
        background = k.glass(19)
    }
    private val system = SystemCard()
    private var snapshot: JSONObject? = null
    private var visible = false
    private var lastWidth = -1
    private val tick = Runnable { refreshClock() }

    init {
        setBackgroundColor(k.bg)
        isVerticalScrollBarEnabled = false
        overScrollMode = OVER_SCROLL_IF_CONTENT_SCROLLS
        addView(content, LayoutParams(MATCH_PARENT, WRAP_CONTENT, Gravity.CENTER_HORIZONTAL))
        if (machine != null && connection != null) {
            val heading = k.row()
            heading.setPadding(k.dp(2), k.dp(2), k.dp(2), k.dp(4))
            machine.maxLines = 1
            machine.ellipsize = TextUtils.TruncateAt.END
            heading.addView(machine, grow())
            connection.maxLines = 1
            connection.ellipsize = TextUtils.TruncateAt.END
            connection.setPadding(k.dp(10), k.dp(6), k.dp(10), k.dp(6))
            connection.background = k.round(k.alpha(k.accent, .10f), 16)
            heading.addView(connection)
            content.addView(heading)
        }
        message.gravity = Gravity.CENTER
        content.addView(message)
        cards.addView(codex.card)
        cards.addView(claude.card)
        content.addView(cards, block(10))
        content.addView(credits, block(14))
        content.addView(system.card, block(14))
        render(null, "")
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val w = MeasureSpec.getSize(widthMeasureSpec)
        if (lastWidth != w) {
            lastWidth = w
            val margin = maxOf(k.dp(14), (w - k.dp(880)) / 2)
            connection?.maxWidth = maxOf(0, (w - 2 * margin) / 2)
            content.setPadding(margin, k.dp(8), margin, k.dp(24))
            val wide = w - 2 * margin >= k.dp(620 * maxOf(1f, resources.configuration.fontScale))
            system.stack(w - 2 * margin < k.dp(282 * resources.configuration.fontScale))
            cards.orientation = if (wide) LinearLayout.HORIZONTAL else LinearLayout.VERTICAL
            codex.card.layoutParams = if (wide) grow() else block(0)
            claude.card.layoutParams = if (wide) grow().apply { marginStart = k.dp(14) } else block(14)
        }
        super.onMeasure(widthMeasureSpec, heightMeasureSpec)
    }

    fun render(response: JSONObject?, machineName: String, status: String? = null) {
        val changed = snapshot !== response
        snapshot = response
        machine?.update(machineName)
        connection?.show(response != null || status == null)
        connection?.update(status ?: if (response == null) "Connecting…" else "●  Connected")
        connection?.setTextColor(if (response == null || status != null) k.muted else k.live)
        message.show(response == null || (connection == null && !status.isNullOrBlank()))
        message.setPadding(k.dp(12), k.dp(if (response == null) 64 else 8), k.dp(12), k.dp(8))
        message.update(status ?: "Loading usage…")
        cards.show(response != null)
        if (response == null) { credits.show(false); credits.update("") }
        if (changed || response == null) {
            system.update(response?.optJSONObject("system"))
            refreshClock()
        }
    }

    override fun onVisibilityAggregated(isVisible: Boolean) {
        super.onVisibilityAggregated(isVisible)
        visible = isVisible
        if (visible) refreshClock() else removeCallbacks(tick)
    }

    override fun onDetachedFromWindow() {
        visible = false
        removeCallbacks(tick)
        super.onDetachedFromWindow()
    }

    private fun refreshClock() {
        removeCallbacks(tick)
        val data = snapshot ?: return
        val nowMs = clock.millis()
        val now = nowMs / 1000
        val next = minOf(
            codex.update(data.optJSONObject("codex"), now),
            claude.update(data.optJSONObject("claude"), now)
        )
        val balance = data.optJSONObject("openai_credits")
        val cents = balance?.optLong("cents", -1) ?: -1L
        val at = balance?.optLong("at", 0) ?: 0L
        val elapsed = now - at
        val valid = cents >= 0 && at > 0 && elapsed in 0L..86400L
        credits.show(valid)
        credits.update(if (valid) {
            val value = "\$${cents / 100}.${(cents % 100).toString().padStart(2, '0')}"
            val age = if (elapsed > 7200) "Stale · " else ""
            "OpenAI API credits   $value\n$age${QuotaTime.age(at, now)}"
        } else "")
        system.refreshAge(now)
        if (visible) postDelayed(tick, next * 1000 - nowMs % 1000)
    }

    private fun block(gap: Int) = LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply {
        topMargin = k.dp(gap)
    }
    private fun grow() = LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f)

    private fun surface() = k.column().apply {
        val inset = k.dp(17)
        setPadding(inset, inset, inset, inset)
        background = k.glass(19)
    }

    /** Preserve both the countdown and the local date when larger type won't fit one line. */
    private fun line(label: TextView, value: TextView): LinearLayout = object : LinearLayout(k.context) {
        private val leading = grow()
        init {
            gravity = Gravity.CENTER_VERTICAL
            label.setPadding(0, 0, k.dp(6), 0)
            addView(label, leading)
            value.gravity = Gravity.END
            addView(value, WRAP_CONTENT, WRAP_CONTENT)
        }

        override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
            fun widthOf(v: TextView) = v.paint.measureText(v.text, 0, v.length()) + v.paddingLeft + v.paddingRight
            val stack = widthOf(label) + widthOf(value) > MeasureSpec.getSize(widthMeasureSpec)
            if (stack != (orientation == VERTICAL)) {
                orientation = if (stack) VERTICAL else HORIZONTAL
                leading.width = if (stack) MATCH_PARENT else 0
                leading.weight = if (stack) 0f else 1f
                value.gravity = if (stack) Gravity.START else Gravity.END
            }
            super.onMeasure(widthMeasureSpec, heightMeasureSpec)
        }
    }

    private fun TextView.update(value: String) {
        if (!value.contentEquals(text)) text = value
    }

    private fun View.show(shown: Boolean) {
        visibility = if (shown) VISIBLE else GONE
    }

    private inner class Quota(private val provider: String, name: String) {
        val card = surface()
        private val color = k.agentColor(provider)
        private val age = k.text("", 12, k.muted)
        private val info = k.text("", 14, k.muted)
        private val pace = k.text("", 13, color)
        private val footer = line(pace, k.text("┃  Weekly target", 12, k.muted))
        private val slots = List(2) { QuotaWindow(color) }

        init {
            val title = k.row()
            title.addView(k.agent(provider))
            val nameLabel = k.text(name, 18, k.text)
            nameLabel.setPadding(k.dp(10), 0, k.dp(4), 0)
            title.addView(nameLabel, grow())
            title.addView(age)
            card.addView(title)
            card.addView(info, block(18))
            for (window in slots) card.addView(window.view, block(17))
            card.addView(footer, block(16))
        }

        fun update(data: JSONObject?, now: Long): Long {
            val sampled = data?.optLong("at") ?: 0L
            val loading = data?.optBoolean("loading") == true
            val restricted = data?.optBoolean("restricted") == true
            age.update(if (loading) "Updating…" else QuotaTime.age(sampled, now))
            var paceLabel: String? = null
            var count = 0
            var next = 60L
            data?.optJSONArray("windows")?.let { windows ->
                for (i in 0 until windows.length()) {
                    if (count == slots.size) break
                    val w = windows.optJSONObject(i) ?: continue
                    val remaining = w.optDouble("remaining")
                    if (remaining !in 0.0..100.0) continue
                    val reset = w.optLong("reset")
                    if (!w.isNull("reset") && (reset <= now || reset > 253402300799L)) continue
                    val target = QuotaTime.weeklyTarget(w.optInt("minutes"), reset, sampled, now)
                    if (target != null) paceLabel = QuotaTime.pace(target, remaining)
                    slots[count++].bind(w.chatString("label"), remaining, reset, now, target)
                    next = minOf(next, QuotaTime.nextTick(reset - now))
                }
            }
            for (i in count until slots.size) slots[i].view.show(false)
            footer.show(paceLabel != null && !restricted)
            paceLabel?.let { pace.update(it) }
            info.show(count == 0 || restricted)
            if (restricted || count == 0) {
                info.setTextColor(if (restricted) k.danger else k.muted)
                info.update(when {
                    restricted -> "Usage currently unavailable"
                    loading -> "Reading limits…"
                    provider == "claude" -> "No current status line snapshot"
                    else -> "No current account limits"
                })
            }
            return next
        }
    }

    private inner class QuotaWindow(color: Int) {
        val view = k.column()
        private val name = k.text("", 14, k.text)
        private val leftValue = k.text("", 16, color)
        private val meter = Meter(color)
        private val countdown = k.text("", 12, k.text)
        private val local = k.text("", 12, k.muted)
        private val date = line(countdown, local)
        private var lastReset = 0L
        private var lastZone: ZoneId? = null

        init {
            view.addView(line(name, leftValue))
            view.addView(meter, block(5))
            view.addView(date, block(5))
        }

        fun bind(label: String, remaining: Double, reset: Long, now: Long, target: Double?) {
            view.show(true)
            name.update(if (label == "5h") "5 hours" else label)
            val percent = if (remaining % 1.0 == 0.0) remaining.toInt().toString() else "%.1f".format(remaining)
            leftValue.update("$percent% left")
            meter.set(remaining / 100, target)
            date.show(reset > 0)
            if (reset <= 0) return
            countdown.update("Resets in ${QuotaTime.remaining(reset - now)}")
            val zone = clock.zone
            if (lastReset != reset || lastZone != zone) {
                lastReset = reset
                lastZone = zone
                local.update(DateTimeFormatter.ofPattern("MMM d, HH:mm")
                    .withZone(zone).format(Instant.ofEpochSecond(reset)))
            }
        }
    }

    private inner class SystemCard {
        val card = surface()
        private val age = k.text("", 12, k.muted)
        private val heading = ProcessLine("Process", header = true)
        private val desktop = ProcessLine("Desktop client")
        private val host = ProcessLine("Host + runners")
        private val discord = ProcessLine("Discord service")
        private val children = ProcessLine("Agents + tools")
        private val memory = k.text("", 14, k.live)
        private val ram = line(k.text("System RAM", 14, k.text), memory)
        private val meter = Meter(k.live)
        private val gpu = k.text("", 14, k.muted)
        private var sampled = 0L

        init {
            card.addView(line(k.text("Nightwire", 18, k.text), age))
            heading.cpu.text = "CPU"
            heading.memory.text = "Memory"
            card.addView(heading.view, block(18))
            card.addView(k.divider(), block(7))
            for (item in listOf(desktop, host, discord, children)) card.addView(item.view, block(11))
            card.addView(ram, block(18))
            card.addView(meter, block(4))
            card.addView(line(k.text("Desktop GPU", 14, k.text), gpu), block(14))
        }

        fun stack(enabled: Boolean) {
            heading.view.show(!enabled)
            for (item in listOf(desktop, host, discord, children)) item.stack(enabled)
        }

        fun refreshAge(now: Long) = age.update(QuotaTime.age(sampled, now))

        fun update(sys: JSONObject?) {
            card.show(sys != null)
            if (sys == null) return
            sampled = sys.optLong("at")
            desktop.set(sys.optDouble("client_cpu"), sys.optDouble("client_rss"))
            host.set(
                sys.optDouble("rust_cpu") + sys.optDouble("launcher_cpu", 0.0),
                sys.optDouble("rust_rss") + sys.optDouble("launcher_rss", 0.0)
            )
            val service = sys.optJSONObject("discord")
            discord.view.show(service != null && !service.isNull("rss"))
            if (service != null) discord.set(service.optDouble("cpu"), service.optDouble("rss"))
            children.set(sys.optDouble("child_cpu"), sys.optDouble("child_rss"))
            val total = sys.optDouble("host_total")
            val used = sys.optDouble("host_used")
            val hasRam = total.isFinite() && total > 0 && used.isFinite() && used >= 0
            ram.show(hasRam)
            meter.show(hasRam)
            if (hasRam) {
                memory.update("%.1f / %.1f GiB".format(used / 1024, total / 1024))
                meter.set(used / total)
            }
            gpu.update("${sys.optDouble("gpu").cpu()}  ·  ${sys.optDouble("vram").mib()}")
        }
    }

    private fun Double.mib() = if (isFinite() && this >= 0) "%.1f MiB".format(this) else "—"
    private fun Double.cpu() = if (isFinite() && this >= 0) "%.2f%%".format(this) else "—"

    private inner class ProcessLine(process: String, header: Boolean = false) {
        val view = k.row()
        private val color = if (header) k.muted else k.text
        private val label = k.text(process, if (header) 13 else 14, color)
        private val numbers = k.row()
        private var loadText = ""
        val cpu = k.text("", 13, color)
        val memory = k.text("", 13, color)

        init {
            cpu.gravity = Gravity.END
            memory.gravity = Gravity.END
            view.addView(label, LinearLayout.LayoutParams(0, WRAP_CONTENT, .44f))
            numbers.addView(cpu, LinearLayout.LayoutParams(0, WRAP_CONTENT, .23f))
            numbers.addView(memory, LinearLayout.LayoutParams(0, WRAP_CONTENT, .33f))
            view.addView(numbers, LinearLayout.LayoutParams(0, WRAP_CONTENT, .56f))
        }

        fun stack(enabled: Boolean) {
            if ((view.orientation == LinearLayout.VERTICAL) == enabled) return
            view.orientation = if (enabled) LinearLayout.VERTICAL else LinearLayout.HORIZONTAL
            label.layoutParams = if (enabled) block(0) else LinearLayout.LayoutParams(0, WRAP_CONTENT, .44f)
            numbers.layoutParams = if (enabled) block(3) else LinearLayout.LayoutParams(0, WRAP_CONTENT, .56f)
            cpu.gravity = if (enabled) Gravity.START else Gravity.END
            updateCpu()
        }

        private fun updateCpu() = cpu.update(if (view.orientation == LinearLayout.VERTICAL) "CPU $loadText" else loadText)

        fun set(load: Double, rss: Double) {
            loadText = load.cpu()
            updateCpu()
            memory.update(rss.mib())
        }
    }

    private inner class Meter(private val color: Int) : View(k.context) {
        private val ink = Paint(Paint.ANTI_ALIAS_FLAG)
        private var fill = 0f
        private var marker: Float? = null

        init {
            minimumHeight = k.dp(14)
            importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        }

        fun set(fraction: Double, target: Double? = null) {
            val clamped = fraction.coerceIn(0.0, 1.0).toFloat()
            if (fill != clamped || marker != target?.toFloat()) {
                fill = clamped
                marker = target?.toFloat()
                invalidate()
            }
        }

        override fun onDraw(canvas: Canvas) {
            val center = height / 2f
            val edge = k.dp(7) / 2f
            ink.color = 0x18ffffff
            canvas.drawRoundRect(0f, center - edge, width.toFloat(), center + edge, edge, edge, ink)
            if (fill > 0) {
                ink.color = color
                canvas.drawRoundRect(0f, center - edge, maxOf(k.dp(3).toFloat(), width * fill),
                    center + edge, edge, edge, ink)
            }
            marker?.let {
                val x = width * it
                ink.color = k.text
                ink.strokeWidth = k.dp(2).toFloat()
                canvas.drawLine(x, 0f, x, height.toFloat(), ink)
            }
        }
    }
}
