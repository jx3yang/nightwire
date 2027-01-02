package io.github.jx3yang.nightwire

import android.os.Handler
import android.os.Looper
import org.json.JSONObject
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit

/** Owns exactly one machine. Network completions publish on the main thread.
 * Epochs reject stale page replies, including an A -> B -> A navigation race. */
internal class LiveHost(
    val machine: Machine,
    val api: Transport,
    private val changed: () -> Unit,
    private val message: (String) -> Unit,
    private val storage: PhoneStore? = null,
) : AutoCloseable {
    private val main = Handler(Looper.getMainLooper())
    private val workers = ThreadPoolExecutor(4, 4, 12, TimeUnit.SECONDS, LinkedBlockingQueue(),
        { job -> Thread(job, "Nightwire session") }).apply { allowCoreThreadTimeOut(true) }
    private var closed = false
    private var foreground = false
    private var polling = false
    private var listing = false
    private var listAgain = false
    private var reading = false
    private var readAgain = false
    private var reporting = false
    private val moves = ArrayDeque<JSONObject>()
    private var confirmed: JSONObject? = null
    private var libraryEpoch = 0L
    var changesAfter = -1L
        private set
    private var epoch = 0L
    private var networkFailures = 0
    private var readFailures = 0
    private var olderFailures = 0
    private var olderScheduled = false
    private var retryBefore: String? = null
    private val retryOlder = Runnable {
        olderScheduled = false
        if (retryBefore != null && retryBefore == history.before) read(older = true)
    }
    var list: JSONObject? = null
        private set
    var online = false
        private set
    var error: String? = null
        private set
    var home: JSONObject? = null
        private set
    var homeError: String? = null
        private set
    var location: Location? = null
        private set
    private var history = Timeline()
    val page get() = history.page
    // Display-only snapshots never populate the live timeline or authorize actions.
    private val recent = LinkedHashMap<Location, JSONObject>(8, 0.75f, true)
    var preview: JSONObject? = null
        private set
    private var previewEpoch = 0L

    private fun remember(target: Location, snapshot: JSONObject) {
        recent[target] = snapshot
        if (recent.size > 6) recent.remove(recent.keys.first())
    }

    fun invalidatePreview(target: Location) {
        recent.remove(target)
        if (location == target) {
            previewEpoch++
            preview = null
        }
        storage?.let { PhoneStore.io.execute { runCatching { it.savePreview(machine, target, null) } } }
    }

    private fun loadPreview(target: Location?) {
        val ticket = ++previewEpoch
        preview = null
        if (target == null || target.new) return
        preview = recent[target]
        val vault = storage ?: return
        if (preview != null) return
        PhoneStore.io.execute {
            val saved = runCatching { vault.preview(machine, target) }.getOrNull() ?: return@execute
            main.post {
                if (!closed && ticket == previewEpoch && page.length() == 0) {
                    preview = saved
                    remember(target, saved)
                    changed()
                }
            }
        }
    }

    private fun cache(target: Location, result: JSONObject) {
        previewEpoch++
        preview = null
        val snapshot = chatPreview(result)
        if (snapshot == null) {
            invalidatePreview(target)
            return
        }
        val old = recent[target]
        if (old != null && samePreview(old, snapshot)) return
        remember(target, snapshot)
        storage?.let { PhoneStore.io.execute { runCatching { it.savePreview(machine, target, snapshot) } } }
    }
    private var fallbackRow: JSONObject? = null
    val row: JSONObject? get() {
        val target = location ?: return null
        return list?.findSession(target.id) ?: fallbackRow
    }
    val ready get() = online && readFailures == 0 && (location?.new == true || page.length() != 0)
    val reconnecting get() = readFailures > 0 || olderFailures > 0

    private val refreshList = Runnable { refresh() }
    private val refreshPage = Runnable { read() }
    private val refreshHome = Runnable { report() }
    private val pollEvents = Runnable { poll() }
    private var dirtyPage = false
    private var dirtyList = false
    private val flushChanges = Runnable {
        val page = dirtyPage
        val library = dirtyList
        dirtyPage = false
        dirtyList = false
        if (page) read()
        if (library) refresh()
    }

    // Keep the first deadline in a burst. Rescheduling on every signal can
    // starve the visible transcript during a long stream of tool calls.
    private fun invalidate(page: Boolean, library: Boolean) {
        if (closed || !foreground || (!page && !library)) return
        if (!dirtyPage && !dirtyList) main.postDelayed(flushChanges, 100)
        dirtyPage = dirtyPage || page
        dirtyList = dirtyList || library
    }

    private fun schedule(task: Runnable, delay: Long) {
        main.removeCallbacks(task)
        if (foreground && !closed) main.postDelayed(task, delay)
    }

    fun resume() {
        if (closed || foreground) return
        foreground = true
        refresh()
        poll()
    }
    fun pause() {
        if (!foreground) return
        foreground = false
        olderScheduled = false
        for (task in listOf(refreshList, refreshPage, refreshHome, pollEvents, flushChanges, retryOlder)) main.removeCallbacks(task)
        dirtyList = false
        dirtyPage = false
        if (polling && api is SessionTransport) workers.execute { api.cancelPoll() }
    }
    override fun close() {
        if (closed) return
        pause()
        closed = true
        recent.clear()
        preview = null
        if (api is AutoCloseable) workers.execute { api.close() }
        workers.shutdown()
    }

    fun select(next: Location?, fallback: JSONObject? = null) {
        epoch++
        dirtyPage = false
        if (!dirtyList) main.removeCallbacks(flushChanges)
        location = next
        history = Timeline()
        loadPreview(next)
        fallbackRow = fallback
        readFailures = 0
        olderFailures = 0
        retryBefore = null
        olderScheduled = false
        main.removeCallbacks(retryOlder)
        reading = false
        readAgain = false
        main.removeCallbacks(refreshPage)
        main.removeCallbacks(refreshHome)
        if (next == null) report() else read()
    }

    /** Writes complete even while the app is backgrounded. Never automatically replay them. */
    fun request(body: JSONObject, done: (JSONObject?, Exception?) -> Unit) {
        if (closed) return
        workers.execute {
            val answer = try { api.request(body) } catch (e: Exception) {
                main.post { if (!closed) done(null, e) }
                return@execute
            }
            main.post { if (!closed) done(answer, null) }
        }
    }

    fun refresh() {
        if (!foreground || closed) return
        if (listing) { listAgain = true; return }
        listing = true
        main.removeCallbacks(refreshList)
        val started = libraryEpoch
        request(operation("list")) { result, failure ->
            listing = false
            val first = !online
            online = result?.optJSONArray("sessions") != null
            if (online && result != null) {
                error = null
                networkFailures = 0
                // A poll issued before a drop or save must not undo the visible order.
                val current = list
                list = if (current != null && (moves.isNotEmpty() || started != libraryEpoch)) {
                    result.put("library", current.optJSONObject("library")).put("revision", current.optLong("revision"))
                } else result
                if (changesAfter < 0) changesAfter = result.optLong("cursor", -1)
                if (list?.findSession(location?.id.orEmpty()) != null) fallbackRow = null
                poll()
                if (location != null) read()
                else if (first || home == null) report()
            } else {
                networkFailures++
                error = if (networkFailures < 3 && failure !is Rejected && failure !is TooLarge)
                    "Reconnecting…" else friendlyFailure(failure)
            }
            changed()
            val wait = if (online) 18_000L else retryDelay(networkFailures)
            schedule(refreshList, if (listAgain) 150 else wait)
            listAgain = false
        }
    }

    fun report() {
        if (!online || !foreground || location != null || reporting || closed) return
        if (list?.optInt("home") != 1) {
            homeError = "Update the host to see usage and system health."
            return
        }
        reporting = true
        main.removeCallbacks(refreshHome)
        request(operation("home")) { result, _ ->
            reporting = false
            homeError = if (result == null) "Usage could not refresh. Trying again…" else null
            if (result != null) home = result
            if (location == null) {
                changed()
                val loading = result?.optJSONObject("codex")?.optBoolean("loading") == true
                schedule(refreshHome, if (loading) 2000 else 15_000)
            }
        }
    }

    fun read(older: Boolean = false) {
        val target = location ?: return
        if (!online || !foreground || target.new || closed) return
        if (reading) {
            if (!older) readAgain = true
            else retryBefore = history.before
            return
        }
        val before = if (older) history.before ?: return else null
        if (older) {
            main.removeCallbacks(retryOlder)
            olderScheduled = false
            retryBefore = null
        }
        val key = epoch
        val archive = row?.optBoolean("archive") == true
        reading = true
        main.removeCallbacks(refreshPage)
        request(target.read(archive, before)) { result, _ ->
            if (key != epoch) return@request
            reading = false
            if (result == null) {
                if (older) {
                    retryBefore = before
                    olderFailures++
                } else readFailures++
            } else {
                if (older) olderFailures = 0 else readFailures = 0
                history.update(result, older)
                if (!older) cache(target, result)
            }
            if (retryBefore != null && retryBefore != history.before) {
                retryBefore = null
                olderFailures = 0
            }
            if (retryBefore != null && !olderScheduled && foreground) {
                olderScheduled = true
                schedule(retryOlder, retryDelay(olderFailures))
            }
            changed()
            val active = row?.let { page.working(it) } == true
            val delay = when {
                readAgain -> 100L
                readFailures > 0 -> retryDelay(readFailures)
                active -> 2500L
                else -> 0L // The list heartbeat also checks externally owned chats.
            }
            readAgain = false
            if (delay > 0) schedule(refreshPage, delay)
        }
    }

    fun organize(revision: Long, library: JSONObject) {
        if (!online || closed) return message("Reconnect to change the library.")
        val current = list ?: return
        if (revision != current.optLong("revision", -1)) return message("Library changed. Try the move again.")
        if (moves.isEmpty()) confirmed = current
        moves.addLast(library)
        publishLibrary(revision + 1, library)
        if (moves.size == 1) saveMove()
    }

    private fun publishLibrary(revision: Long, library: JSONObject) {
        val current = list ?: return
        val next = JSONObject()
        current.keys().forEach { key -> next.put(key, current.get(key)) }
        list = next.put("library", library).put("revision", revision)
        libraryEpoch++
        changed()
    }

    private fun saveMove() {
        val base = checkNotNull(confirmed)
        val revision = base.getLong("revision")
        request(operation("organize").put("revision", revision).put("library", moves.first())) { result, _ ->
            val status = result.chatString("status")
            val book = result?.optJSONObject("library")
            if (status == "saved" && book != null && result.optLong("revision") == revision + 1) {
                moves.removeFirst()
                libraryEpoch++
                if (moves.isNotEmpty()) {
                    confirmed = result
                    saveMove()
                } else {
                    confirmed = null
                    refresh()
                }
            } else {
                // Later moves depend on this one. Never replay them over another client's edits.
                moves.clear()
                confirmed = null
                val snapshot = if (book != null && result.has("revision")) result else base
                publishLibrary(snapshot.getLong("revision"), snapshot.getJSONObject("library"))
                message(if (status == "conflict") "Library changed on another client. Check the order and retry."
                    else "Folder change unconfirmed. Refreshing the list.")
                refresh()
            }
        }
    }

    private fun poll() {
        if (closed || !foreground || polling || !online || changesAfter < 0) return
        polling = true
        main.removeCallbacks(pollEvents)
        val after = changesAfter
        request(operation("events").put("after", after).put("wait_ms", 15_000)) { v, _ ->
            polling = false
            if (v == null || !v.has("cursor")) {
                schedule(pollEvents, 3500)
                if (foreground) schedule(refreshList, 1000)
                return@request
            }
            val reset = v.optBoolean("reset")
            changesAfter = v.optLong("cursor", after)
            var library = reset
            var relevant = reset
            v.optJSONArray("events").eachObject { e ->
                if (e.chatString("kind") == "cleared") {
                    val id = e.chatString("id")
                    if (id.isNotEmpty()) invalidatePreview(Location(id))
                }
                if (e.chatString("id") == location?.id) relevant = true
                when (e.chatString("kind")) {
                    "library", "started", "finished", "inbox", "seen", "cleared" -> library = true
                }
            }
            invalidate(relevant, library)
            schedule(pollEvents, if (after == changesAfter) 300 else 40)
        }
    }

    companion object {
        private fun retryDelay(failures: Int) = 500L shl (failures - 1).coerceIn(0, 4)

        fun friendlyFailure(error: Exception?): String = when {
            error is Rejected && error.code in setOf(401, 403) -> "Pairing key rejected. Pair this PC again."
            error is Rejected && error.code in 300..399 -> "Redirect blocked. Use the PC’s direct HTTPS address."
            error is Rejected -> "The host declined the request (HTTP ${error.code})."
            error is TooLarge -> "This request exceeds the host’s size limit."
            error is javax.net.ssl.SSLException -> "Couldn’t verify the host’s HTTPS certificate."
            else -> "Can’t reach this PC. Check Tailscale and Nightwire on the host."
        }
    }
}
