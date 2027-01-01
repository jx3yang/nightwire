package io.github.jx3yang.nightwire

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Handler
import android.os.Looper
import android.util.Base64
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

/** One bounded PCM segment per request. Never persist audio, queue previews or block capture on HTTPS. */
internal class HostVoice(
    private val api: Transport,
    private val result: (String, Boolean) -> Unit,
    private val done: (Boolean) -> Unit
) {
    private val main = Handler(Looper.getMainLooper())
    private val queue = ArrayBlockingQueue<Pair<ByteArray, Boolean>>(4)
    private val working = AtomicBoolean()
    @Volatile private var stopped = false
    @Volatile private var cancelled = false
    @Volatile private var failed = false

    fun finish() { stopped = true }
    fun cancel() { cancelled = true; stopped = true; queue.clear(); queue.offer(byteArrayOf() to true) }

    fun start() {
        thread(name = "Speech upload") {
            try {
                check(api.request(operation("dictate")).optBoolean("ready"))
                while (!cancelled) {
                    val (pcm, complete) = queue.take()
                    if (pcm.isEmpty() || cancelled) break
                    working.set(true)
                    val text = try { transcribe(api, pcm) } finally { working.set(false) }
                    main.post { if (!cancelled) result(text, complete) }
                }
            } catch (_: Exception) {
                failed = true
                stopped = true
            }
        }.also { uploader ->
            thread(name = "Speech capture") {
                try {
                    capture()
                    if (!failed && !cancelled) check(queue.offer(byteArrayOf() to true))
                } catch (_: Exception) {
                    failed = true
                    queue.clear()
                    queue.offer(byteArrayOf() to true)
                }
                uploader.join()
                main.post { if (!cancelled) done(!failed) }
            }
        }
    }

    @SuppressLint("MissingPermission") // PhoneVoice requests RECORD_AUDIO before starting.
    private fun capture() {
        if (stopped) return
        val input = AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, 16000,
            AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, 64000)
        try {
            val segment = ByteArray(12 * 32000)
            var size = 0
            var preview = 0
            var quiet = 0
            input.startRecording()
            check(input.recordingState == AudioRecord.RECORDSTATE_RECORDING)
            while (!stopped) {
                val n = input.read(segment, size, minOf(1600, segment.size - size))
                check(n > 0 && n % 2 == 0)
                val loud = (size + 1 until size + n step 2).any { segment[it].toInt() !in -2..1 }
                quiet = if (loud) 0 else quiet + n
                size += n
                if (size == segment.size || size >= 96000 && quiet >= 12800) {
                    check(queue.offer(segment.copyOf(size) to true))
                    size = 0
                    preview = 0
                    quiet = 0
                } else if (size - preview >= 32000 && queue.isEmpty() && !working.get()) {
                    queue.offer(segment.copyOf(size) to false)
                    preview = size
                }
            }
            if (size > 0 && !failed && !cancelled) check(queue.offer(segment.copyOf(size) to true))
        } finally {
            input.release()
        }
    }

    companion object {
        fun transcribe(api: Transport, pcm: ByteArray): String {
            val data = Base64.encodeToString(pcm, Base64.NO_WRAP)
            val reply = api.request(operation("dictate").put("pcm", data))
            check(reply.optBoolean("ready"))
            return reply.getString("text")
        }
    }
}
