package io.github.jx3yang.nightwire

import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Parcelable
import java.net.URI

/** An inbound Android share is a draft for review. It never supplies a host, command or session. */
internal data class Share(val text: String, val images: List<Uri>) {
    companion object {
        fun from(intent: Intent): Share? {
            val multiple = when (intent.action) {
                Intent.ACTION_SEND -> false
                Intent.ACTION_SEND_MULTIPLE -> true
                else -> return null
            }
            val text = incoming { intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString() }.orEmpty()
            val files = linkedSetOf<Uri>()
            files.collect(incoming { streams(intent, multiple) }.orEmpty())
            // The platform frequently sends the same images via both extras and ClipData.
            files.collect(incoming { intent.clipUris() }.orEmpty())
            if (files.isEmpty() && text.isBlank()) return null
            return Share(text, files.toList())
        }

        @Suppress("DEPRECATION")
        private fun streams(intent: Intent, multiple: Boolean): List<*> {
            if (Build.VERSION.SDK_INT >= 33) {
                return if (multiple) intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
                else listOfNotNull(intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java))
            }
            return if (multiple) intent.getParcelableArrayListExtra<Parcelable>(Intent.EXTRA_STREAM).orEmpty()
            else listOfNotNull(intent.getParcelableExtra<Parcelable>(Intent.EXTRA_STREAM))
        }
    }
}

// Treat malformed Parcelable extras from another process as absent.
private inline fun <T> incoming(block: () -> T): T? =
    try { block() } catch (_: RuntimeException) { null }

private fun Intent.clipUris(): List<Uri> {
    val data = clipData ?: return emptyList()
    return (0 until data.itemCount).mapNotNull { data.getItemAt(it).uri }
}

private fun MutableSet<Uri>.collect(values: List<*>) {
    for (value in values) {
        if (value is Uri && value.scheme == "content" && !value.authority.isNullOrBlank()) add(value)
    }
}

internal fun pickerImages(intent: Intent?): List<Uri> {
    if (intent == null) return emptyList()
    val images = linkedSetOf<Uri>()
    images.collect(listOfNotNull(intent.data))
    images.collect(incoming { intent.clipUris() }.orEmpty())
    return images.toList()
}

/** Create a fresh, unprivileged intent for an explicit tap. Never parse an Intent URI. */
internal fun browserLink(path: String): Intent? {
    val value = path.trim()
    if (value.isEmpty() || '\\' in value || Uri.decode(value).any(Char::isISOControl)) return null
    val parsed = runCatching { URI(value.replace(" ", "%20")) }.getOrNull() ?: return null
    when (parsed.scheme?.lowercase()) {
        "http", "https" -> {
            if (parsed.host.isNullOrBlank() || parsed.rawUserInfo != null ||
                parsed.rawAuthority.endsWith(':') || parsed.port != -1 && parsed.port !in 1..65535)
                return null
        }
        "mailto" -> if (!parsed.isOpaque || parsed.schemeSpecificPart.substringBefore('?').isBlank())
            return null
        else -> return null
    }
    return Intent(Intent.ACTION_VIEW, Uri.parse(parsed.toASCIIString()).normalizeScheme()).apply {
        addCategory(Intent.CATEGORY_BROWSABLE)
    }
}

internal fun MainActivity.followLink(path: String) {
    if (path.isBlank()) return
    val link = browserLink(path)
    if (link != null) {
        try {
            startActivity(link)
            return
        } catch (_: ActivityNotFoundException) {
            // Keep the destination available even on a phone without a matching handler.
        } catch (_: SecurityException) {
            // Managed devices may disallow this handler.
        }
    }
    // A Windows or file URI points at the host, never at the phone's own storage.
    copyChatText(k, path)
}
