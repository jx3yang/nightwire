package io.github.jx3yang.nightwire

import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.Proxy
import java.net.URI
import java.net.URL
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import javax.net.ssl.HttpsURLConnection

/** A pairing always names a single HTTPS origin. The key never travels in a URL or Intent. */
internal class Machine private constructor(val name: String, val origin: String, val id: String, private val key: String) {
    fun authorize(c: HttpsURLConnection) = c.setRequestProperty("Authorization", "Bearer $key")
    fun encode(): JSONObject = JSONObject().put("id", id).put("name", name).put("origin", origin).put("key", key)
    override fun toString() = "Paired machine"

    companion object {
        private val label = Regex("[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")
        private val hex = Regex("[a-fA-F0-9]{64}")

        fun normalize(input: String): String {
            val url = URI(input.trim()).parseServerAuthority()
            val domain = requireNotNull(url.host).lowercase()
            val labels = domain.split('.')
            require(url.scheme.equals("https", true) && domain.length <= 253 && labels.size >= 4 &&
                labels.takeLast(2) == listOf("ts", "net") && labels.all(label::matches))
            require(url.rawUserInfo == null && url.rawQuery == null && url.rawFragment == null &&
                (url.rawPath == "" || url.rawPath == "/") && !url.rawAuthority.endsWith(":") &&
                (url.port == -1 || url.port in 1..65535))
            return "https://" + domain + if (url.port in listOf(-1, 443)) "" else ":" + url.port
        }

        fun create(name: String, origin: String, key: String, id: String = UUID.randomUUID().toString()): Machine {
            require(hex.matches(key.trim()))
            require(name.trim().length in 1..48 && name.none(Char::isISOControl))
            require(UUID.fromString(id).toString() == id)
            return Machine(name.trim(), normalize(origin), id, key.trim())
        }

        fun decode(o: JSONObject) = create(o.getString("name"), o.getString("origin"), o.getString("key"), o.getString("id"))
    }
}

internal fun interface Transport {
    fun request(body: JSONObject): JSONObject
}

internal class Rejected(val code: Int) : IOException()
internal class TooLarge : IOException()

/** The long poll has its own connection so it cannot queue a steer behind a pending event. */
internal class SessionTransport(private val machine: Machine) : Transport, AutoCloseable {
    private val active = ConcurrentHashMap.newKeySet<HttpsURLConnection>()
    @Volatile private var closed = false
    @Volatile private var poll: HttpsURLConnection? = null

    override fun request(body: JSONObject): JSONObject {
        val op = body.getString("op")
        val image = isPicture(op)
        val payload = JsonBody(body, if (image) IMAGE else MIB)
        val c = URL(machine.origin + path(op))
            .openConnection(Proxy.NO_PROXY) as HttpsURLConnection
        active.add(c)
        try {
            if (closed) throw IOException()
            if (op == "events") poll = c
            c.instanceFollowRedirects = false
            c.useCaches = false
            c.connectTimeout = if (op == "dictate") 3_000 else 8_000
            c.readTimeout = if (op == "dictate") 9_000 else if (image) 45_000 else if (op == "events") 25_000 else 20_000
            c.requestMethod = "POST"
            c.doOutput = true
            c.setFixedLengthStreamingMode(payload.size)
            c.setRequestProperty("Content-Type", "application/json")
            c.setRequestProperty("Accept", "application/json")
            machine.authorize(c)
            c.outputStream.buffered().use(payload::writeTo)
            if (c.responseCode != 200) throw Rejected(c.responseCode)
            val limit = if (op == "phone_accept") 1024 else if (image) IMAGE else 8 * MIB
            if (c.contentLengthLong > limit) throw TooLarge()
            return c.inputStream.use { JSONObject(readBounded(it, limit)) }
        } finally {
            if (poll === c) poll = null
            active.remove(c)
            c.disconnect()
        }
    }

    fun cancelPoll() { poll?.disconnect() }
    override fun close() {
        closed = true
        active.forEach { it.disconnect() }
    }

    companion object {
        private const val MIB = 1024 * 1024
        private const val IMAGE = 64 * MIB
        fun isPicture(op: String) = op == "picture" || op == "send_images" || op == "steer_images"
        fun path(op: String) = when {
            op == "phone_accept" -> "/v1/pair"
            isPicture(op) -> "/v1/pictures"
            else -> "/v1"
        }

        fun readBounded(stream: InputStream, limit: Int): String {
            val out = ByteArrayOutputStream()
            val buf = ByteArray(16 * 1024)
            while (true) {
                val count = stream.read(buf)
                if (count == -1) return out.toString("UTF-8")
                if (count > limit - out.size()) throw TooLarge()
                out.write(buf, 0, count)
            }
        }
    }
}

/** Compute the exact UTF-8 Content-Length without stringifying an entire
 * base64 image tray a second time. Each payload is already private immutable
 * encoded data prepared by PhoneImages. Reject a damaged draft before POST. */
internal class JsonBody(body: JSONObject, limit: Int) {
    private val prefix: ByteArray
    private val photos = ArrayList<Pair<ByteArray, String>>()
    val size: Int
    init {
        val images = body.optJSONArray("images")
        val small = if (images == null) body else JSONObject().apply {
            body.keys().forEach { if (it != "images") put(it, body.get(it)) }
        }
        if (images == null) {
            prefix = small.toString().toByteArray()
            if (prefix.size > limit) throw TooLarge()
            size = prefix.size
        } else {
            prefix = (small.toString().dropLast(1) + ",\"images\":[").toByteArray()
            var total = prefix.size.toLong() + 2
            for (i in 0 until images.length()) {
                val entry = images.getJSONObject(i)
                val data = entry.getString("data")
                val name = JSONObject.quote(entry.getString("name"))
                val part = ((if (i > 0) "," else "") + "{\"name\":$name,\"data\":\"").toByteArray()
                total += part.size.toLong() + data.length + 2
                if (total > limit) throw TooLarge()
                require(data.isNotEmpty() && data.length % 4 == 0 &&
                    data.all { it in 'A'..'Z' || it in 'a'..'z' || it in '0'..'9' || it in "+/=" })
                photos.add(part to data)
            }
            require(photos.isNotEmpty())
            size = total.toInt()
        }
    }
    fun writeTo(stream: OutputStream) {
        stream.write(prefix)
        if (photos.isEmpty()) return
        val bytes = ByteArray(32 * 1024)
        for ((head, body) in photos) {
            stream.write(head)
            var start = 0
            while (start < body.length) {
                val count = minOf(bytes.size, body.length - start)
                for (p in 0 until count) bytes[p] = body[start + p].code.toByte()
                stream.write(bytes, 0, count)
                start += count
            }
            stream.write('"'.code)
            stream.write('}'.code)
        }
        stream.write(']'.code)
        stream.write('}'.code)
    }
}
