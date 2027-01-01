package io.github.jx3yang.nightwire

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.widget.EditText
import android.widget.Toast

/** Android repeats and revises the whole hypothesis. Never overwrite manual edits. */
internal class SpeechDraft(private val editor: EditText) {
    private var expected = editor.text.toString()
    private val start = minOf(editor.selectionStart, editor.selectionEnd).takeIf { it >= 0 } ?: expected.length
    private var end = maxOf(editor.selectionStart, editor.selectionEnd).coerceAtLeast(start)
    private val prefix = if (start > 0 && !expected[start - 1].isWhitespace()) " " else ""

    fun update(words: String) {
        if (words.isBlank() || editor.text.toString() != expected) return
        val next = prefix + words.trim()
        if (expected.substring(start, end) == next) return
        editor.editableText.replace(start, end, next)
        end = start + next.length
        expected = editor.text.toString()
        editor.setSelection(end.coerceAtMost(expected.length))
    }
}

/** A single Android dictation belongs only to the current draft. */
internal class PhoneVoice(private val k: Kit, private val editor: EditText) {
    companion object { const val REQUEST = 509 }
    private var remote: HostVoice? = null
    private var submit: (() -> Unit)? = null

    fun finishBeforeSend(send: () -> Unit): Boolean {
        val session = remote ?: return false
        if (submit == null) submit = send
        listening = false
        session.finish()
        return true
    }

    private fun begin() {
        val api = (activity as? MainActivity)?.host?.api ?: return start()
        var draft = SpeechDraft(editor)
        val session = HostVoice(api, { words, complete ->
            draft.update(words)
            if (complete) draft = SpeechDraft(editor)
        }, { success ->
            val resume = listening
            val send = submit
            cancel()
            if (success) send?.invoke()
            else if (resume && button.isShown) {
                notice("PC speech unavailable. Using Android. Repeat any missing words.")
                start()
            } else notice("PC speech interrupted. Check your draft before sending.")
        })
        remote = session
        listening = true
        button.setColorFilter(k.danger)
        button.contentDescription = "Finish dictation"
        button.tooltipText = button.contentDescription
        session.start()
    }

    private var pending = false
    private var current: SpeechRecognizer? = null
    private val activity get() = k.context as? Activity
    val button = k.action("mic", "Dictate message") { toggle() }
    private fun notice(text: String) = Toast.makeText(k.context, text, Toast.LENGTH_LONG).show()
    private var listening = false
    private val timeout = Runnable { cancel() }
    private val resume = Runnable {
        if (listening && button.isShown) start() else cancel()
    }

    private var retries = 0
    private fun nextPhrase(delay: Long = 120L) {
        if (!listening || !button.isShown) { cancel(); return }
        val old = current
        current = null
        runCatching { old?.destroy() }
        button.postDelayed(resume, delay)
    }

    fun pause() { if (!pending) cancel() }
    fun cancel() {
        remote?.cancel()
        remote = null
        submit = null
        pending = false
        listening = false
        retries = 0
        button.removeCallbacks(resume)
        button.removeCallbacks(timeout)
        val old = current
        current = null
        if (old != null) runCatching { old.destroy() }
        button.clearColorFilter()
        button.contentDescription = "Dictate message"
        button.tooltipText = button.contentDescription
    }

    fun permission(granted: Boolean) {
        if (!pending) return
        pending = false
        val host = activity ?: return
        if (granted && button.isShown) begin()
        else if (!granted) {
            android.app.AlertDialog.Builder(host).setTitle("Microphone access")
                .setMessage("Allow Microphone under Nightwire → Permissions to dictate into this chat.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Settings") { _, _ ->
                    host.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        Uri.parse("package:" + host.packageName)))
                }.show()
        }
    }

    private fun toggle() {
        val host = activity ?: return
        remote?.let {
            listening = false
            it.finish()
            return
        }
        if (listening) {
            listening = false
            if (current == null) { cancel(); return }
            button.postDelayed(timeout, 5000)
            runCatching { current?.stopListening() }.onFailure { cancel() }
        } else if (current != null || pending) return
        else if (host.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            pending = true
            host.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQUEST)
        } else begin()
    }

    private fun start() {
        val host = activity ?: return
        val offline = Build.VERSION.SDK_INT >= 31 && SpeechRecognizer.isOnDeviceRecognitionAvailable(host)
        if (!offline && !SpeechRecognizer.isRecognitionAvailable(host)) {
            cancel()
            notice("Enable a speech recognition service in Android settings.")
            return
        }
        runCatching {
            val engine = if (offline) SpeechRecognizer.createOnDeviceSpeechRecognizer(host)
                else SpeechRecognizer.createSpeechRecognizer(host)
            listening = true
            current = engine
            button.setColorFilter(k.danger)
            button.contentDescription = "Finish dictation"
            button.tooltipText = button.contentDescription
            val draft = SpeechDraft(editor)
            engine.setRecognitionListener(object : RecognitionListener {
                override fun onResults(results: Bundle?) {
                    if (current !== engine) return
                    val words = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()?.trim()
                    retries = 0
                    if (button.isShown && !words.isNullOrEmpty()) draft.update(words)
                    nextPhrase()
                }
                override fun onError(error: Int) {
                    if (current !== engine) return
                    if (error == SpeechRecognizer.ERROR_NO_MATCH || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT) {
                        nextPhrase()
                        return
                    }
                    // A just-finished recognition may still own the microphone.
                    if (listening && retries < 3 && (error == SpeechRecognizer.ERROR_RECOGNIZER_BUSY ||
                            error == SpeechRecognizer.ERROR_CLIENT || error == SpeechRecognizer.ERROR_SERVER_DISCONNECTED)) {
                        nextPhrase(300L shl retries++)
                        return
                    }
                    cancel()
                    notice(when (error) {
                        SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> "Check Android microphone access and speech service permissions."
                        SpeechRecognizer.ERROR_RECOGNIZER_BUSY -> "Speech service is still busy. Tap the mic to retry."
                        SpeechRecognizer.ERROR_AUDIO -> "Microphone unavailable. Check Android's Mic access switch."
                        SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE, SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED ->
                            "Install the speech language in Android's speech settings."
                        SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT -> "Speech recognition lost its connection."
                        else -> "Couldn't recognize speech. Tap the mic to retry."
                    })
                }
                override fun onReadyForSpeech(params: Bundle?) {}
                override fun onBeginningOfSpeech() {}
                override fun onRmsChanged(rmsdB: Float) {}
                override fun onBufferReceived(buffer: ByteArray?) {}
                override fun onEndOfSpeech() {}
                override fun onPartialResults(partialResults: Bundle?) {
                    if (current !== engine || !button.isShown) return
                    partialResults?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                        ?.firstOrNull()?.let(draft::update)
                }
                override fun onEvent(eventType: Int, params: Bundle?) {}
            })
            engine.startListening(Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
                .putExtra(RecognizerIntent.EXTRA_MASK_OFFENSIVE_WORDS, false)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM))
        }.onFailure { cancel(); notice("Android couldn’t start speech recognition.") }
    }
}