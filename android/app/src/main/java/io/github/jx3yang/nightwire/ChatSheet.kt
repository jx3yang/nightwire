package io.github.jx3yang.nightwire

import android.app.Dialog
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowManager
import android.widget.LinearLayout
import android.widget.ScrollView
import org.json.JSONArray
import org.json.JSONObject

// Android JSONObject.optString returns the literal text "null" for a JSON null.
internal fun JSONObject?.chatString(key: String) = this?.opt(key) as? String ?: ""

internal inline fun JSONArray?.eachObject(action: (JSONObject) -> Unit) {
    if (this == null) return
    for (index in 0 until length()) optJSONObject(index)?.let(action)
}

internal fun chatWeight() = LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f)

/** A small, keyboard-friendly dialog shared by live questions, choices and context details. */
internal class ChatSheet(private val k: Kit, title: String) :
    Dialog(k.context, android.R.style.Theme_DeviceDefault_Dialog_NoActionBar) {
    val body = k.column()

    init {
        window?.apply {
            setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
            // Dialog windows still need resize for editable answers on Android 9 and 10.
            @Suppress("DEPRECATION")
            setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }
        setCanceledOnTouchOutside(true)
        setTitle(title)
        val root = k.column().apply {
            background = k.glass(22)
            setPadding(k.dp(12), k.dp(8), k.dp(12), k.dp(14))
        }
        root.addView(k.row().apply {
            addView(k.text(title, 18, k.text).apply {
                typeface = Typeface.DEFAULT_BOLD
                setPadding(k.dp(6), 0, 0, 0)
            }, chatWeight())
            addView(k.action("close", "Close") { dismiss() }, k.dp(44), k.dp(44))
        }, MATCH_PARENT, WRAP_CONTENT)
        val scroll = object : ScrollView(k.context) {
            override fun onMeasure(width: Int, height: Int) {
                var cap = (resources.displayMetrics.heightPixels * .68f).toInt()
                if (MeasureSpec.getMode(height) != MeasureSpec.UNSPECIFIED)
                    cap = minOf(cap, MeasureSpec.getSize(height))
                super.onMeasure(width, MeasureSpec.makeMeasureSpec(cap, MeasureSpec.AT_MOST))
            }
        }
        scroll.addView(body, MATCH_PARENT, WRAP_CONTENT)
        root.addView(scroll, MATCH_PARENT, WRAP_CONTENT)
        setContentView(root)
    }

    fun text(value: String, color: Int = k.muted) {
        body.addView(k.text(value, 14, color).apply {
            setLineSpacing(k.dp(2).toFloat(), 1f)
            setPadding(k.dp(6), k.dp(6), k.dp(6), k.dp(10))
        }, MATCH_PARENT, WRAP_CONTENT)
    }

    fun pair(name: String, value: String) {
        body.addView(k.row().apply {
            setPadding(k.dp(6), k.dp(6), k.dp(6), k.dp(6))
            addView(k.text(name, 14, k.muted), chatWeight())
            addView(k.text(value, 14, k.text).apply { gravity = Gravity.END }, chatWeight())
        }, MATCH_PARENT, WRAP_CONTENT)
    }

    fun choice(title: String, selected: Boolean = false, select: () -> Unit) {
        val line = k.row().apply {
            minimumHeight = k.dp(48)
            setPadding(k.dp(10), k.dp(5), k.dp(10), k.dp(5))
            background = k.touch(if (selected) k.alpha(k.accent, .16) else k.alpha(k.text, .045), 12)
            addView(k.text(title, 15, if (selected) k.accent else k.text), chatWeight())
            if (selected) addView(k.icon("check", k.accent), k.dp(20), k.dp(20))
            setOnClickListener { dismiss(); select() }
        }
        body.addView(line, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = k.dp(5) })
    }

    override fun show() {
        super.show()
        val screen = k.context.resources.displayMetrics.widthPixels
        window?.setLayout(minOf(k.dp(480), screen - k.dp(28)), WRAP_CONTENT)
    }
}
