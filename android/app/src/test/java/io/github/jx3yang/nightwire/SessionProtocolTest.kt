package io.github.jx3yang.nightwire

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** Wire behavior has no UI, device, clock or network dependencies. */
class SessionProtocolTest {
    private val location = Location("linked:17")
    private val lead = JSONObject().put("id", location.id).put("agent", "codex")
    private val running = JSONObject().put("state", "Running").put("owned", true).put("steer", "turn-1")
    private val picture = JSONObject().put("name", "take.png").put("data", "AQID")

    private fun input(
        page: JSONObject, text: String = "go", images: JSONArray = JSONArray(), row: JSONObject = lead
    ) = buildInput(location, row, page, JSONObject(), text, "codex", "next-model", "high", images)

    private fun page(vararg keys: String, before: String = "", source: String = "provider") =
        JSONObject().put("messages", JSONArray().apply {
            keys.forEach { put(JSONObject().put("mid", it).put("text", it)) }
        }).put("before", before).put("source", source)

    private fun Timeline.ids() = buildList {
        page.getJSONArray("messages").eachObject { add(it.getString("mid")) }
    }

    @Test fun readPreservesOpaqueCursorAndKeepsProviderAndDiscordViewsDistinct() {
        val cursor = "previous/c2F2ZWQ==:#?older"
        val provider = location.read(archive = true, before = cursor)
        assertEquals(cursor, provider.getString("before"))
        assertTrue(provider.getBoolean("archive"))
        assertEquals("provider", provider.getString("source"))
        assertTrue(provider.getBoolean("timeline"))
        val discord = location.copy(discord = true)
        val read = discord.read(false)
        assertEquals("discord", read.getString("source"))
        assertFalse(read.has("timeline"))
        assertFalse(read.has("archive"))
        assertEquals(location.key, discord.key)
        assertNotEquals(Location("a", "bc").key, Location("ab", "c").key)
        assertFalse(Location("own:1").read(false).has("source"))
        assertThrows(IllegalArgumentException::class.java) { Location("new:codex").read(false) }
    }

    @Test fun folderCreationRequiresSupportAndAnExistingFolderAndKeepsAgentChoice() {
        val target = Location("new:codex", "Design")
        val row = JSONObject().put("id", target.id)
        val list = JSONObject()
        fun build() = buildInput(target, row, JSONObject(), list, "Make an icon", "claude",
            "", null, JSONArray())
        assertThrows(IllegalArgumentException::class.java) { build() }
        list.put("session_folders", 1).put("library", JSONObject().put("folders", JSONObject()))
        assertThrows(IllegalArgumentException::class.java) { build() }
        list.getJSONObject("library").getJSONObject("folders").put("Design", false)
        val created = build()
        assertEquals("new:claude", created.getString("id"))
        assertEquals("send", created.getString("op"))
        assertEquals("Design", created.getString("folder"))
        assertEquals("", created.getString("model"))
        assertFalse(created.has("effort"))
        val reset = buildInput(target.copy(folder = ""), row, JSONObject(), JSONObject(), "Hi",
            "codex", null, "", JSONArray())
        assertEquals("", reset.getString("effort"))
        assertFalse(reset.has("model"))
        assertFalse(reset.has("folder"))
    }

    @Test fun changedTurnSettingsDoNotLeakIntoSteersAndAnImageCanStandAlone() {
        val next = input(JSONObject())
        assertEquals("send", next.getString("op"))
        assertEquals("high", next.getString("effort"))
        assertEquals("next-model", next.getString("model"))
        assertFalse(next.has("steer"))
        val steering = input(running)
        assertEquals("steer", steering.getString("op"))
        assertEquals("turn-1", steering.getString("steer"))
        assertFalse(steering.has("model"))
        assertFalse(steering.has("effort"))
        val images = JSONArray().put(picture)
        assertEquals("send_images", input(JSONObject(), "", images).getString("op"))
        val image = input(running, "", images)
        assertEquals("steer_images", image.getString("op"))
        assertEquals("turn-1", image.getString("steer"))
        assertEquals("", image.getString("prompt"))
        assertEquals(1, image.getJSONArray("images").length())
        assertThrows(IllegalArgumentException::class.java) { input(running, "   ") }
    }

