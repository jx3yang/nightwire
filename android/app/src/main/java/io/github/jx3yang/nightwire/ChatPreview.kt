package io.github.jx3yang.nightwire

import org.json.JSONArray
import org.json.JSONObject

private val fields = listOf("mid", "role", "text", "timestamp", "unix")

internal fun samePreview(a: JSONObject, b: JSONObject): Boolean {
    val left = a.getJSONArray("messages")
    val right = b.getJSONArray("messages")
    return left.length() == right.length() && (0 until left.length()).all { i ->
        val x = left.getJSONObject(i)
        val y = right.getJSONObject(i)
        fields.all { x.opt(it) == y.opt(it) }
    }
}

/** Only recent display text. Never replay questions, tool actions, receipt IDs or read cursors. */
internal fun chatPreview(page: JSONObject): JSONObject? {
    val messages = page.optJSONArray("messages") ?: return null
    val tail = ArrayList<JSONObject>()
    var budget = 32_768
    for (i in messages.length() - 1 downTo maxOf(0, messages.length() - 32)) {
        val row = messages.optJSONObject(i) ?: continue
        val text = row.chatString("text")
        if (row.chatString("kind") == "clear") break
        if (text.isEmpty() || row.chatString("kind") == "tool") continue
        if (text.length > budget) break
        budget -= text.length
        tail.add(JSONObject().apply {
            for (key in fields) {
                val value = row.opt(key)
                if (value is Number || value is String && (key == "text" || value.length <= 256)) put(key, value)
            }
        })
    }
    if (tail.isEmpty()) return null
    return JSONObject().put("preview", true).put("messages", JSONArray().apply { tail.asReversed().forEach { put(it) } })
}
