package io.github.jx3yang.nightwire

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.net.Uri
import android.os.Bundle
import android.text.InputType
import android.view.DragEvent
import android.view.Gravity
import android.view.KeyEvent
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.view.inputmethod.InputContentInfo
import android.widget.EditText

/** System paste, drag and keyboard image insertion use the same picker pipeline. */
internal class ChatEditor(k: Kit, private val paste: (Uri) -> Unit, private val send: () -> Unit) :
    EditText(k.context) {
    init {
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or
            InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
        imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN or
            EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        gravity = Gravity.CENTER_VERTICAL
        background = null
        includeFontPadding = false
        minimumHeight = k.dp(50)
        minLines = 1
        maxLines = 5
        textSize = 16f
        setTextColor(k.text)
        setHintTextColor(k.muted)
        setPadding(k.dp(4), k.dp(9), k.dp(4), k.dp(9))
        setOnKeyListener { _, key, event ->
            val enter = key == KeyEvent.KEYCODE_ENTER || key == KeyEvent.KEYCODE_NUMPAD_ENTER
            // Software keyboards keep a newline key. Physical keyboards use Shift+Enter.
            if (!enter || event.isShiftPressed ||
                event.flags and KeyEvent.FLAG_SOFT_KEYBOARD != 0 ||
                BaseInputConnection.getComposingSpanStart(editableText) >= 0) false
            else {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) send()
                true
            }
        }
    }

    private fun attach(data: ClipData?): Boolean {
        if (data == null || !data.description.hasMimeType("image/*")) return false
        var found = false
        for (i in 0 until data.itemCount) {
            val uri = data.getItemAt(i).uri?.takeIf { it.scheme == "content" } ?: continue
            paste(uri)
            found = true
        }
        return found
    }

    override fun onTextContextMenuItem(id: Int): Boolean {
        if (id == android.R.id.paste &&
            attach(context.getSystemService(ClipboardManager::class.java)?.primaryClip)) return true
        return super.onTextContextMenuItem(id)
    }

    override fun onDragEvent(event: DragEvent): Boolean {
        if (event.clipDescription?.hasMimeType("image/*") != true)
            return super.onDragEvent(event)
        if (event.action == DragEvent.ACTION_DROP) {
            val grant = (context as? Activity)?.requestDragAndDropPermissions(event)
            val result = attach(event.clipData)
            if (grant != null) postDelayed({ grant.release() }, 60_000)
            return result
        }
        return true
    }

    override fun onCreateInputConnection(info: EditorInfo): InputConnection? {
        val input = super.onCreateInputConnection(info) ?: return null
        info.contentMimeTypes = arrayOf("image/*")
        return object : InputConnectionWrapper(input, false) {
            override fun commitContent(content: InputContentInfo, flags: Int, opts: Bundle?): Boolean {
                if (!content.description.hasMimeType("image/*") || content.contentUri.scheme != "content")
                    return false
                if (flags and InputConnection.INPUT_CONTENT_GRANT_READ_URI_PERMISSION != 0) {
                    try {
                        content.requestPermission()
                    } catch (_: SecurityException) {
                        return false
                    }
                    // The host reads the content asynchronously, outside this IME callback.
                    postDelayed({ runCatching { content.releasePermission() } }, 60_000)
                }
                paste(content.contentUri)
                return true
            }
        }
    }
}
