package io.github.jx3yang.nightwire

import kotlin.math.abs

/** Same rounding and pace as the desktop usage display. Timestamps are Unix seconds. */
internal object QuotaTime {
    private const val WEEK = 7 * 24 * 60 * 60L

    fun age(sampled: Long, now: Long): String {
        if (sampled !in 1..now) return ""
        val seconds = now - sampled
        return when {
            seconds < 60 -> "Just now"
            seconds < 3600 -> "${seconds / 60}m ago"
            seconds < 86400 -> "${seconds / 3600}h ago"
            else -> "${seconds / 86400}d ago"
        }
    }

    fun remaining(seconds: Long): String {
        if (seconds <= 0) return ""
        if (seconds < 60) return "${seconds}s"
        val minutes = (seconds + 59) / 60
        return buildString {
            fun part(n: Long, unit: Char) {
                if (n == 0L) return
                if (isNotEmpty()) append(' ')
                append(n).append(unit)
            }
            part(minutes / 1440, 'd')
            part(minutes / 60 % 24, 'h')
            part(minutes % 60, 'm')
        }
    }

    fun nextTick(seconds: Long): Long = when {
        seconds <= 0 -> 60
        seconds <= 60 -> 1
        else -> (seconds - 1) % 60 + 1
    }

    fun weeklyTarget(minutes: Int, reset: Long, sampled: Long, now: Long): Double? {
        if (minutes != 10080 || reset <= now) return null
        val left = reset - if (sampled in 1..now) sampled else now
        return if (left <= WEEK) left.toDouble() / WEEK else null
    }

    fun pace(target: Double, remaining: Double): String {
        val delta = 100 * target - remaining
        if (abs(delta) <= 1) return "On pace"
        return "%.1f pts %s pace".format(abs(delta), if (delta > 0) "over" else "under")
    }
}
