package io.github.jx3yang.nightwire

import org.json.JSONArray
import org.json.JSONObject

/** A null override means preserve the host setting. An empty string resets it. */
internal class ChatChoices {
    data class Pending(val agent: String, val model: String? = null, val effort: String? = null)

    private val drafts = mutableMapOf<String, Pending>()
    private var key = ""
    private var catalog = JSONObject()
    private var assigned = "codex"
    private var savedModel = ""
    private var savedEffort = ""
    private var fresh = false

    val pending get() = drafts[key] ?: Pending(assigned)
    val agent get() = pending.agent
    private val menu get() = catalog.optJSONObject(agent)
    val model get() = pending.model ?: savedModel
    val effort get() = pending.effort ?: savedEffort
    val defaultModel get() = menu.chatString("default_model").clean()
    val modelName get() = model.ifEmpty { defaultModel }
    val defaultEffort: String
        get() {
            val value = if (modelName == defaultModel) menu.chatString("default_effort")
            else menu?.optJSONObject("defaults").chatString(modelName)
            return value.clean().takeIf { levels == null || it in levels.strings() }.orEmpty()
        }
    private val levels get() = menu?.optJSONObject("by_model")?.optJSONArray(modelName)
        ?: menu?.optJSONArray("efforts")

    private fun String.clean() = if (this == "default") "" else this

    private fun JSONArray?.strings(): List<String> = buildList {
        val values = this@strings ?: return@buildList
        for (i in 0 until values.length()) {
            val s = (values.opt(i) as? String)?.clean() ?: continue
            if (s.isNotEmpty() && s !in this) add(s)
        }
    }

    private fun options(selected: String, source: JSONArray?) =
        (listOf("") + source.strings() + selected).distinct()

    val models get() = options(model, menu?.optJSONArray("models"))
    val efforts get() = options(effort, levels)

    fun bind(identity: String, catalog: JSONObject?, session: JSONObject, provider: String, new: Boolean) {
        key = identity
        this.catalog = catalog ?: JSONObject()
        fresh = new
        assigned = provider
        savedModel = if (new) "" else session.chatString("model").clean()
        savedEffort = if (new) "" else session.chatString("effort").clean()
        if (!new && agent != assigned) drafts.remove(key)
        val d = drafts[key] ?: return
        commit(d)
        if (pending.model != null) reconcile()
    }

    fun pickAgent(value: String) {
        if (fresh && agent != value) commit(Pending(value))
    }

    fun pickModel(value: String) {
        if (model == value) return
        commit(pending.copy(model = value))
        reconcile()
    }

    fun pickEffort(value: String) = commit(pending.copy(effort = value))

    private fun reconcile() {
        if (effort.isNotEmpty() && levels != null && effort !in levels.strings()) pickEffort("")
    }

    private fun commit(next: Pending) {
        val changed = next.copy(model = next.model?.takeIf { it != savedModel },
            effort = next.effort?.takeIf { it != savedEffort })
        if (changed == Pending(assigned)) drafts.remove(key) else drafts[key] = changed
    }

    fun sent(sent: Pending) {
        if (sent == pending) drafts.remove(key)
    }
}
