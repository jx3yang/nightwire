package io.github.jx3yang.nightwire

import android.app.Activity
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.net.Uri
import android.provider.OpenableColumns
import android.util.LruCache
import android.widget.ImageView
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.lang.ref.WeakReference
import java.net.URI
import java.nio.ByteBuffer
import java.util.Base64
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import javax.net.ssl.HttpsURLConnection
import kotlin.math.roundToInt

/** One cache per paired host. Importing a photo never waits for network previews. */
internal class PhoneImages(
    private val activity: Activity,
    private val request: (JSONObject) -> JSONObject,
    private val message: (String) -> Unit
) : AutoCloseable {
    companion object {
        // Matches native/mesh/src/pictures.rs, including room for metadata in the wire envelope.
        const val MAX_BYTES = (64 * 1024 * 1024 - 65536) / 4 * 3
        private val storedKey = Regex("[0-9a-f]{64}\\.(png|jpeg|gif|webp)")

        private fun queue(label: String) = ThreadPoolExecutor(
            1, 1, 15, TimeUnit.SECONDS, ArrayBlockingQueue(48),
            { task -> Thread(task, "Nightwire $label") }
        ).apply { allowCoreThreadTimeOut(true) }

        // Never forward the original JSON, which may have come from untrusted chat content.
        internal fun picture(entry: JSONObject): JSONObject {
            require(entry.opt("op") == "picture")
            val id = entry.get("id") as String
            require(id.isNotBlank())
            val safe = JSONObject().put("op", "picture").put("id", id)
            if (entry.has("mermaid")) {
                val source = entry.get("mermaid") as String
                require(source.isNotBlank() && source.toByteArray().size <= 16384 && source.lines().size <= 256)
                return safe.put("mermaid", source)
            }
            if (entry.has("stored")) {
                val key = entry.get("stored") as String
                require(storedKey.matches(key))
                return safe.put("stored", key)
            }
            val mid = entry.get("mid") as String
            val index = entry.get("index")
            require(mid.isNotBlank() && (index is Int && index >= 0 || index is Long && index >= 0))
            return safe.put("mid", mid).put("index", index)
        }

        internal fun discord(raw: String): URI {
            val url = URI(raw)
            require(url.scheme == "https" && url.rawAuthority == url.host && url.rawFragment == null)
            require(url.host == "cdn.discordapp.com" || url.host == "media.discordapp.net")
            require(url.rawPath.startsWith("/attachments/") && '\\' !in url.path)
            require(url.path.split('/').none { it == "." || it == ".." })
            return url
        }

        internal fun targetSize(w: Int, h: Int, maxSide: Int): Pair<Int, Int> {
            require(w > 0 && h > 0 && maxSide in 1..3072)
            val ratio = minOf(1.0, maxSide.toDouble() / maxOf(w, h))
            return (w * ratio).roundToInt().coerceAtLeast(1) to (h * ratio).roundToInt().coerceAtLeast(1)
        }

        private fun bitmap(source: ImageDecoder.Source, maxSide: Int, convert: Boolean = false): Bitmap {
            require(maxSide in 1..3072)
            // ImageDecoder applies EXIF orientation while decoding at the requested resolution.
            return ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
                if (convert) require(info.mimeType in setOf("image/heic", "image/heif", "image/avif"))
                val (w, h) = targetSize(info.size.width, info.size.height, maxSide)
                if (w < info.size.width || h < info.size.height) decoder.setTargetSize(w, h)
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
            }
        }

        private inline fun <T> stagedFile(dir: File, useFile: (File) -> T): T {
            val file = File.createTempFile("nw-picture-", ".tmp", dir)
            try { return useFile(file) } finally { file.delete() }
        }

        /** Shared by the composer and transcript. Call off the UI thread. */
        fun decode(data: String, maxSide: Int, cacheDir: File): Bitmap {
            // The response already occupies up to 64 MiB. For large attachments,
            // feed the decoder a private file instead of another full heap copy.
            if (data.length > 2 * 1024 * 1024) return decodedFile(data, cacheDir) { file ->
                bitmap(ImageDecoder.createSource(file), maxSide)
            }
            val bytes = ByteBuffer.allocate(data.length / 4 * 3)
            unpack(data) { bytes.put(it) }
            val source = ByteBuffer.wrap(bytes.array(), 0, bytes.position())
            return bitmap(ImageDecoder.createSource(source), maxSide)
        }

        internal fun <T> decodedFile(data: String, cacheDir: File, consume: (File) -> T): T =
            stagedFile(cacheDir) { file ->
                file.outputStream().use { out -> unpack(data) { out.write(it) } }
                consume(file)
            }

        internal fun unpack(data: String, output: (ByteArray) -> Unit) {
            require(data.length in 4..(MAX_BYTES / 3 * 4) && data.length % 4 == 0)
            val decoder = Base64.getDecoder()
            for (offset in data.indices step 65536) {
                if (Thread.currentThread().isInterrupted) throw InterruptedException()
                val end = minOf(offset + 65536, data.length)
                val part = decoder.decode(data.substring(offset, end))
                require(end == data.length || part.size == 49152)
                output(part)
            }
        }

        internal fun fileName(name: String?, extension: String): String {
            val original = name.orEmpty().trim()
            val suffix = original.substringAfterLast('.', "").lowercase()
            val filename = if (suffix == extension || (extension == "jpg" && suffix == "jpeg")) original
                else original.substringBeforeLast('.').ifBlank { "Image" } + "." + extension
            return filename.takeIf { it.toByteArray().size <= 255 && it.none { c ->
                c == '/' || c == '\\' || c.isISOControl()
            } } ?: "Image.$extension"
        }
    }

    private val previews = queue("preview")
    private val imports = queue("photo import")
    private val cache = object : LruCache<String, Bitmap>(
        minOf(20 * 1024 * 1024L, Runtime.getRuntime().maxMemory() / 10).toInt()
    ) {
        override fun sizeOf(key: String, value: Bitmap) = value.allocationByteCount
    }
    private val waiting = mutableMapOf<String, MutableList<WeakReference<ImageView>>>()
    @Volatile private var closed = false
    private val alive get() = !closed && !activity.isDestroyed && !activity.isFinishing

    private fun sizeFor(target: ImageView) = when (target.scaleType) {
        ImageView.ScaleType.MATRIX -> 2400
        ImageView.ScaleType.CENTER_CROP -> 640
        else -> 1280
    }

    fun load(key: String, target: ImageView) {
        if (!alive) return
        if (target.tag != key) target.setImageDrawable(null)
        target.tag = key
        val side = sizeFor(target)
        val slot = "$side $key"
        cache.get(slot)?.let { target.setImageBitmap(it); return }
        waiting[slot]?.let { listeners ->
            listeners.removeAll { it.get() == null || it.get() === target }
            listeners.add(WeakReference(target))
            return
        }
        val listeners = mutableListOf(WeakReference(target))
        waiting[slot] = listeners
        fun finish(image: Bitmap?) {
            if (!alive || waiting[slot] !== listeners) return
            waiting.remove(slot)
            // A zoomed photo may exceed the entire cache. Show it without
            // evicting the conversation's smaller previews on the way in.
            if (image != null && image.allocationByteCount <= cache.maxSize()) cache.put(slot, image)
            for (ref in listeners) {
                val view = ref.get() ?: continue
                if (view.tag != key || sizeFor(view) != side) continue
                if (image != null) view.setImageBitmap(image)
                else view.setImageResource(android.R.drawable.ic_menu_report_image)
            }
        }
        try {
            previews.execute {
                val image = try {
                    val entry = JSONObject(key)
                    if (entry.has("discord")) download(discord(entry.get("discord") as String), side)
                    else decode(request(picture(entry)).get("data") as String, side, activity.cacheDir)
                } catch (_: OutOfMemoryError) {
                    trim()
                    null
                } catch (_: Exception) { null }
                activity.runOnUiThread { finish(image) }
            }
        } catch (_: RejectedExecutionException) { finish(null) }
    }

    // Private staging keeps stream size bounded even when the provider omits
    // its file size. Never use a provider's display name as a path.
    private inline fun <T> staged(input: InputStream, useFile: (File) -> T): T =
        stagedFile(activity.cacheDir) { file ->
            file.outputStream().use { out ->
                val block = ByteArray(64 * 1024)
                var size = 0
                while (true) {
                    if (closed || Thread.currentThread().isInterrupted) throw InterruptedException()
                    val n = input.read(block)
                    if (n < 0) break
                    require(n > 0)
                    size += n
                    if (size > MAX_BYTES) throw TooLarge()
                    out.write(block, 0, n)
                }
                require(size > 0)
            }
            useFile(file)
        }

    private fun download(url: URI, side: Int): Bitmap {
        // A separate HTTPS connection has no access to the pairing credential.
        val connection = url.toURL().openConnection() as HttpsURLConnection
        try {
            connection.instanceFollowRedirects = false
            connection.useCaches = false
            connection.connectTimeout = 12_000
            connection.readTimeout = 20_000
            require(connection.responseCode == 200 && connection.contentLengthLong <= MAX_BYTES)
            return connection.inputStream.use { input ->
                staged(input) { bitmap(ImageDecoder.createSource(it), side) }
            }
        } finally { connection.disconnect() }
    }

    private class TooLarge : Exception()

    @Suppress("DEPRECATION")
    private fun read(uri: Uri): JSONObject {
        val authority = uri.authority
        require(uri.scheme == "content" && !authority.isNullOrBlank())
        require(activity.packageManager.resolveContentProvider(authority, 0)?.packageName != activity.packageName)
        val resolver = activity.contentResolver
        val name = try {
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            }
        } catch (_: Exception) { null }
        return requireNotNull(resolver.openInputStream(uri)).use { input ->
            staged(input) { file -> upload(file, name) }
        }
    }

    private fun upload(file: File, name: String?): JSONObject {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        file.inputStream().use { BitmapFactory.decodeStream(it, null, bounds) }
        val extension = when (bounds.outMimeType) {
            "image/png" -> "png"
            "image/jpeg" -> "jpg"
            "image/gif" -> "gif"
            "image/webp" -> "webp"
            else -> {
                val image = bitmap(ImageDecoder.createSource(file), 2560, convert = true)
                try {
                    file.outputStream().use { require(image.compress(Bitmap.CompressFormat.JPEG, 92, it)) }
                } finally { image.recycle() }
                "jpg"
            }
        }
        if (file.length() > MAX_BYTES) throw TooLarge()
        val encoded = ByteArrayOutputStream((file.length().toInt() + 2) / 3 * 4)
        Base64.getEncoder().wrap(encoded).use { out ->
            file.inputStream().use { it.copyTo(out, 64 * 1024) }
        }
        return JSONObject().put("name", fileName(name, extension)).put("data", encoded.toString("US-ASCII"))
    }

    fun importImage(uri: Uri, done: (JSONObject?) -> Unit) {
        if (!alive) return
        try {
            imports.execute {
                var error = "Couldn’t open this photo. Try another image or pick it again."
                val image = try { read(uri) }
                catch (_: TooLarge) { error = "This photo exceeds the host’s image limit (about 48 MiB)."; null }
                catch (_: OutOfMemoryError) {
                    // The host can accept a larger photo than some phones can
                    // hold as a base64 draft alongside the active conversation.
                    trim()
                    error = "Not enough memory to attach this photo. Try a smaller image."
                    null
                }
                catch (_: Exception) { null }
                activity.runOnUiThread {
                    if (alive) {
                        if (image == null) message(error)
                        done(image)
                    }
                }
            }
        } catch (_: RejectedExecutionException) {
            message("Still importing photos. Try this one again shortly.")
            done(null)
        }
    }

    fun trim() { cache.evictAll() }

    override fun close() {
        closed = true
        previews.shutdownNow()
        imports.shutdownNow()
        waiting.clear()
        trim()
    }
}
