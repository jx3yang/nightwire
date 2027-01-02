package io.github.jx3yang.nightwire

import org.json.JSONArray
import org.json.JSONObject

internal fun folderLabel(name: String) = name.ifEmpty { "Default" }

internal data class ChatEntry(
    val id: String,
    val name: String,
    val agent: String,
    val state: String,
    val parent: String = "",
    val activity: Long = 0L,
    val unread: Boolean = false,
) {
    // A linked thread travels over /v1 with a prefix, but the desktop stores its bare key.
    val key = id.removePrefix("linked:")
    val isLead get() = parent.isEmpty() && !id.startsWith("child:")
    val showUnread get() = isLead && unread
}

private fun JSONArray?.strings() =
    if (this == null) emptyList() else List(length()) { getString(it) }

private fun JSONObject?.strings(): Map<String, String> =
    if (this == null) emptyMap() else keys().asSequence().associateWith { getString(it) }

/** Immutable edits preserve titles, members and order for sessions that are absent from list. */
internal data class LibraryBook(
    val folders: List<String> = listOf(""),
    val members: Map<String, String> = emptyMap(),
    val titles: Map<String, String> = emptyMap(),
    val order: Map<String, List<String>> = emptyMap(),
) {
    fun folder(entry: ChatEntry) = members[entry.key].orEmpty()
    fun title(entry: ChatEntry) = titles[entry.key] ?: entry.name
    fun label(entry: ChatEntry, value: String) = copy(
        titles = if (value.isBlank()) titles - entry.key else titles + (entry.key to value.trim())
    )

    fun folderError(old: String?, name: String): String? = when {
        name.isBlank() -> "Enter a folder name."
        name.any { it.isISOControl() } -> "Use a single line without control characters."
        name.equals("Default", true) -> "Default already exists."
        folders.any { it != old && it.equals(name, true) } -> "That name is already in use."
        else -> null
    }

    fun withFolder(name: String, old: String? = null): LibraryBook {
        require(old == null || old.isNotEmpty() && old in folders)
        require(folderError(old, name) == null)
        if (old == null) {
            return copy(folders = folders.toMutableList().apply { add(indexOf(""), name) })
        }
        return copy(
            folders = folders.map { if (it == old) name else it },
            members = members.mapValues { if (it.value == old) name else it.value },
            order = order.mapKeys { if (it.key == old) name else it.key },
        )
    }

    fun withoutFolder(name: String): LibraryBook {
        require(name.isNotEmpty() && name in folders)
        val moved = order[""].orEmpty() + order[name].orEmpty()
        return copy(
            folders = folders - name,
            members = members.filterValues { it != name },
            order = (order - name) + ("" to moved),
        )
    }

    fun moveFolder(name: String, target: String, after: Boolean): LibraryBook {
        if (name == target || name !in folders || target !in folders) return this
        val list = (folders - name).toMutableList()
        list.add(list.indexOf(target) + (if (after) 1 else 0), name)
        return copy(folders = list)
    }

    fun json(): JSONObject = JSONObject()
        .put("folders", JSONObject(folders.filter(String::isNotEmpty).associateWith { false }))
        .put("folder_order", JSONArray(folders))
        .put("members", JSONObject(members))
        .put("titles", JSONObject(titles))
        .put("order", JSONObject().also { out ->
            order.forEach { (name, keys) -> out.put(name, JSONArray(keys)) }
        })

    companion object {
        fun read(book: JSONObject?): LibraryBook {
            if (book == null) return LibraryBook()
            val known = book.optJSONObject("folders")?.keys()?.asSequence()?.toSortedSet().orEmpty()
            val folders = book.optJSONArray("folder_order").strings()
                .filter { it.isEmpty() || it in known }.distinct().toMutableList()
            if ("" !in folders) folders.add("")
            folders.addAll(folders.indexOf(""), known - folders.toSet())
            val order = book.optJSONObject("order")
            return LibraryBook(
                folders, book.optJSONObject("members").strings(), book.optJSONObject("titles").strings(),
                order?.keys()?.asSequence()?.associateWith { order.optJSONArray(it).strings() }.orEmpty(),
            )
        }
    }
}

internal sealed interface LibraryRow {
    val folder: String

    data class Header(
        override val folder: String, val count: Int, val unread: Boolean, val folded: Boolean,
    ) : LibraryRow

    data class Chat(
        override val folder: String, val entry: ChatEntry, val depth: Int, val guides: Long,
        val last: Boolean, val children: Int, val expanded: Boolean,
    ) : LibraryRow
}

internal class LibraryModel(val book: LibraryBook, entries: List<ChatEntry>) {
    val byId = entries.asSequence().filterNot { it.id.isBlank() || it.id.startsWith("new:") }
        .associateBy { it.id }
    private val children = mutableMapOf<String, MutableList<ChatEntry>>()
    private val ancestors = mutableMapOf<String, List<ChatEntry>>()
    private val activity = mutableMapOf<String, Long>()
    private val counts = mutableMapOf<String, Int>()
    private val roots = mutableListOf<ChatEntry>()
    val groups: Map<String, List<ChatEntry>>

