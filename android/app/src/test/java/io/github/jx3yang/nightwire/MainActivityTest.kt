package io.github.jx3yang.nightwire

import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Looper
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowDialog
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import javax.crypto.KeyGenerator

/** End-to-end Activity and actual encrypted draft storage, with an isolated
 * HTTP boundary. Nothing in this suite can read or contact a real pairing. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], qualifiers = "en-rUS-w390dp-h844dp-xhdpi")
class MainActivityTest {
    class Demo : MainActivity() {
        val log = CopyOnWriteArrayList<JSONObject>()
        val release = CountDownLatch(1)
        val poll = CountDownLatch(1)
        @Volatile var block = false
        @Volatile var loseResponse = false
        @Volatile var autoResume = false
        val root by lazy { File(noBackupFilesDir, "demo") }
        val key by lazy { KeyGenerator.getInstance("AES").apply { init(256) }.generateKey() }
        override fun storage() = PhoneStore(root) { key }
        override fun connect(machine: Machine) = Transport { body ->
            check(Looper.myLooper() != Looper.getMainLooper())
            log.add(body)
            when (body.getString("op")) {
                "phone_accept" -> JSONObject().put("paired", true)
                "list" -> JSONObject("""{"home":1,"pictures":1,"desktop_access":"full","session_folders":1,"cursor":5,
                    "library":{"folders":{"Labs":false}},"revision":2,
                    "catalog":{"claude":{"models":["claude-opus-4-6"],"default_model":"claude-opus-4-6",
                    "default_effort":"high","efforts":["low","medium","high"]}},
                    "sessions":[{"id":"a","name":"Android release","agent":"claude","state":"Running"},
                    {"id":"b","name":"Testing","agent":"codex","state":"Done"},
                    {"id":"new:codex","agent":"codex","state":"New"}]}""")
                "events" -> {
                    poll.await(8, TimeUnit.SECONDS)
                    JSONObject("""{"cursor":5,"events":[]}""")
                }
                "autoresume" -> {
                    autoResume = body.getBoolean("enabled")
                    JSONObject().put("status", "saved").put("autoresume", JSONObject().put("enabled", autoResume))
                }
                "read" -> if (body.chatString("id") == "a")
                    JSONObject("""{"state":"Running","owned":true,"steer":"turn-a","progress":"Checking the build…",
                        "context":{"percent":34,"window":200000,"used":68000,"compact_at":178000},
                        "messages":[{"mid":"u","role":"You","text":"Can we update directly from the phone?"},
                        {"mid":"a","role":"Claude","text":"The signed build is ready. I’m testing the **install** action and checking that it keeps your drafts."}]}""")
                        .put("autoresume", JSONObject().put("enabled", autoResume))
                    else JSONObject("""{"state":"Done","messages":[{"mid":"m","role":"Codex","text":"Ready."}]}""")
                "answer" -> {
                    if (block) release.await(6, TimeUnit.SECONDS)
                    JSONObject().put("status", "answered")
                }
                "steer", "send" -> {
                    if (block) release.await(6, TimeUnit.SECONDS)
                    if (loseResponse) throw java.io.IOException()
                    JSONObject("""{"status":"steering","id":"a"}""")
                }
                "android_update" -> JSONObject().put("status", "unavailable")
                else -> JSONObject()
            }
        }
    }
    private fun waitFor(check: () -> Boolean) {
        val until = System.nanoTime() + TimeUnit.SECONDS.toNanos(8)
        while (System.nanoTime() < until) {
            shadowOf(Looper.getMainLooper()).idle()
            if (check()) return
            Thread.sleep(5)
        }
        fail("Activity did not settle")
    }
    private fun View.walk(): Sequence<View> = sequence {
        yield(this@walk)
        if (this@walk is ViewGroup) for (i in 0 until childCount) {
            val child = getChildAt(i)
            if (child.visibility == View.VISIBLE) yieldAll(child.walk())
        }
    }
    private fun View.click(description: String) {
        val control = walk().first { it.contentDescription == description }
        assertTrue(control.isEnabled)
        assertTrue(control.performClick())
    }
    @Test fun pairingSavesOnlyTheNewDeviceKeyAndOpensTheVerifiedPc() {
        val controller = Robolectric.buildActivity(Demo::class.java)
        val activity = controller.get()
        try {
            controller.setup()
            waitFor { activity.window.decorView.walk().filterIsInstance<TextView>().any { it.text == "Scan QR code" } }
            val ticket = "A".repeat(64)
            val menus = PhoneMenus(activity)
            assertTrue(menus.scanned("NW1 HTTPS://STUDIO.TEST.TS.NET:8443 $ticket"))
            val dialog = ShadowDialog.getLatestDialog() as ChatSheet
            dialog.body.walk().filterIsInstance<TextView>().first { it.text == "Pair PC" }.performClick()
            // Pairing opens Home. Only an open chat has a ready transcript.
            waitFor { activity.host?.online == true && activity.host?.list?.optJSONArray("sessions")?.length() == 3 }
            assertNull(activity.host?.location)
            PhoneStore.io.submit {}.get(5,TimeUnit.SECONDS)
            val saved = requireNotNull(activity.storage().profile().current)
            assertEquals("studio",saved.name)
            assertEquals("https://studio.test.ts.net:8443",saved.origin)
            assertNotEquals(ticket.lowercase(),saved.encode().getString("key"))
            assertEquals(listOf("phone_accept","list"),activity.log.take(2).map { it.getString("op") })
            assertEquals(1, activity.log.count { it.getString("op") == "phone_accept" })
            assertFalse(activity.log.toString().contains(ticket,true))
            menus.dismiss()
        } finally {
            activity.release.countDown()
            activity.poll.countDown()
            controller.pause().stop().destroy()
            PhoneStore.io.submit {}.get(5,TimeUnit.SECONDS)
        }
    }

    private fun withClient(block: (Demo,PhoneShell) -> Unit) {
        val controller = Robolectric.buildActivity(Demo::class.java)
        val activity = controller.get()
        val pc = Machine.create("Studio PC", "https://studio.test.ts.net:8443","b".repeat(64))
        activity.storage().save(Profile(listOf(pc), pc.id, true, Location("a")))
        try {
            controller.setup()
            waitFor { activity.host?.ready == true && activity.screen?.chat?.walk()?.any {
                it.contentDescription == "Steer this turn" } == true }
            PhoneStore.io.submit {}.get(5, TimeUnit.SECONDS)
            shadowOf(Looper.getMainLooper()).idle()
            val screen = requireNotNull(activity.screen)
            screen.measure(View.MeasureSpec.makeMeasureSpec(780,View.MeasureSpec.EXACTLY),
                View.MeasureSpec.makeMeasureSpec(1688,View.MeasureSpec.EXACTLY))
            screen.layout(0,0,780,1688)
            block(activity,screen)
        } finally {
            activity.release.countDown()
            activity.poll.countDown()
            controller.pause().stop().destroy()
            PhoneStore.io.submit {}.get(5,TimeUnit.SECONDS)
        }
    }

    private fun PhoneShell.resize(width: Int, height: Int) {
        measure(View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.EXACTLY),
            View.MeasureSpec.makeMeasureSpec(height, View.MeasureSpec.EXACTLY))
        layout(0, 0, width, height)
    }

    @Test fun choiceAppearsBeforeAnswerResponseAndPreservesDraft() = withClient { a, s ->
        s.chat.insertText("My draft")
        a.block = true
        a.answer("question", "Pick option two")
        val echo = s.chat.outgoing.values.flatten().single()
        assertEquals("Pick option two", echo.text)
        assertTrue(echo.delivery.startsWith("Sending"))
        assertEquals("My draft", s.chat.draftText())
        a.release.countDown()
        waitFor { echo.delivery == "Sent" }
        assertEquals(1, a.log.count { it.chatString("op") == "answer" })
    }

    @Test fun drawerClosesFromTheMiddleButLeavesScrollingAndTabletsAlone() = withClient { a, s ->
        fun gesture(dx: Int, dy: Int, ms: Long, cancel: Boolean = false) {
            s.showLibrary(true, false)
            val start = android.os.SystemClock.uptimeMillis()
            fun touch(action: Int, fraction: Float) {
                val event = MotionEvent.obtain(start, start + (ms * fraction).toLong(), action,
                    a.k.dp(150) + a.k.dp(dx) * fraction, a.k.dp(230) + a.k.dp(dy) * fraction, 0)
                s.dispatchTouchEvent(event)
                event.recycle()
            }
            touch(MotionEvent.ACTION_DOWN, 0f)
            touch(MotionEvent.ACTION_MOVE, .8f)
            touch(if (cancel) MotionEvent.ACTION_CANCEL else MotionEvent.ACTION_UP, 1f)
        }
        s.resize(a.k.dp(360), a.k.dp(740))
        gesture(-60, 24, 350)
        assertFalse(s.drawer)
        gesture(-28, 2, 55)
        assertFalse(s.drawer)
        gesture(-30, 90, 150)
        assertTrue(s.drawer)
        gesture(-80, 5, 150, cancel = true)
        assertTrue(s.drawer)
        s.click("Close sessions")
        assertFalse(s.drawer)
        s.resize(a.k.dp(840), a.k.dp(740))
        assertTrue(s.wide)
        assertEquals(View.GONE, s.library.closeDrawer.visibility)
    }

    @Test fun aNewChatShowsItsChosenAgentOnceAtEitherHeight() = withClient { a, s ->
        a.create("Labs")
        waitFor { a.host?.ready == true && s.chat.walk().any { it.contentDescription == "Agent · Codex" && it.isEnabled } }
        s.resize(780, 1688)
        s.chat.click("Agent · Codex")
        val sheet = ShadowDialog.getLatestDialog() as ChatSheet
        val choice = sheet.body.walk().filterIsInstance<TextView>().first { it.text == "Claude" }
        assertTrue((choice.parent as View).performClick())
        val toolbar = s.walk().first { it.contentDescription == "Conversation actions" }.parent as View
        for (height in listOf(1688, 360, 1688)) {
            val compact = height == 360
            s.resize(if (compact) 1240 else 780, height)
            assertEquals(compact, toolbar.walk().any { it.tag == "claude" })
            assertEquals(!compact, s.chat.walk().any { it.contentDescription == "Agent · Claude" })
        }
        assertFalse(a.log.any { it.chatString("op") in setOf("send", "steer") })
    }

    @Test fun shortKeyboardLayoutKeepsSettingsBesideTheEditor() = withClient { a, s ->
        assertFalse(s.walk().any { it.contentDescription == "Agent, model and effort" })
        s.chat.insertText("Keep this draft")
        s.resize(1240, 360)
        val shortcut = s.chat.walk().single { it.contentDescription == "Agent, model and effort" }
        val bounds = android.graphics.Rect(0, 0, shortcut.width, shortcut.height)
        s.offsetDescendantRectToMyCoords(shortcut, bounds)
        val field = s.chat.walk().filterIsInstance<ChatEditor>().single()
        val editor = android.graphics.Rect(0, 0, field.width, field.height)
        s.offsetDescendantRectToMyCoords(field, editor)
        assertTrue("shortcut $bounds, editor $editor", bounds.width() > 0 && bounds.height() > 0 &&
            bounds.right <= editor.left && editor.centerY() in bounds.top..bounds.bottom && bounds.bottom <= s.height)
        s.click("Agent, model and effort")
        val sheet = ShadowDialog.getLatestDialog() as ChatSheet
        val entries = sheet.body.walk().filterIsInstance<TextView>().map { it.text.toString() }.toList()
        assertTrue(entries.contains("Model · claude-opus-4-6"))
        assertTrue(entries.contains("Effort · high"))
        sheet.dismiss()
        s.resize(780, 1688)
        assertEquals(View.GONE, shortcut.visibility)
        assertEquals("Keep this draft", s.chat.draftText())
        assertFalse(a.log.any { it.chatString("op") in setOf("send", "steer") })
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun changingChatsDuringASteerNeverDiscardsTheSecondDraft() = withClient { a, s ->
        assertFalse(s.wide)
        s.showLibrary(true, false)
        assertTrue(s.drawer)
        s.showLibrary(false, false)
        s.chat.insertText("Keep my current settings")
        System.getProperty("nightwire.output")?.let { output ->
            val b = Bitmap.createBitmap(s.width, s.height, Bitmap.Config.ARGB_8888)
            s.draw(Canvas(b))
            File(output, "phone-window.png").outputStream().use { b.compress(Bitmap.CompressFormat.PNG, 100, it) }
            b.recycle()
        }
        a.block = true
        s.chat.click("Steer this turn")
        waitFor { a.log.any { it.chatString("op") == "steer" } }
        val sent = a.log.single { it.chatString("op") == "steer" }
        assertEquals("a",sent.getString("id"))
        assertEquals("turn-a",sent.getString("steer"))
        assertEquals("Keep my current settings",sent.getString("prompt"))
        a.open("b")
        waitFor { a.host?.ready == true && a.host?.location?.id == "b" }
        PhoneStore.io.submit {}.get(5, TimeUnit.SECONDS)
        shadowOf(Looper.getMainLooper()).idle()
        s.chat.insertText("Second draft")
        a.release.countDown()
        waitFor { a.log.count { it.chatString("op") == "list" } >= 2 }
        assertEquals("Second draft",s.chat.draftText())
        a.open("a")
        waitFor { a.host?.ready == true && s.chat.walk().any { it.contentDescription == "Steer this turn" } }
        PhoneStore.io.submit {}.get(5, TimeUnit.SECONDS)
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals("",s.chat.draftText())
        assertEquals("Second draft",a.storage().load(a.profile.current!!,Location("b")).text)
        assertEquals(1,a.log.count { it.chatString("op") == "steer" })
        assertFalse(a.log.any { it.chatString("op") == "send" })
    }

    @Test
    @Config(sdk = [28, 36], qualifiers = "en-rUS-w360dp-h800dp-xhdpi")
    fun toggleQuotaContinuationOnMinimumAndTargetAndroidWithoutSubmittingInput() = withClient { a, screen ->
        for (enable in listOf(true, false)) {
            screen.click("Conversation actions")
            val dialog = ShadowDialog.getLatestDialog() as ChatSheet
            val state = if (enable) "Off" else "On"
            val label = dialog.body.walk().filterIsInstance<TextView>()
                .first { it.text.toString() == "Five-hour auto-resume · $state" }
            assertTrue((label.parent as View).performClick())
            waitFor { a.host?.page?.optJSONObject("autoresume")?.optBoolean("enabled") == enable }
            assertEquals(enable, a.autoResume)
        }
        val saves = a.log.filter { it.chatString("op") == "autoresume" }
        assertEquals(listOf(true, false), saves.map { it.getBoolean("enabled") })
        assertTrue(saves.all { it.getString("id") == "a" })
        assertFalse(a.log.any { it.chatString("op") == "send" || it.chatString("op") == "steer" })
    }

    @Test fun installFlushSavesTheLastEditEvenWhileTheFirstSaveIsDelayed() = withClient { a, s ->
        val io = CountDownLatch(1)
        PhoneStore.io.execute { io.await(5, TimeUnit.SECONDS) }
        var saved: Boolean? = null
        try {
            s.chat.insertText("Add")
            a.flushBeforeInstall(requireNotNull(a.host)) { saved = it }
            s.chat.insertText(" a stopwatch")
            assertNull(saved)
        } finally {
            io.countDown()
        }
        waitFor { saved != null }
        assertTrue(saved == true)
        assertEquals("Add a stopwatch", a.storage().load(a.profile.current!!, Location("a")).text)
        assertFalse(a.log.any { it.chatString("op") == "steer" })
    }

    @Test fun receiptArrivingWhileReturningToChatDoesNotRestoreASentMessage() = withClient { a, s ->
        a.block = true
        s.chat.insertText("Apply changes")
        s.chat.click("Steer this turn")
        assertEquals("", s.chat.draftText())
        assertEquals("Apply changes", s.chat.savedDraft(null).text)
        assertNull(JSONObject().put("status", "steering").notice())
        waitFor { a.log.any { it.chatString("op") == "steer" } }
        waitFor { s.chat.walk().filterIsInstance<TextView>().any { it.text.toString() == "Sending…" } }
        assertTrue(s.chat.walk().any { it is android.widget.ProgressBar })
        a.open("b")
        waitFor { a.host?.ready == true }
        PhoneStore.io.submit {}.get(5, TimeUnit.SECONDS)
        shadowOf(Looper.getMainLooper()).idle()
        val io = CountDownLatch(1)
        PhoneStore.io.execute { io.await(6, TimeUnit.SECONDS) }
        try {
            a.open("a")
            s.chat.insertText("Next draft")
            a.release.countDown()
            waitFor { a.log.count { it.chatString("op") == "list" } >= 2 }
        } finally {
            io.countDown()
        }
        PhoneStore.io.submit {}.get(5, TimeUnit.SECONDS)
        shadowOf(Looper.getMainLooper()).idle()
        PhoneStore.io.submit {}.get(5, TimeUnit.SECONDS)
        assertEquals("Next draft", s.chat.draftText())
        val d = a.storage().load(a.profile.current!!, Location("a"))
        assertEquals("Next draft", d.text)
        assertNull(d.retry)
        assertEquals(1, a.log.count { it.chatString("op") == "steer" })
    }

    @Test fun uncertainDeliveryPreservesInputAndRetriesTheSameRequest() = withClient { a, s ->
        a.loseResponse = true
        s.chat.insertText("Validate release")
        s.chat.click("Steer this turn")
        waitFor { a.log.count { it.chatString("op") == "list" } >= 2 }
        assertEquals("Validate release",s.chat.draftText())
        a.loseResponse = false
        s.chat.click("Steer this turn")
        waitFor { a.log.count { it.chatString("op") == "steer" } == 2 && s.chat.draftText().isEmpty() }
        val ids = a.log.filter { it.chatString("op") == "steer" }.map { it.getString("request_id") }
        assertEquals(ids.first(),ids.last())
    }
}
