package io.github.jx3yang.nightwire

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams
import android.widget.EditText
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.math.roundToInt

/** Palettes and provider marks from the desktop client. */
internal class Kit(val context: Context, val blue: Boolean) {
    val bg = if (blue) 0xff080f1b.toInt() else 0xff090a0d.toInt()
    val panel = if (blue) 0xff132033.toInt() else 0xff1a1c22.toInt()
    val accent = if (blue) 0xff93b3de.toInt() else 0xffb4c2d8.toInt()
    val secondary = if (blue) 0xff2e5999.toInt() else 0xff3d485f.toInt()
    val text = 0xffe4e8ef.toInt()
    val muted = 0xff9ea8b7.toInt()
    val live = 0xff8daeda.toInt()
    val codex = 0xff96b9e5.toInt()
    val claude = 0xffffb18c.toInt()
    val koji = 0xffbfa9fe.toInt()
    val dot = 0xff65b8ff.toInt()
    val danger = 0xffff9c9c.toInt()
    private val density = context.resources.displayMetrics.density

    fun dp(value: Number): Int = (value.toFloat() * density).roundToInt()

    fun alpha(color: Int, amount: Number): Int {
        val opacity = (amount.toFloat().coerceIn(0f, 1f) * 255f).roundToInt()
        return (color and 0xffffff) or (opacity shl 24)
    }

    fun mix(a: Int, b: Int, fraction: Number): Int {
        val t = fraction.toFloat().coerceIn(0f, 1f)
        fun channel(x: Int, y: Int) = (x * (1 - t) + y * t).roundToInt()
        return Color.argb(
            channel(Color.alpha(a), Color.alpha(b)), channel(Color.red(a), Color.red(b)),
            channel(Color.green(a), Color.green(b)), channel(Color.blue(a), Color.blue(b))
        )
    }

    fun agentColor(provider: String?) = when (provider?.lowercase()) {
        "claude", "claude code" -> claude
        "koji" -> koji
        "lead" -> 0xfff1c773.toInt()
        "agent · incoming" -> 0xff8ecfd1.toInt()
        "agent · outgoing" -> 0xffb9b0ea.toInt()
        else -> codex
    }

    fun agentName(provider: String?) = when (provider?.lowercase()) {
        "codex" -> "Codex"
        "claude", "claude code" -> "Claude"
        "koji" -> "Koji"
        "qwen" -> "Qwen Code"
        else -> provider.orEmpty()
    }

    fun round(color: Int, radiusDp: Number) = GradientDrawable().apply {
        cornerRadius = dp(radiusDp).toFloat()
        setColor(color)
    }

    // A static gradient and a thin rim keep the glass effect off the frame loop.
    fun glass(radiusDp: Number): GradientDrawable {
        val shades = intArrayOf(
            mix(panel, Color.WHITE, .063f), mix(bg, panel, .75f),
            mix(bg, panel, .62f), mix(panel, secondary, .10f)
        )
        return GradientDrawable(GradientDrawable.Orientation.TL_BR, shades).apply {
            cornerRadius = dp(radiusDp).toFloat()
            setStroke(maxOf(1, dp(.7f)), alpha(accent, .17f))
        }
    }

    fun touch(fill: Int, radiusDp: Number): Drawable = RippleDrawable(
        ColorStateList.valueOf(alpha(accent, .22f)),
        if (fill == 0) null else round(fill, radiusDp), round(Color.WHITE, radiusDp)
    )

    fun row() = LinearLayout(context).apply {
        gravity = Gravity.CENTER_VERTICAL
        orientation = LinearLayout.HORIZONTAL
    }

    fun column() = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }

    fun text(value: CharSequence, sp: Number, color: Int) = TextView(context).apply {
        setTextColor(color)
        textSize = sp.toFloat()
        includeFontPadding = false
        text = value
    }

    fun button(label: String, action: View.OnClickListener) = text(label, 14, text).apply {
        gravity = Gravity.CENTER
        maxLines = 1
        ellipsize = TextUtils.TruncateAt.END
        setPadding(dp(14), dp(7), dp(14), dp(7))
        minHeight = dp(48)
        minWidth = dp(48)
        background = touch(alpha(accent, .12f), 13)
        setOnClickListener(action)
        isFocusable = true
    }

    fun icon(name: String, color: Int) = ImageView(context).apply {
        layoutParams = LayoutParams(dp(24), dp(24))
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        if (name == "nightwire") setImageResource(R.drawable.nightwire_mark)
        else setImageDrawable(Glyph(name, color, dp(24)))
    }

    fun action(name: String, description: String, action: View.OnClickListener) =
        ImageButton(context).apply {
            layoutParams = LayoutParams(dp(48), dp(48))
            minimumHeight = 0
            minimumWidth = 0
            contentDescription = description
            tooltipText = description
            background = touch(0, 13)
            setImageDrawable(Glyph(name, text, dp(22)))
            scaleType = ImageView.ScaleType.CENTER_INSIDE
            setPadding(dp(6), dp(6), dp(6), dp(6))
            setOnClickListener(action)
        }

    fun agent(provider: String?) = ImageView(context).apply {
        layoutParams = LayoutParams(dp(32), dp(32))
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        bindAgent(this, provider)
    }

    fun bindAgent(image: ImageView, provider: String?) {
        val key = provider.orEmpty().lowercase()
        if (key == image.tag) return
        image.tag = key
        image.background = round(alpha(agentColor(key), .13f), 10)
        image.scaleType = ImageView.ScaleType.FIT_CENTER
        image.setImageResource(when (key) {
            "claude", "claude code" -> R.drawable.ic_claude
            "koji" -> R.drawable.ic_koji
            else -> R.drawable.ic_codex
        })
    }

    fun divider() = View(context).apply {
        layoutParams = LayoutParams(LayoutParams.MATCH_PARENT, maxOf(1, dp(.6f)))
        setBackgroundColor(alpha(accent, .16f))
    }

    fun input(hint: String) = EditText(context).apply {
        textSize = 15f
        setTextColor(this@Kit.text)
        setHintTextColor(muted)
        this.hint = hint
        minHeight = dp(48)
        setPadding(dp(12), dp(8), dp(12), dp(8))
        background = round(mix(bg, panel, .42f), 13)
        highlightColor = alpha(accent, .35f)
    }
}
