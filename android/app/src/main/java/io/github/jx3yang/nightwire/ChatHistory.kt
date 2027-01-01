package io.github.jx3yang.nightwire

import org.json.JSONObject
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

internal data class Suggestion(val title: String, val options: List<String>)

internal data class ChatMessage(
    val key: String, val role: String, val text: String, val timestamp: String = "",
    val unix: Long = -1, val delivery: String = "", val kind: String = "",
    val shell: Boolean = false, val status: String = "", val duration: Long = -1,
    val exit: Int? = null, val images: List<String> = emptyList(),
    val questions: List<Suggestion> = emptyList(),
    val previews: List<JSONObject> = emptyList()
) {
    private companion object {
        val format = DateTimeFormatter.ofPattern("MMM d, HH:mm")
    }

    fun stamp(): String {
        if (delivery.isNotEmpty()) return delivery
        if (timestamp.isEmpty() && unix < 0) return ""
        return runCatching {
            val time = if (timestamp.isNotEmpty()) Instant.parse(timestamp) else Instant.ofEpochSecond(unix)
            format.format(time.atZone(ZoneId.systemDefault()))
        }.getOrDefault(timestamp)
    }

    fun result(): String = buildList {
        when (status) {
            "failed" -> add("Failed")
            "done" -> add("Done")
            "running" -> add("Running")
            "pending" -> add("Pending")
        }
        exit?.let { add("Exit $it") }
        if (duration >= 0) add(if (duration < 1000) "${duration}ms" else "${duration / 100 / 10.0}s")
    }.joinToString(" · ")
}

/** In-memory only. A request can finish before or after its transcript row arrives. */
internal class Outgoing(val request: String, val text: String, val photos: List<JSONObject>,
                        private var before: String?) {
    var delivery = "Sending…"
    fun bubble() = ChatMessage("sending:$request", "You", text, delivery = delivery, previews = photos)

    fun match(rows: List<ChatMessage>, start: Int): Int {
        val anchor = if (before == null) -1 else rows.indexOfLast { it.key == before }
        if (start > anchor + 1) before = rows[start - 1].key
        for (i in maxOf(start, anchor + 1) until rows.size) {
            val row = rows[i]
            if (row.role == "You" && row.text.trim() == text.trim() && row.images.size == photos.size) return i
        }
        return -1
    }
}

/** The activity keeps earlier pages. This adapter only adds typed rows and named follow-up echoes. */
internal class ChatHistory {
    var messages: List<ChatMessage> = emptyList()
        private set
    var earlier = false
        private set

    fun reset() {
        messages = emptyList()
        earlier = false
    }

    fun update(page: JSONObject, id: String, agent: String, outgoing: MutableList<Outgoing>? = null): Boolean {
        val before = page.chatString("before").isNotEmpty()
        val entries = page.optJSONArray("messages")
        val next = ArrayList<ChatMessage>(entries?.length() ?: 2)
        val ids = mutableSetOf<String>()
        fun append(row: JSONObject, delivery: String = "") {
            val kind = row.chatString("kind")
            val role = row.chatString("role")
            val content = ChatPictures.parse(row, id)
            if (content.caption.isEmpty() && content.keys.isEmpty() &&
                kind !in listOf("clear", "compaction", "tool")) return
            val key = row.chatString("mid").ifEmpty { "row-${next.size}" }
            if (!ids.add(key)) return
            val questions = if (role == "Codex") buildList {
                row.optJSONArray("questions").eachObject { item ->
                    val data = item.optJSONArray("options") ?: return@eachObject
                    val options = (0 until data.length()).mapNotNull { index ->
                        (data.opt(index) as? String)?.takeIf { it.isNotBlank() }
                    }
                    if (options.isNotEmpty()) add(Suggestion(item.chatString("title"), options))
                }
            } else emptyList()
            next += ChatMessage(key, role, content.caption, row.chatString("timestamp"),
                row.optLong("unix", -1), delivery, kind, row.optBoolean("shell"),
                row.chatString("status"), row.optLong("duration_ms", -1),
                (row.opt("exit") as? Number)?.toInt(), content.keys, questions)
        }
        if (entries != null) entries.eachObject { append(it) }
        else {
            for ((key, role) in listOf("prompt" to "You", "answer" to agent)) {
                val text = page.chatString(key)
                if (text.isNotEmpty()) append(JSONObject().put("role", role).put("text", text))
            }
        }
        // Repeated identical steers have different IDs. One receipt must never retire another.
        val receipts = page.optJSONArray("followups")
        var start = 0
        outgoing?.removeAll { item ->
            var named = false
            receipts.eachObject { receipt ->
                if (receipt.chatString("key") == item.request &&
                    (receipt.optJSONObject("draft") != null ||
                        receipt.chatString("transcript") in listOf("visible", "earlier"))) named = true
            }
            val index = item.match(next, start)
            if (index >= 0) start = index + 1
            named || index >= 0
        }
        for (i in (receipts?.length() ?: 0) - 1 downTo 0) {
            val receipt = receipts?.optJSONObject(i) ?: continue
            val draft = receipt.optJSONObject("draft") ?: continue
            if (!draft.chatString("mid").startsWith("sending:")) continue
            when (receipt.chatString("transcript")) {
                "visible", "earlier" -> continue
            }
            val delivery = when (receipt.chatString("state")) {
                "recorded" -> "Recorded"
                "rejected" -> "Not delivered"
                "unconfirmed" -> "Unconfirmed"
                "accepted" -> if (agent.equals("claude", true)) "Written to Claude" else "Accepted"
                else -> "Sending…"
            }
            append(draft, delivery)
        }
        outgoing?.forEach { item -> next += item.bubble() }
        if (next == messages && before == earlier) return false
        messages = next
        earlier = before
        return true
    }
}