    init {
        for (entry in byId.values) {
            activity[entry.id] = maxOf(activity[entry.id] ?: 0, entry.activity)
            var next = byId[entry.parent]
            if (next == null) {
                roots += entry
                continue
            }
            val chain = mutableListOf<ChatEntry>()
            while (next != null) {
                if (next == entry || next in chain || chain.size >= 63) {
                    chain.clear()
                    break
                }
                chain.add(next)
                next = byId[next.parent]
            }
            ancestors[entry.id] = chain
            if (chain.isEmpty()) roots += entry
            else children.getOrPut(entry.parent, ::mutableListOf).add(entry)
            for (parent in chain) {
                counts[parent.id] = (counts[parent.id] ?: 0) + 1
                activity[parent.id] = maxOf(activity[parent.id] ?: 0, entry.activity)
            }
        }
        val rank = mutableMapOf<String, Int>()
        book.order.values.forEach { keys -> keys.forEachIndexed { i, key -> rank[key] = i + 1 } }
        val ordered = if (rank.isEmpty()) roots else roots.sortedBy { rank[it.key] ?: 0 }
        groups = ordered.groupBy(book::folder)
    }

    fun move(
        entry: ChatEntry, to: String, anchor: ChatEntry? = null, after: Boolean = false,
    ): LibraryBook {
        if (byId[entry.id]?.isLead != true || to !in book.folders || entry.key == anchor?.key) return book
        val key = entry.key
        val from = book.folder(entry)
        val order = book.order.toMutableMap()
        order[from] = order[from].orEmpty() - key
        val arranged = order[to].orEmpty()
        // The host lists newly discovered sessions before manually ordered ones.
        val known = arranged.toHashSet()
        val dest = groups[to].orEmpty().map { it.key }.filterTo(mutableListOf()) {
            it != key && it !in known
        }
        dest.addAll(arranged)
        val index = if (anchor == null) 0 else dest.indexOf(anchor.key)
        if (index < 0) return book
        dest.add(index + if (anchor != null && after) 1 else 0, key)
        return book.copy(
            members = if (to.isEmpty()) book.members - key else book.members + (key to to),
            order = order + (to to dest),
        )
    }

    fun toggleArchive(entry: ChatEntry): LibraryBook {
        if (!entry.isLead) return book
        if (book.folder(entry).equals("Archived", true)) return move(entry, "")
        val existing = book.folders.firstOrNull { it.equals("Archived", true) }
        if (existing != null) return move(entry, existing)
        return LibraryModel(book.withFolder("Archived"), byId.values.toList()).move(entry, "Archived")
    }

    fun parents(entry: ChatEntry) = ancestors[entry.id].orEmpty()

    /** A branch moves as a unit. Dropping on a child places the lead after the entire branch. */
    fun drop(source: LibraryRow, target: LibraryRow, after: Boolean): LibraryBook {
        if (source is LibraryRow.Header) return book.moveFolder(source.folder, target.folder, after)
        val entry = (source as LibraryRow.Chat).entry
        val anchor = (target as? LibraryRow.Chat)?.entry ?: return move(entry, target.folder)
        val lead = parents(anchor).lastOrNull() ?: anchor
        return move(entry, target.folder, lead, after || lead.id != anchor.id)
    }

    fun matches(entry: ChatEntry, search: String) =
        book.title(entry).contains(search, true) || entry.name.contains(search, true)
            || entry.agent.contains(search, true) || entry.state.contains(search, true)
            || (entry.isLead && folderLabel(book.folder(entry)).contains(search, true))

    fun rows(
        latest: Boolean, query: String, folded: Set<String>, expanded: Set<String>, foldersOnly: Boolean = false,
    ): List<LibraryRow> {
        val search = query.trim()
        val found = if (search.isEmpty()) null else buildSet<String> {
            for (entry in byId.values) {
                if (matches(entry, search)) {
                    add(entry.id)
                    parents(entry).forEach { add(it.id) }
                }
            }
        }
        fun matches(entry: ChatEntry) = found == null || entry.id in found
        val rows = mutableListOf<LibraryRow>()
        fun show(entry: ChatEntry, folder: String, depth: Int = 0, guides: Long = 0, last: Boolean = true) {
            val open = found != null || entry.id in expanded
            rows.add(LibraryRow.Chat(folder, entry, depth, guides, last, counts[entry.id] ?: 0, open))
            if (!open) return
            val down = if (last) guides else guides or (1L shl depth)
            val branch = children[entry.id]?.filter(::matches) ?: return
            branch.forEachIndexed { i, child -> show(child, folder, depth + 1, down, i == branch.lastIndex) }
        }
        if (latest) {
            roots.filter { matches(it) && !book.folder(it).equals("Archived", true) }.sortedByDescending { activity[it.id] }
                .forEach { show(it, book.folder(it)) }
        } else for (folder in book.folders) {
            val leads = groups[folder].orEmpty().filter(::matches)
            if (found != null && leads.isEmpty() && !folderLabel(folder).contains(search, true)) continue
            val closed = foldersOnly || found == null && folder in folded
            rows.add(LibraryRow.Header(folder, leads.size, leads.any { it.showUnread }, closed))
            if (!closed) leads.forEach { show(it, folder) }
        }
        return rows
    }

    companion object {
        fun read(list: JSONObject?) = LibraryModel(LibraryBook.read(list?.optJSONObject("library")), buildList {
            list?.optJSONArray("sessions").eachObject { row ->
                add(ChatEntry(
                    row.chatString("id"), row.chatString("name"), row.chatString("agent"),
                    row.chatString("state"), row.chatString("parent"), row.optLong("activity_ms"),
                    row.optBoolean("unread"),
                ))
            }
        })
    }
}