    @Test fun aMissingOrUnownedTokenNeverDowngradesAnActiveTurnToSend() {
        for (state in listOf("Running", "Working", "Queued", "Waiting", "Starting")) {
            val busy = JSONObject().put("state", state).put("steer", "stale")
            assertTrue(busy.working(lead))
            assertNull(busy.turnToken())
            assertThrows(IllegalArgumentException::class.java) { input(busy) }
        }
        assertThrows(IllegalArgumentException::class.java) { input(running.put("steer", JSONObject.NULL)) }
        assertThrows(IllegalArgumentException::class.java) {
            input(JSONObject(), row = lead.put("parent", "another"))
        }
        assertThrows(IllegalArgumentException::class.java) {
            input(JSONObject(), row = JSONObject().put("id", location.id).put("archive", true))
        }
        assertThrows(IllegalArgumentException::class.java) {
            input(JSONObject(), row = JSONObject().put("id", "linked:other"))
        }
    }

    @Test fun olderPagesCannotRollBackControlsAndRefreshReplacesOnlyTheOverlappingTail() {
        val history = Timeline()
        history.update(page("b", "c", before = "early").put("steer", "new")
            .put("owned", true).put("unread_version", 4))
        history.update(page("a", "b", before = "earliest").put("steer", "old")
            .put("unread_version", 1), older = true)
        assertEquals(listOf("a", "b", "c"), history.ids())
        assertEquals("new", history.page.turnToken())
        assertEquals(4, history.page.getLong("unread_version"))
        assertEquals("earliest", history.before)
        val latest = page("c", "d", before = "not-the-history-cursor")
        latest.getJSONArray("messages").getJSONObject(0).put("text", "tool finished")
        history.update(latest)
        assertEquals(listOf("a", "b", "c", "d"), history.ids())
        assertEquals("tool finished", history.page.getJSONArray("messages").getJSONObject(2).getString("text"))
        assertEquals("earliest", history.before)
        assertNull(history.page.turnToken())
        history.update(page("before-a", before = "earliest"), older = true)
        assertNull(history.before)
        assertEquals(listOf("before-a", "a", "b", "c", "d"), history.ids())
    }

    @Test fun aSourceSwitchOrFreshContextNeverSplicesInUnrelatedHistory() {
        val history = Timeline()
        history.update(page("new", before = "previous"))
        history.update(page("other", source = "discord"), older = true)
        assertEquals(listOf("new"), history.ids())
        history.update(page("older"), older = true)
        history.update(page("clear", "fresh", before = "saved"))
        assertEquals(listOf("clear", "fresh"), history.ids())
        assertEquals("saved", history.before)
        history.update(page("older"), older = true)
        history.update(page("fresh", source = "discord"))
        assertEquals(listOf("fresh"), history.ids())
        assertNull(history.before)
    }

    @Test fun uncertainRetriesPreserveTheExactRequestAndOnlyMatchTheOriginalAttachmentOrder() {
        val other = JSONObject().put("name", "another.png").put("data", "BAUG")
        val images = JSONArray().put(picture).put(other)
        val sent = Pending(input(running, "same", images).requestId())
        assertTrue(sent.id.matches(Regex("[a-f0-9]{32}")))
        val metadata = sent.metadata()
        assertEquals("steer_images", metadata.getString("op"))
        assertEquals("turn-1", metadata.getString("steer"))
        assertEquals(sent.id, metadata.getString("request_id"))
        assertFalse(metadata.has("prompt"))
        assertFalse(metadata.has("images"))
        assertTrue(sent.sameDraft("same", JSONArray(images.toString())))
        assertFalse(sent.sameDraft("edited", images))
        assertFalse(sent.sameDraft("same", JSONArray().put(other).put(picture)))
        assertFalse(sent.sameDraft("same", JSONArray().put(picture)))
        assertFalse(sent.sameDraft("same", JSONArray().put(JSONObject(picture.toString())
            .put("name", "renamed.png")).put(other)))
        assertNotEquals(sent.id, Pending(input(running).requestId()).id)
    }

    @Test fun failedOrAmbiguousResponsesPreserveTheDraftAndLinkedTitlesWin() {
        for (status in listOf("busy", "turn ended", "question ended", "images too large",
            "external", "unknown", "folder unavailable", "image failed")) {
            val response = JSONObject().put("status", status)
            assertFalse(response.received())
            assertTrue(!response.notice().isNullOrBlank())
        }
        for (status in listOf("accepted", "started", "duplicate", "answered", "steering", "cleared"))
            assertTrue(JSONObject().put("status", status).received())
        val list = JSONObject().put("sessions", JSONArray().put(lead))
            .put("library", JSONObject().put("titles", JSONObject().put("17", "Mobile")))
        assertEquals("Mobile", list.titleFor(requireNotNull(list.findSession(location.id))))
        assertNull(list.findSession("missing"))
        assertTrue(JSONObject().put("id", "child:17:a").isChild())
    }
}
