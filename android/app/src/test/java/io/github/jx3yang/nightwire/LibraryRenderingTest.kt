package io.github.jx3yang.nightwire

import android.app.Activity
import android.graphics.Bitmap
import android.graphics.Canvas
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.ListView
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowDialog
import java.io.File
import java.time.Clock
import java.time.Instant
import java.time.ZoneOffset

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class LibraryRenderingTest {
    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    @Config(sdk = [35], qualifiers = "en-rUS-w390dp-h844dp-xhdpi")
    fun syntheticPhonePreviews() {
        val out = System.getProperty("nightwire.output") ?: return
        val k = Kit(RuntimeEnvironment.getApplication(), blue = false)
        fun capture(view: View, width: Int, filename: String) {
            view.layoutPhone(k, width, 844)
            view.viewTreeObserver.dispatchOnPreDraw()
            val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
            try {
                bitmap.eraseColor(k.bg)
                view.draw(Canvas(bitmap))
                File(out, filename).outputStream().use {
                    assertTrue(bitmap.compress(Bitmap.CompressFormat.PNG, 100, it))
                }
            } finally {
                bitmap.recycle()
            }
        }

        val clock = Clock.fixed(Instant.parse("2027-01-01T16:05:00Z"), ZoneOffset.UTC)
        val now = clock.instant().epochSecond
        fun window(label: String, minutes: Int, left: Int, seconds: Int) = JSONObject()
            .put("label", label).put("minutes", minutes).put("remaining", left).put("reset", now + seconds)
        val machine = "Studio PC"
        val home = HomeView(k, clock)
        home.render(JSONObject()
            .put("codex", JSONObject().put("at", now - 20).put("windows", JSONArray()
                .put(window("Weekly", 10080, 79, 543840))))
            .put("claude", JSONObject().put("at", now - 240).put("windows", JSONArray()
                .put(window("5h", 300, 44, 7800))
                .put(window("Weekly", 10080, 73, 298800))))
            .put("system", JSONObject("""{
                "client_cpu":0.24,"client_rss":54.4,"rust_cpu":0.15,"rust_rss":42.4,
                "launcher_cpu":0.01,"launcher_rss":4.1,"child_cpu":3.8,"child_rss":614.7,
                "discord":{"cpu":0.04,"rss":21.7},"host_used":12186,"host_total":32768,
                "gpu":0.4,"vram":13.4
            }""").put("at", now - 3)), machine)
        capture(home, 390, "phone-home.png")

        val book = LibraryBook(
            folders = listOf("Engineering", "Studio", ""),
            members = mapOf("42" to "Engineering", "app" to "Engineering", "voice" to "Studio", "art" to "Studio"),
        )
        val sessions = JSONArray()
        fun add(id: String, name: String, agent: String, state: String, parent: String? = null, unread: Boolean = false) {
            sessions.put(JSONObject().put("id", id).put("name", name).put("agent", agent)
                .put("state", state).put("parent", parent).put("unread", unread))
        }
        add("linked:42", "Nightwire", "codex", "Working")
        add("child:42:1", "Android client", "codex", "Working", "linked:42")
        add("child:42:2", "Review release notes", "claude", "Done", "linked:42")
        add("app", "Session routing", "claude", "Done", unread = true)
        add("voice", "Offline voice notes", "koji", "Idle")
        add("art", "Interface sketches", "claude", "Working")
        add("notes", "Notebook", "codex", "Idle")
        val drawer = LibraryView(k, Actions())
        drawer.render(JSONObject().put("sessions", sessions).put("library", book.json())
            .put("revision", 4).put("health", "2 active · 20.1 GiB RAM available"),
            "child:42:1", machine, true)
        capture(drawer, 350, "phone-library.png")
    }

    private fun View.descendants(): Sequence<View> = sequence {
        yield(this@descendants)
        if (this@descendants is ViewGroup) {
            for (i in 0 until childCount) {
                val child = getChildAt(i)
                if (child.visibility == View.VISIBLE) yieldAll(child.descendants())
            }
        }
    }

    private fun View.layoutPhone(k: Kit, width: Int = 344, height: Int = 760) {
        fun spec(dp: Int) = View.MeasureSpec.makeMeasureSpec(k.dp(dp), View.MeasureSpec.EXACTLY)
        measure(spec(width), spec(height))
        layout(0, 0, measuredWidth, measuredHeight)
    }

    private class Actions : LibraryView.Actions {
        var called = ""
        var saved = LibraryBook()
        override fun open(id: String) { called = "open $id" }
        override fun create(folder: String) { called = "create $folder" }
        override fun home() { called = "home" }
        override fun settings() { called = "settings" }
        override fun machines() { called = "machines" }
        override fun refresh() { called = "refresh" }
        override fun organize(revision: Long, library: JSONObject) {
            called = "organize $revision"
            saved = LibraryBook.read(library)
        }
    }

    @Test fun drawerRecyclesRowsOpensNestedSearchResultsAndCreatesInFolder() {
        val k = Kit(RuntimeEnvironment.getApplication(), blue = false)
        val actions = Actions()
        val drawer = LibraryView(k, actions)
        val chats = JSONArray()
        fun add(id: String, title: String, parent: String? = null) {
            chats.put(JSONObject().put("id", id).put("name", title).put("agent", "claude")
                .put("state", "Working").put("parent", parent).put("unread", parent != null))
        }
        add("linked:8", "Prototype")
        add("child:8:1", "Build test", "linked:8")
        repeat(500) { add("other-$it", "Imported $it") }
        val book = LibraryBook(listOf("Studio", ""), mapOf("8" to "Studio"))
        val response = JSONObject().put("sessions", chats).put("library", book.json()).put("revision", 7)
        drawer.render(response, "linked:8", "Desktop", true)
        drawer.layoutPhone(k)
        val list = drawer.descendants().filterIsInstance<ListView>().single()
        assertTrue(list.childCount in 3..24)
        assertEquals(503, list.count)
        assertFalse(list.descendants().any { it.contentDescription?.contains("Unread") == true })
        drawer.descendants().first { it.contentDescription == "New session" }.performClick()
        assertEquals("create ", actions.called)
        drawer.descendants().first { it.contentDescription == "Refresh sessions" }.performClick()
        assertEquals("refresh", actions.called)
        list.descendants().first { it.contentDescription == "New session in Studio" }.performClick()
        assertEquals("create Studio", actions.called)
        list.descendants().first { it.contentDescription == "Expand 1 subagent" }.performClick()
        drawer.layoutPhone(k)
        assertEquals(504, list.count)
        drawer.descendants().filterIsInstance<EditText>().single().setText("Build test")
        drawer.layoutPhone(k)
        assertEquals(3, list.count)
        list.getChildAt(2).performClick()
        assertEquals("open child:8:1", actions.called)
        assertTrue(drawer.descendants().filterIsInstance<EditText>().single().text.isEmpty())
        drawer.descendants().filterIsInstance<TextView>().first { it.text == "Latest" }.performClick()
        drawer.layoutPhone(k)
        assertEquals(502, list.count)
        list.getChildAt(0).performClick()
        assertEquals("open linked:8", actions.called)
    }

    @Test fun latestOpensTheCollapsedFolderAndMenusCommitBothKindsOfReorder() {
        val activity = Robolectric.buildActivity(Activity::class.java).setup()
        try {
            val k = Kit(activity.get(), false)
            val actions = Actions()
            val drawer = LibraryView(k, actions)
            val sessions = JSONArray()
                .put(JSONObject().put("id", "linked:42").put("name", "One").put("activity_ms", 3))
                .put(JSONObject().put("id", "two").put("name", "Two").put("activity_ms", 10))
            fun show(book: LibraryBook, revision: Int) {
                val data = JSONObject().put("sessions", sessions).put("revision", revision).put("library", book.json())
                drawer.render(data, null, "PC", true)
                drawer.layoutPhone(k, 282)
            }
            fun choice(label: String) {
                val sheet = ShadowDialog.getLatestDialog() as ChatSheet
                val option = sheet.body.descendants().filterIsInstance<TextView>().first { it.text == label }
                (option.parent as View).performClick()
                drawer.layoutPhone(k, 282)
            }
            show(LibraryBook(listOf("Studio", ""), mapOf("42" to "Studio", "two" to "Studio")), 6)
            val list = drawer.descendants().filterIsInstance<ListView>().single()
            list.getChildAt(0).performClick()
            assertEquals(2, list.adapter.count)
            drawer.descendants().filterIsInstance<TextView>().first { it.text == "Latest" }.performClick()
            drawer.layoutPhone(k, 282)
            assertTrue(list.getChildAt(0).contentDescription.startsWith("Two"))
            list.descendants().first { it.contentDescription == "Two options" }.performClick()
            val menu = ShadowDialog.getLatestDialog() as ChatSheet
            assertFalse(menu.body.descendants().filterIsInstance<TextView>().any { it.text == "Move up" })
            choice("Show in Folders")
            assertEquals(4, list.count)
            list.descendants().first { it.contentDescription == "Two options" }.performClick()
            choice("Move up")
            assertEquals("organize 6", actions.called)
            assertEquals(listOf("two", "42"), actions.saved.order["Studio"])
            show(actions.saved, 7)
            list.descendants().first { it.contentDescription == "Studio folder options" }.performClick()
            choice("Move down")
            assertEquals("organize 7", actions.called)
            assertEquals(listOf("", "Studio"), actions.saved.folders)
        } finally {
            activity.pause().stop().destroy()
        }
    }

    @Test fun landscapeKeyboardLeavesVisibleResultsAndSearchOpensTheMatch() {
        val k = Kit(RuntimeEnvironment.getApplication(), blue = false)
        val actions = Actions()
        val drawer = LibraryView(k, actions)
        val sessions = JSONArray()
            .put(JSONObject().put("id", "lead").put("name", "Studio"))
            .put(JSONObject().put("id", "nested").put("name", "Audio").put("parent", "lead"))
        drawer.render(JSONObject().put("sessions", sessions), null, "Studio", true)
        drawer.layoutPhone(k)
        val field = drawer.descendants().filterIsInstance<EditText>().single()
        field.requestFocus()
        field.setText("Audio")
        drawer.layoutPhone(k, 320, 184)
        assertTrue(drawer.descendants().filterIsInstance<ListView>().single().height >= k.dp(58))
        field.onEditorAction(android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH)
        assertEquals("open nested", actions.called)
    }

    @Test fun foldsSurviveRefreshAndSwitchingToNestedChatRevealsOnlyItsPath() {
        val k = Kit(RuntimeEnvironment.getApplication(), blue = false)
        val drawer = LibraryView(k, Actions())
        val title = "Long session names remain accessible even on narrow screens"
        val response = JSONObject().put("revision", 1).put("library", LibraryBook().json())
            .put("sessions", JSONArray()
                .put(JSONObject().put("id", "lead").put("agent", "codex").put("name", title))
                .put(JSONObject().put("id", "child:lead:1").put("name", "Build").put("parent", "lead")))
        fun show(id: String) {
            drawer.render(response, id, "Desktop", true)
            drawer.layoutPhone(k, 286)
        }
        show("lead")
        val list = drawer.descendants().filterIsInstance<ListView>().single()
        assertTrue(list.getChildAt(1).contentDescription.startsWith(title))
        assertEquals(2, list.descendants().filterIsInstance<TextView>().first { it.text == title }.maxLines)
        list.getChildAt(0).performClick()
        show("lead")
        assertEquals(1, list.count)
        show("child:lead:1")
        assertEquals(3, list.count)
        assertTrue(list.getChildAt(2).contentDescription.contains("Current session"))
    }

    @Test fun creditsShowCentsAndAgeAndDisappearWhenExpiredOrDisconnected() {
        val k = Kit(RuntimeEnvironment.getApplication(), blue = true)
        val home = HomeView(k)
        val now = System.currentTimeMillis() / 1000
        fun render(age: Long?): String {
            home.render(age?.let { JSONObject().put("openai_credits",
                JSONObject().put("cents", 105).put("at", now - it)) }, "Host")
            home.layoutPhone(k)
            return home.descendants().filterIsInstance<TextView>().joinToString { it.text.toString() }
        }
        assertTrue(render(60).contains("OpenAI API credits   \$1.05"))
        assertTrue(render(7300).contains("Stale"))
        assertFalse(render(86500).contains("OpenAI API credits"))
        render(60)
        assertFalse(render(null).contains("OpenAI API credits"))
    }

    @Test fun homeFiltersExpiredReadingsAndKeepsTheCurrentLimitAtPhoneAndTabletWidths() {
        val k = Kit(RuntimeEnvironment.getApplication(), blue = true)
        val home = HomeView(k)
        val now = System.currentTimeMillis() / 1000
        fun reading(left: Int, reset: Long) = JSONObject().put("label", "Weekly")
            .put("minutes", 10080).put("remaining", left).put("reset", reset)
        val windows = JSONArray().put(reading(55, now - 120)).put(reading(71, now + 5000))
        home.render(JSONObject()
            .put("codex", JSONObject().put("at", now - 3600).put("windows", windows))
            .put("system", JSONObject().put("at", now).put("host_total", 16384).put("host_used", 9216)),
            "Development")
        for (width in listOf(280, 320, 800)) {
            home.layoutPhone(k, width)
            val labels = home.descendants().filterIsInstance<TextView>().toList()
            assertTrue(labels.any { it.text == "71% left" && it.width > 0 })
            assertFalse(labels.any { it.text == "55% left" })
            assertTrue(labels.any { it.text.startsWith("Resets in ") && it.width > 0 })
            assertTrue(labels.any { it.text == "No current status line snapshot" })
            assertTrue(labels.any { it.text == "System RAM" })
            assertEquals(width == 280, labels.any { it.text.startsWith("CPU ") })
            assertNotNull(k.context.getDrawable(R.drawable.ic_nightwire))
        }
        home.render(null, "Development", "Disconnected")
        home.layoutPhone(k)
        assertFalse(home.descendants().filterIsInstance<TextView>().any { it.text == "71% left" })
        val embedded = HomeView(k, showHeader = false)
        embedded.render(JSONObject(), "Development", "Showing cached usage")
        embedded.layoutPhone(k)
        val labels = embedded.descendants().filterIsInstance<TextView>().map { it.text }.toList()
        assertFalse(labels.any { it == "Development" || it.contains("Connected") })
        assertTrue(labels.any { it == "Showing cached usage" })
    }
}
