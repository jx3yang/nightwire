package io.github.jx3yang.nightwire

import org.json.JSONArray
import org.json.JSONObject
import java.security.MessageDigest
import java.util.UUID

internal fun operation(name: String, session: String? = null): JSONObject =
    JSONObject().put("op", name).also { if (session != null) it.put("id", session) }

internal fun JSONObject.isChild() = chatString("id").startsWith("child:") || opt("parent") is String

internal fun JSONObject.findSession(id: String): JSONObject? {
    optJSONArray("sessions").eachObject { if (it.chatString("id") == id) return it }
    return null
}

internal fun JSONObject.titleFor(row: JSONObject): String {
    val key = row.chatString("id").removePrefix("linked:")
    return optJSONObject("library")?.optJSONObject("titles").chatString(key).ifBlank {
        row.chatString("name").ifBlank { "Session" }
    }
}

internal fun JSONObject.turnToken(): String? =
    chatString("steer").takeIf { optBoolean("owned") && it.isNotEmpty() }

internal fun JSONObject.working(row: JSONObject): Boolean = optBoolean("owned") ||
    chatString("state").ifBlank { row.chatString("state") } in
    listOf("Running", "Working", "Queued", "Waiting", "Starting")

internal data class Location(val id: String, val folder: String = "", val discord: Boolean = false) {
    val new get() = id.startsWith("new:")
    val key get() = "${id.length}:$id$folder"
    fun read(archive: Boolean, before: String? = null): JSONObject {
        require(!new && id.isNotEmpty())
        return operation("read", id).apply {
            if (archive) put("archive", true)
            if (before != null) put("before", before)
            if (id.startsWith("linked:")) put("source", if (discord) "discord" else "provider")
            if (!discord) put("timeline", true)
        }
    }
}

/** Page cursors are opaque and local to each source. A fresh page replaces the
 * tail, including edited tool results. Preserve the scrollback already fetched
 * when it overlaps. Never splice unrelated transcripts across a context clear. */
internal class Timeline {
    var page = JSONObject()
        private set
    val before get() = page.chatString("before").ifEmpty { null }
    private var paged = false

    fun update(result: JSONObject, older: Boolean = false) {
        val current = page.optJSONArray("messages")
        val next = result.optJSONArray("messages")
        if (older && next == null) return
        if (current == null || next == null || (!older && !paged) ||
            result.chatString("source") != page.chatString("source")) {
            if (!older) { page = result; paged = false }
            return
        }
        val previous = if (older) next else current
        val later = if (older) current else next
        val ids = HashSet<String>()
        later.eachObject { val mid = it.chatString("mid"); if (mid.isNotEmpty()) ids.add(mid) }
        val all = JSONArray()
        var joined = false
        for (i in 0 until previous.length()) {
            val m = previous.optJSONObject(i) ?: continue
            if (m.chatString("mid") in ids) { joined = true; break }
            all.put(m)
        }
        if (!older && !joined) { page = result; paged = false; return }
        later.eachObject { all.put(it) }
        val firstPage = if (older) result else page
        val latest = if (older) page else result
        page = JSONObject().apply {
            latest.keys().forEach { key -> if (key != "before" && key != "messages") put(key, latest.get(key)) }
            put("messages", all)
            if (firstPage.chatString("before").isNotEmpty() &&
                (!older || firstPage.chatString("before") != latest.chatString("before")))
                put("before", firstPage.chatString("before"))
        }
        paged = true
    }
}

internal fun JSONObject.requestId() = put("request_id", UUID.randomUUID().toString().replace("-", ""))
internal fun JSONObject.received() = when (chatString("status")) {
    "accepted", "started", "steering", "queued", "held", "duplicate", "cleared", "answered",
    "stop requested", "stopped", "stopping", "queue cleared" -> true
    else -> false
}
internal fun JSONObject.notice(): String? = when (chatString("status")) {
    "accepted", "started" -> null
    "steering" -> "Sent to the active turn. Watch the receipt for confirmation."
    "answered" -> "Answer sent"
    "queued" -> "Queued for the next turn"
    "held" -> "Saved for review in the Discord queue"
    "duplicate" -> "Already received"
    "cleared" -> "Context cleared. Your history is still available."
    "stop requested", "stopped", "stopping", "queue cleared" -> "Stop requested"
    "turn ended" -> "That turn ended. Review your draft before starting another."
    "question ended" -> "That question has already closed."
    "folder unavailable" -> "This folder has changed. Choose another folder."
    "images unsupported" -> "Update this host to send photos."
    "images too large" -> "Send the photos in smaller groups."
    "image failed" -> "Couldn’t prepare the photos. Your draft is saved."
    "busy" -> "Session is busy. Your draft is still here."
    "external" -> "The terminal owns this session. Close it there to resume."
    else -> "Request unconfirmed. Check the chat before retrying."
}

internal fun buildInput(
    location: Location, row: JSONObject, page: JSONObject, list: JSONObject,
    text: String, agent: String, model: String?, effort: String?, images: JSONArray
): JSONObject {
    require(!row.isChild() && !row.optBoolean("archive") && row.chatString("id") == location.id)
    require(text.isNotBlank() || images.length() > 0)
    val token = page.turnToken()
    require(!page.working(row) || token != null || (row.optBoolean("linked") && !location.id.startsWith("linked:")))
    require(!location.new || agent in setOf("codex", "claude", "koji"))
    val action = if (token != null) "steer" else "send"
    val op = if (images.length() > 0) "${action}_images" else action
    val id = if (location.new) "new:$agent" else location.id
    return operation(op, id).put("prompt", text).apply {
        if (token != null) put("steer", token)
        else {
            if (model != null) put("model", model)
            if (effort != null) put("effort", effort)
        }
        if (images.length() > 0) put("images", images)
        if (location.new && location.folder.isNotEmpty()) {
            require(list.optInt("session_folders") == 1 &&
                list.optJSONObject("library")?.optJSONObject("folders")?.has(location.folder) == true)
            put("folder", location.folder)
        }
    }
}

/** A lost acknowledgement must not turn a retry into another turn. Retain
 * the exact operation and turn token, even after a fresh read or reconnect. */
internal class Pending(val body: JSONObject) {
    val id get() = body.getString("request_id")
    fun sameDraft(text: String, images: JSONArray): Boolean {
        if (body.chatString("prompt") != text) return false
        val sent = body.optJSONArray("images")
        if ((sent?.length() ?: 0) != images.length()) return false
        for (i in 0 until images.length()) {
            val a = sent?.optJSONObject(i)
            val b = images.optJSONObject(i)
            if (a.chatString("name") != b.chatString("name") || a.chatString("data") != b.chatString("data")) return false
        }
        return true
    }

    fun metadata() = JSONObject().apply {
        body.keys().forEach { if (it != "prompt" && it != "images") put(it, body.get(it)) }
    }
}

internal fun digestId(text: String): String = MessageDigest.getInstance("SHA-256")
    .digest(text.toByteArray()).joinToString("") { (it.toInt() and 255).toString(16).padStart(2, '0') }
