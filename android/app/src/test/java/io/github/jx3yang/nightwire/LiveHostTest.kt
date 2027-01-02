package io.github.jx3yang.nightwire

import android.os.Looper
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.time.Duration
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class LiveHostTest {
    private val main get() = shadowOf(Looper.getMainLooper())
    private val studio = Machine.create("Studio", "https://pc.test.ts.net", "1".repeat(64))

    @Test fun cachedChatIsVisibleBeforeNetworkButNeverReadyUntilFresh() {
        val gate = CountDownLatch(1)
        val reads = AtomicInteger()
        val live = LiveHost(studio, Transport { request ->
            when (request.getString("op")) {
                "list" -> JSONObject("""{"sessions":[{"id":"a"}]}""")
                "read" -> {
                    val n = reads.incrementAndGet()
                    if (n > 1) gate.await(5, TimeUnit.SECONDS)
                    JSONObject("""{"messages":[{"mid":"1","role":"You","text":"text$n"}],"owned":true,"steer":"secret"}""")
                }
                else -> JSONObject()
            }
        }, {}, { fail(it) })
        try {
            live.select(Location("a"))
            live.resume()
            waitFor { live.ready }
            live.select(Location("a", discord = true))
            assertNull(live.preview)
            live.select(Location("a"))
            assertEquals("text1", live.preview!!.getJSONArray("messages").getJSONObject(0).getString("text"))
            assertFalse(live.ready)
            assertNull(live.page.turnToken())
            gate.countDown()
            waitFor { live.ready }
            assertNull(live.preview)
            assertFalse(live.page.toString().contains("text1"))
            live.invalidatePreview(Location("a"))
            live.select(Location("a"))
            assertNull(live.preview)
        } finally { gate.countDown(); live.close() }
    }

    @Test fun dropsShowBeforeNetworkAndRapidMovesSurviveStalePolls() {
        val gate = CountDownLatch(1)
        val saves = AtomicInteger()
        val lists = AtomicInteger()
        fun book(n: Int) = JSONObject().put("position", n)
        val live = LiveHost(studio, Transport { req ->
            when (req.getString("op")) {
                "list" -> {
                    val n = if (lists.incrementAndGet() <= 2) 0 else 2
                    JSONObject("""{"sessions":[],"revision":$n}""").put("library", book(n))
                }
                "organize" -> {
                    val n = saves.incrementAndGet()
                    assertEquals(n - 1, req.getInt("revision"))
                    assertEquals(n, req.getJSONObject("library").getInt("position"))
                    gate.await(8, TimeUnit.SECONDS)
                    JSONObject().put("status","saved").put("revision",n).put("library",book(n))
                }
                else -> JSONObject()
            }
        }, {}, { fail(it) })
        fun visible() = live.list!!.getJSONObject("library").getInt("position")
        try {
            live.resume()
            waitFor { live.online }
            live.organize(0, book(1))
            assertEquals(1, visible())
            live.organize(1, book(2))
            assertEquals(2, visible())
            val optimistic = live.list
            live.refresh()
            waitFor { live.list !== optimistic && saves.get() == 1 }
            assertEquals(2, visible())
            gate.countDown()
            waitFor { lists.get() >= 3 }
            assertEquals(2, saves.get())
            assertEquals(2, visible())
        } finally { gate.countDown(); live.close() }
    }

    @Test fun conflictDiscardsDependentMovesAndRestoresServerOrder() {
        val gate = CountDownLatch(1)
        val saves = AtomicInteger()
        var warned = false
        val live = LiveHost(studio, Transport { req ->
            when (req.getString("op")) {
                "list" -> JSONObject("""{"sessions":[],"revision":0,"library":{}}""")
                "organize" -> {
                    saves.incrementAndGet()
                    gate.await(8, TimeUnit.SECONDS)
                    JSONObject("""{"status":"conflict","revision":1,"library":{"remote":true}}""")
                }
                else -> JSONObject()
            }
        }, {}, { warned = true })
        try {
            live.resume()
            waitFor { live.online }
            live.organize(0, JSONObject())
            live.organize(1, JSONObject())
            live.pause()
            gate.countDown()
            waitFor { warned }
            assertEquals(1, saves.get())
            assertTrue(live.list!!.getJSONObject("library").getBoolean("remote"))
        } finally { gate.countDown(); live.close() }
    }

    private fun waitFor(predicate: () -> Boolean) {
        val until = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
        while (System.nanoTime() < until) {
            main.idle()
            if (predicate()) return
            Thread.sleep(2)
        }
        fail("Host did not settle")
    }

    @Test fun retriesListAndChatWithoutTapsAndStopsInBackground() {
        val lists = AtomicInteger()
        val reads = AtomicInteger()
        val live = LiveHost(studio, Transport { req ->
            when (req.getString("op")) {
                "list" -> {
                    if (lists.incrementAndGet() == 1) throw java.io.IOException()
                    JSONObject("""{"sessions":[{"id":"a"}]}""")
                }
                "read" -> {
                    if (reads.incrementAndGet() != 2) throw java.io.IOException()
                    JSONObject().put("answer", "recovered")
                }
                else -> throw AssertionError()
            }
        }, {}, { fail(it) })
        try {
            live.select(Location("a"))
            live.resume()
            waitFor { live.error == "Reconnecting…" }
            main.idleFor(Duration.ofMillis(500))
            waitFor { live.reconnecting }
            main.idleFor(Duration.ofMillis(500))
            waitFor { live.ready }
            assertEquals("recovered", live.page.chatString("answer"))
            live.read()
            waitFor { live.reconnecting }
            assertEquals("recovered", live.page.chatString("answer"))
            live.pause()
            main.idleFor(Duration.ofMinutes(1))
            assertEquals(3, reads.get())
            assertEquals(2, lists.get())
        } finally {
            live.close()
        }
    }

    @Test fun retriesTheSameOlderPageInsteadOfReloadingTheNewestOne() {
        val earlier = AtomicInteger()
        val live = LiveHost(studio, Transport { req ->
            when (req.getString("op")) {
                "list" -> JSONObject("""{"sessions":[{"id":"a"}]}""")
                "read" -> if (!req.has("before")) {
                    JSONObject("""{"before":"prev","messages":[{"mid":"b","text":"new"}]}""")
                } else {
                    assertEquals("prev", req.getString("before"))
                    if (earlier.incrementAndGet() == 1) throw java.io.IOException()
                    JSONObject("""{"messages":[{"mid":"a","text":"old"}]}""")
                }
                else -> throw AssertionError()
            }
        }, {}, { fail(it) })
        try {
            live.select(Location("a"))
            live.resume()
            waitFor { live.ready }
            live.read(older = true)
            waitFor { live.reconnecting }
            main.idleFor(Duration.ofMillis(500))
            waitFor { !live.reconnecting }
            assertEquals(2, earlier.get())
            assertEquals(2, live.page.getJSONArray("messages").length())
        } finally {
            live.close()
        }
    }

    @Test fun longPollDoesNotHoldUpAnInputOrMixChatsAfterRapidNavigation() {
        val release = CountDownLatch(1)
        val early = CountDownLatch(1)
        val polling = CountDownLatch(1)
        val reads = AtomicInteger()
        val api = Transport { request ->
            when (request.getString("op")) {
                "list" -> JSONObject("""{"cursor":1,"sessions":[{"id":"a"},{"id":"b"}]}""")
                "events" -> {
                    polling.countDown()
                    release.await(5, TimeUnit.SECONDS)
                    JSONObject().put("cursor", 1)
                }
                "read" -> {
                    val n = reads.incrementAndGet()
                    if (n == 1) {
                        early.countDown()
                        release.await(5, TimeUnit.SECONDS)
                    }
                    JSONObject().put("state", "Done").put("answer", "read-$n")
                }
                else -> JSONObject().put("status", "steering")
            }
        }
        var renders = 0
        val live = LiveHost(studio, api, { renders++ }, { fail(it) })
        try {
            live.select(Location("a"))
            live.resume()
            waitFor { polling.count == 0L && early.count == 0L }
            live.select(Location("b"))
            waitFor { live.page.chatString("answer") == "read-2" }
            live.select(Location("a"))
            waitFor { live.page.chatString("answer") == "read-3" }
            var accepted = false
            live.request(operation("steer", "a")) { reply, _ -> accepted = reply?.received() == true }
            waitFor { accepted }
            assertEquals(1L, release.count)
            live.close()
            val last = renders
            release.countDown()
            main.idleFor(Duration.ofMinutes(1))
            assertEquals(last, renders)
            assertEquals("read-3", live.page.chatString("answer"))
        } finally {
            release.countDown()
            live.close()
        }
    }

    @Test fun aContinuousBurstRefreshesTheVisiblePageBeforeTheBurstEndsAndPausesInBackground() {
        val events = AtomicInteger()
        val reads = AtomicInteger()
        val host = LiveHost(studio, Transport { req ->
            when (req.getString("op")) {
                "list" -> JSONObject("""{"cursor":0,"sessions":[{"id":"a"}]}""")
                "events" -> JSONObject("""{"cursor":${events.incrementAndGet()},"events":[{"kind":"activity","id":"a"}]}""")
                "read" -> JSONObject().put("state","Running").put("answer", reads.incrementAndGet())
                else -> throw AssertionError()
            }
        }, {}, { fail(it) })
        try {
            host.select(Location("a"))
            host.resume()
            waitFor { host.ready && host.changesAfter == 1L }
            repeat(12) {
                main.idleFor(Duration.ofMillis(40))
                // Give the request thread the chance to complete without
                // advancing the clock between responses.
                val target = it + 2L
                waitFor { host.changesAfter == target }
            }
            waitFor { host.page.optInt("answer") >= 2 }
            assertTrue(reads.get() < events.get())
            host.pause()
            main.idle()
            val n = reads.get()
            main.idleFor(Duration.ofMinutes(1))
            assertEquals(n, reads.get())
        } finally {
            host.close()
        }
    }
}
