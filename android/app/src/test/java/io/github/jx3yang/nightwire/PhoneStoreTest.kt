package io.github.jx3yang.nightwire

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import javax.crypto.KeyGenerator

/** Every case uses its own test key and private directory. Never touches real pairings or Keystore. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PhoneStoreTest {
    @get:Rule val temporary = TemporaryFolder()
    private val secret = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
    private val folder get() = File(temporary.root, "store")
    private fun store() = PhoneStore(folder) { secret }
    private val token = "abcd".repeat(16)
    private fun machine(name: String) = Machine.create(name, "https://$name.example.ts.net", token)
    private val pc = machine("workstation")
    private val laptop = machine("laptop")
    private val target = Location("linked:1")

    @Test fun encryptedChatPreviewsAreScopedBoundedAndForgettable() {
        val s = store()
        val page = JSONObject("""{"messages":[{"role":"You","text":"private example","questions":[1]}],"steer":"old","unread_version":9}""")
        s.savePreview(pc, target, chatPreview(page))
        assertFalse(folder.listFiles()!!.single().readText().contains("private example"))
        val restored = store().preview(pc, target)!!
        assertFalse(restored.has("steer") || restored.has("unread_version"))
        assertFalse(restored.getJSONArray("messages").getJSONObject(0).has("questions"))
        assertNull(s.preview(laptop, target))
        assertNull(s.preview(pc, target.copy(discord = true)))
        repeat(18) { s.savePreview(pc, Location("id$it"), restored) }
        assertEquals(16, folder.listFiles()!!.size)
        s.forget(pc)
        assertNull(s.preview(pc, Location("id17")))
    }

    private fun image(name: String, content: String = "c3ludGhldGljLXBob3Rv") =
        JSONObject().put("name", name).put("data", content)

    private fun pending(text: String, images: JSONArray): Pending = Pending(
        operation(if (images.length() == 0) "steer" else "steer_images", target.id)
            .put("prompt", text).put("images", images).put("steer", "original-turn").requestId()
    )

    private fun files() = folder.listFiles().orEmpty().filter { it.isFile }
    private fun blobs() = files().filter { it.name.count { c -> c == '.' } == 2 }

    @Test fun emptyStorageDoesNotProvisionAKeyAndProfileRestoresTheSelectedMachine() {
        var accesses = 0
        val storage = PhoneStore(folder) { accesses++; secret }
        assertNull(storage.profile().current)
        assertTrue(storage.load(pc, target).empty)
        assertEquals(0, accesses)
        val location = Location("new:claude", "Private draft", discord = true)
        storage.save(Profile(listOf(pc, laptop), laptop.id, blue = true, last = location))
        val restored = store().profile()
        assertEquals(2, restored.machines.size)
        assertEquals(laptop.id, restored.current?.id)
        assertEquals(laptop.origin, restored.current?.origin)
        assertEquals(location, restored.last)
        assertTrue(restored.blue)
        assertEquals(1, accesses)
        val raw = files().single().readBytes().toString(Charsets.ISO_8859_1)
        for (marker in listOf(token, laptop.name, laptop.origin, "Private draft")) {
            assertFalse(raw.contains(marker))
        }
        assertFalse(restored.toString().contains(token))
    }

    @Test fun buildReceiptsAreEncryptedAndBoundToThePairingAndOrigin() {
        val id = "f".repeat(32)
        val storage = store()
        val replaced = Machine.create("Other", laptop.origin, token, pc.id)
        assertNull(storage.loadBuild(pc))
        assertTrue(runCatching { storage.saveBuild(pc, "short") }.isFailure)
        storage.saveBuild(pc, id)
        assertFalse(files().single().readBytes().toString(Charsets.ISO_8859_1).contains(id))
        assertEquals(id, store().loadBuild(pc))
        assertNull(storage.loadBuild(replaced))
        assertNull(storage.loadBuild(laptop))
        storage.saveBuild(laptop, "b".repeat(32))
        storage.forget(pc)
        assertNull(storage.loadBuild(pc))
        assertEquals("b".repeat(32), storage.loadBuild(laptop))
        storage.saveBuild(laptop, null)
        assertTrue(files().isEmpty())
    }

    @Test fun textAndPicturesRoundTripWithoutPlaintextAndEditingDoesNotRewriteBlobs() {
        val storage = store()
        val images = JSONArray().put(image("first.png")).put(image("second.png"))
        storage.save(pc, target, Draft("Private caption 🍋", images))
        val original = blobs().single().readBytes()
        val draft = store().load(pc, target)
        assertEquals("Private caption 🍋", draft.text)
        assertEquals(2, draft.images.length())
        assertEquals("first.png", draft.images.getJSONObject(0).getString("name"))
        assertEquals("second.png", draft.images.getJSONObject(1).getString("name"))
        assertEquals(images.getJSONObject(0).getString("data"), draft.images.getJSONObject(1).getString("data"))
        for (file in files()) {
            val raw = file.readBytes().toString(Charsets.ISO_8859_1)
            for (marker in listOf("Private caption", "first.png", "c3ludGhldGljLXBob3Rv")) {
                assertFalse(raw.contains(marker))
                assertFalse(file.name.contains(marker))
            }
        }
        storage.save(pc, target, Draft("Edited caption", draft.images))
        assertEquals("Edited caption", store().load(pc, target).text)
        assertArrayEquals(original, blobs().single().readBytes())
        storage.save(pc, target, Draft("Text only"))
        assertTrue(blobs().isEmpty())
        assertEquals("Text only", store().load(pc, target).text)
        storage.save(pc, target, Draft())
        assertTrue(files().isEmpty())
    }

    @Test fun sameSessionOnTwoMachinesAndNewSessionsInDifferentFoldersRemainIndependent() {
        val storage = store()
        val design = Location("new:codex", "Design")
        val test = Location("new:codex", "Test")
        storage.save(pc, target, Draft("Desktop draft", JSONArray().put(image("pc.png"))))
        storage.save(laptop, target, Draft("Laptop draft", JSONArray().put(image("phone.png"))))
        storage.save(pc, design, Draft("One"))
        storage.save(pc, test, Draft("Two"))
        assertEquals("One", store().load(pc, design).text)
        assertEquals("Two", store().load(pc, test).text)
        assertEquals("Desktop draft", store().load(pc, target.copy(discord = true)).text)
        assertEquals("Laptop draft", store().load(laptop, target).text)
        storage.forget(pc)
        assertTrue(storage.load(pc, design).empty)
        assertTrue(storage.load(pc, test).empty)
        assertTrue(storage.load(pc, target).empty)
        assertTrue(files().none { it.name.startsWith(pc.id) })
        assertEquals("phone.png", store().load(laptop, target).images.getJSONObject(0).getString("name"))
    }

    @Test fun anUncertainImageOnlySteerRecoversItsExactTurnButAnEditedDraftIsNotARetry() {
        val storage = store()
        val photos = JSONArray().put(image("take.png"))
        val sent = pending("", photos)
        storage.save(pc, target, Draft("", photos, sent))
        val restored = store().load(pc, target)
        assertFalse(restored.empty)
        val retry = requireNotNull(restored.retry)
        assertEquals(sent.id, retry.id)
        assertEquals("steer_images", retry.body.getString("op"))
        assertEquals("original-turn", retry.body.getString("steer"))
        assertEquals(target.id, retry.body.getString("id"))
        assertTrue(retry.sameDraft("", photos))
        storage.save(pc, target, Draft("Edited", photos, retry))
        val edited = store().load(pc, target)
        assertEquals("Edited", edited.text)
        assertNull(edited.retry)
        storage.save(pc, target, Draft("", JSONArray().put(image("other.png")), retry))
        assertNull(store().load(pc, target).retry)
        val text = pending("a retry", JSONArray())
        storage.save(pc, target, Draft("a retry", JSONArray(), text))
        assertEquals(text.id, store().load(pc, target).retry?.id)
    }

    @Test fun acknowledgingOneSendOnlyRemovesThatTextPrefixAndOneCopyOfEachAttachment() {
        val sent = pending("first", JSONArray().put(image("a.png")))
        val after = Draft("firstnext", JSONArray().put(image("a.png")).put(image("a.png"))
            .put(image("b.png", "c2Vjb25k")), sent).without(sent)
        assertEquals("next", after.text)
        assertEquals(2, after.images.length())
        assertEquals("a.png", after.images.getJSONObject(0).getString("name"))
        assertEquals("b.png", after.images.getJSONObject(1).getString("name"))
        assertNull(after.retry)
        assertEquals("entirely different", Draft("entirely different").without(sent).text)
        assertTrue(Draft("first", JSONArray().put(image("a.png"))).without(sent).empty)
        val renamed = Draft("first", JSONArray().put(image("renamed.png"))).without(sent)
        assertEquals("renamed.png", renamed.images.getJSONObject(0).getString("name"))
    }
}
