package io.github.jx3yang.nightwire

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LibraryTest {
    private val old = ChatEntry("linked:42", "Lab", "codex", "Idle", activity = 5)
    private val recent = ChatEntry("remote", "Tests", "claude", "Working", activity = 110)
    private val child = ChatEntry("child:42:1", "Build", "codex", "Subagent", old.id, 9, true)
    private val nested = ChatEntry("worker", "Exercise", "codex", "Subagent", child.id, 900, true)
    private val chats = listOf(recent, old, child, nested)
    private val book = LibraryBook(
        folders = listOf("Work", "", "Studio"),
        members = mapOf("42" to "Work", "unavailable" to "Work"),
        titles = mapOf("42" to "Diagnostics", "unavailable" to "Away"),
        order = mapOf("Work" to listOf("unavailable", "42")),
    )
    private val tree = LibraryModel(book, chats)

    @Test fun archiveHidesBranchFromLatestAndRestoresToDefault() {
        val archived = LibraryModel(tree.toggleArchive(old), chats)
        assertEquals("Archived", archived.book.folder(old))
        val open = setOf(old.id, child.id)
        fun visible(latest: Boolean) = archived.rows(latest, "", emptySet(), open)
            .filterIsInstance<LibraryRow.Chat>().map { it.entry.id }
        assertEquals(listOf(recent.id), visible(true))
        assertTrue(visible(false).containsAll(chats.map { it.id }))
        val restored = archived.toggleArchive(old)
        assertEquals("", restored.folder(old))
        assertEquals("Diagnostics", restored.title(old))
    }

    @Test fun wireRoundTripAndLegacyFolderOrder() {
        val wire = JSONObject(book.json().toString())
        assertEquals(book, LibraryBook.read(wire))
        assertFalse(wire.getJSONObject("folders").has(""))
        assertFalse(wire.getJSONObject("folders").getBoolean("Work"))
        wire.remove("folder_order")
        assertEquals(listOf("Studio", "Work", ""), LibraryBook.read(wire).folders)
        val model = LibraryModel.read(
            JSONObject().put("library", wire).put("sessions", JSONArray().put(
                JSONObject().put("id", old.id).put("name", old.name).put("parent", JSONObject.NULL)
                    .put("unread", true).put("activity_ms", 1798780000000L)
            ))
        )
        val entry = model.byId.getValue(old.id)
        assertTrue(entry.showUnread)
        assertEquals(1798780000000L, entry.activity)
        assertEquals("Diagnostics", model.book.title(entry))
    }

    @Test fun latestUsesNewestNestedActivityRegardlessOfIncomingOrder() {
        for (items in listOf(chats, chats.reversed())) {
            val rows = LibraryModel(book, items).rows(true, "", setOf("Work"), emptySet())
                .filterIsInstance<LibraryRow.Chat>()
            assertEquals(listOf(old, recent), rows.map { it.entry })
            assertEquals(2, rows.first().children)
        }
    }

    @Test fun onlyLeadUnreadPropagatesToFolderAndClearsEvenWhileFolded() {
        val folded = setOf("Work")
        val seen = tree.rows(false, "", folded, emptySet()).first() as LibraryRow.Header
        assertTrue(seen.folded)
        assertFalse(seen.unread)
        assertFalse(child.showUnread)
        assertFalse(child.copy(parent = "").showUnread)
        assertFalse(nested.showUnread)
        val model = LibraryModel(book, chats.map { if (it == old) it.copy(unread = true) else it })
        val unseen = model.rows(false, "", folded, emptySet()).first() as LibraryRow.Header
        assertTrue(unseen.unread)
        assertEquals(1, unseen.count)
    }

    @Test fun searchOpensNestedPathWithoutMutatingExpandedState() {
        val folded = mutableSetOf("Work")
        val open = mutableSetOf<String>()
        val filtered = tree.rows(false, "exERcise", folded, open).filterIsInstance<LibraryRow.Chat>()
        assertEquals(listOf(old, child, nested), filtered.map { it.entry })
        assertEquals(listOf(0, 1, 2), filtered.map { it.depth })
        assertEquals(setOf("Work"), folded)
        assertTrue(open.isEmpty())
        for (query in listOf("diag", "lab", "work")) {
            assertTrue(tree.rows(false, query, folded, open).any { it is LibraryRow.Chat && it.entry == old })
        }
    }

    @Test fun ignoresLaunchPlaceholdersAndBreaksCycles() {
        val circular = listOf(old.copy(parent = child.id), child, recent.copy(id = "new:codex"))
        val rows = LibraryModel(book, circular).rows(true, "", emptySet(), setOf(child.id, old.id))
        assertEquals(2, rows.size)
        assertTrue(rows.all { it is LibraryRow.Chat && it.depth == 0 })
    }

    @Test fun newRowsStayAheadOfManualOrderAndMovingPreservesUnloadedKeys() {
        val first = recent.copy(id = "newer")
        val model = LibraryModel(book.copy(members = book.members + ("newer" to "Work")), chats + first)
        assertEquals(listOf(first, old), model.groups["Work"])
        val moved = model.move(recent, "Work", old, after = true)
        assertEquals("Work", moved.folder(recent))
        assertEquals(listOf("newer", "unavailable", "42", "remote"), moved.order["Work"])
        assertEquals("Diagnostics", moved.title(old))
        assertEquals("Away", moved.titles["unavailable"])
        assertEquals(book, tree.move(child, "Studio"))
    }

    @Test fun movingBackToDefaultUsesBareLinkedKeyAndDoesNotChangeOriginal() {
        val moved = tree.move(old, "", recent)
        assertFalse(moved.members.containsKey("42"))
        assertEquals(listOf("42", "remote"), moved.order[""])
        assertEquals(listOf("unavailable"), moved.order["Work"])
        assertEquals("Work", book.folder(old))
        assertEquals("Lab", moved.label(old, "").title(old))
        assertEquals("Demo", moved.label(old, " Demo ").titles["42"])
    }

    @Test fun dragOffersOnlyFolderTargetsTemporarilyAndNeverSplitsAnExpandedBranch() {
        val branch = setOf(old.id, child.id)
        val headers = tree.rows(false, "", emptySet(), branch, foldersOnly = true)
        assertEquals(book.folders, headers.map { it.folder })
        assertTrue(headers.all { it is LibraryRow.Header && it.folded })
        val reordered = tree.drop(headers.first(), headers.last(), after = true)
        assertEquals(listOf("", "Studio", "Work"), reordered.folders)
        val visible = tree.rows(false, "", emptySet(), branch).filterIsInstance<LibraryRow.Chat>()
        assertEquals(listOf(old, child, nested, recent), visible.map { it.entry })
        val source = visible.last()
        val moved = tree.drop(source, visible[2], after = false)
        assertEquals(listOf("unavailable", "42", "remote"), moved.order["Work"])
        assertEquals(book, tree.drop(visible[1], headers.last(), after = false))
        assertEquals("Studio", tree.drop(source, headers.last(), after = false).folder(recent))
    }

    @Test fun renamingRemovingAndReorderingFoldersKeepsAllReferencesConsistent() {
        val made = book.withFolder("New")
        assertEquals(listOf("Work", "New", "", "Studio"), made.folders)
        val renamed = made.withFolder("Client", "Work")
        assertEquals("Client", renamed.folder(old))
        assertEquals(listOf("unavailable", "42"), renamed.order["Client"])
        assertFalse(renamed.order.containsKey("Work"))
        val reordered = renamed.moveFolder("", "Client", after = false)
        assertEquals(listOf("", "Client", "New", "Studio"), reordered.folders)
        val deleted = reordered.withoutFolder("Client")
        assertTrue(deleted.members.isEmpty())
        assertEquals(listOf("unavailable", "42"), deleted.order[""])
        assertEquals("Diagnostics", deleted.title(old))
        assertNotNull(book.folderError(null, "dEFault"))
        assertNotNull(book.folderError(null, "work"))
        assertNull(book.folderError("Work", "work"))
    }

    @Test fun countdownRoundsUpExpiresAndUsesSnapshotForPace() {
        assertEquals("1d 1m", QuotaTime.remaining(86460))
        assertEquals("1h", QuotaTime.remaining(3600))
        assertEquals("2m", QuotaTime.remaining(61))
        assertEquals("1m", QuotaTime.remaining(60))
        assertEquals("59s", QuotaTime.remaining(59))
        assertEquals("", QuotaTime.remaining(0))
        assertEquals(1L, QuotaTime.nextTick(60))
        assertEquals(60L, QuotaTime.nextTick(120))
        assertEquals(1L, QuotaTime.nextTick(121))
        assertNull(QuotaTime.weeklyTarget(300, 100, 1, 2))
        assertNull(QuotaTime.weeklyTarget(10080, 100, 1, 100))
        assertEquals(0.5, QuotaTime.weeklyTarget(10080, 302500, 100, 10000)!!, 1e-6)
        assertEquals("On pace", QuotaTime.pace(.5, 51.0))
        assertTrue(QuotaTime.pace(.5, 52.0).endsWith("under pace"))
        assertTrue(QuotaTime.pace(.5, 48.0).endsWith("over pace"))
    }
}
