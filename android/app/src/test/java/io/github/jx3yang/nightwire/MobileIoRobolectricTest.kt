package io.github.jx3yang.nightwire

import android.app.Activity
import android.content.Intent
import android.content.pm.PackageInstaller
import android.graphics.Bitmap
import android.graphics.drawable.BitmapDrawable
import android.net.Uri
import android.os.Looper
import android.widget.ImageView
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.android.controller.ActivityController
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.annotation.LooperMode
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.util.Base64
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@LooperMode(LooperMode.Mode.PAUSED)
class MobileIoRobolectricTest {
    private lateinit var controller: ActivityController<Activity>
    private val activity get() = controller.get()

    @Before fun start() { controller = Robolectric.buildActivity(Activity::class.java).setup() }
    @After fun end() { controller.pause().stop().destroy() }

    private fun awaitResult(ready: () -> Boolean) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        while (!ready() && System.nanoTime() < deadline) {
            shadowOf(Looper.getMainLooper()).idle()
            if (!ready()) Thread.sleep(5)
        }
        assertTrue("Android callback did not arrive", ready())
    }

    private fun picture(format: Bitmap.CompressFormat, random: Boolean = false): ByteArray {
        val bitmap = Bitmap.createBitmap(if (random) 1200 else 120, if (random) 900 else 90, Bitmap.Config.ARGB_8888)
        if (random) {
            val rand = java.util.Random(1)
            val pixels = IntArray(1200 * 900) { rand.nextInt() or 0xff000000.toInt() }
            bitmap.setPixels(pixels, 0, 1200, 0, 0, 1200, 900)
        }
        val out = ByteArrayOutputStream()
        try { assertTrue(bitmap.compress(format, 90, out)) } finally { bitmap.recycle() }
        return out.toByteArray()
    }

    @Test fun importsOriginalPhotosOnlyThroughContentProviders() {
        val warnings = mutableListOf<String>()
        PhoneImages(activity, { error("Import must not send anything") }, warnings::add).use { images ->
            fun read(uri: Uri): JSONObject? {
                val responses = mutableListOf<JSONObject?>()
                images.importImage(uri) { responses.add(it) }
                awaitResult { responses.isNotEmpty() }
                return responses.single()
            }
            val formats = mapOf(
                "png" to picture(Bitmap.CompressFormat.PNG),
                "jpg" to picture(Bitmap.CompressFormat.JPEG),
                "webp" to picture(Bitmap.CompressFormat.WEBP_LOSSLESS),
                "gif" to Base64.getDecoder().decode("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==")
            )
            for ((suffix, bytes) in formats) {
                val uri = Uri.parse("content://test.photos/$suffix")
                shadowOf(activity.contentResolver).registerInputStream(uri, ByteArrayInputStream(bytes))
                val image = requireNotNull(read(uri)) { "Import failed for $suffix" }
                assertEquals("Image.$suffix", image.getString("name"))
                assertArrayEquals(bytes, Base64.getDecoder().decode(image.getString("data")))
            }
            assertTrue(warnings.isEmpty())
            for (invalid in listOf("file:///data/test.jpg", "https://example.invalid/test", "content:/bad"))
                assertNull(read(Uri.parse(invalid)))
            assertEquals(3, warnings.size)
        }
    }

    @Test fun photoAllocationFailurePreservesTheImportQueueAndCleansUp() {
        val warnings = mutableListOf<String>()
        val responses = mutableListOf<JSONObject?>()
        val bad = Uri.parse("content://test.photos/large")
        val good = Uri.parse("content://test.photos/small")
        shadowOf(activity.contentResolver).registerInputStream(bad, object : InputStream() {
            override fun read(): Int = throw OutOfMemoryError("Simulated image allocation failure")
        })
        shadowOf(activity.contentResolver).registerInputStream(good, ByteArrayInputStream(picture(Bitmap.CompressFormat.PNG)))
        PhoneImages(activity, { error("Import must stay local") }, warnings::add).use { images ->
            images.importImage(bad) { responses.add(it) }
            images.importImage(good) { responses.add(it) }
            awaitResult { responses.size == 2 }
            assertNull(responses.first())
            assertEquals("Image.png", responses.last()?.getString("name"))
            assertTrue(warnings.single().contains("memory"))
            assertTrue(activity.cacheDir.listFiles().orEmpty().none { it.name.startsWith("nw-picture-") })
        }
    }

    @Test fun stagedDataIsExactAndDeletedEvenOnBadInput() {
        val original = picture(Bitmap.CompressFormat.PNG, true)
        val encoded = Base64.getEncoder().encodeToString(original)
        assertTrue(encoded.length > 2 * 1024 * 1024)
        // Robolectric's Windows native image decoder does not accept Android file descriptors.
        PhoneImages.decodedFile(encoded, activity.cacheDir) { file ->
            assertArrayEquals(original, file.readBytes())
        }
        val invalid = encoded.dropLast(1) + "!"
        assertTrue(runCatching { PhoneImages.decode(invalid, 320, activity.cacheDir) }.isFailure)
        assertTrue(activity.cacheDir.listFiles().orEmpty().none { it.name.startsWith("nw-picture-") })
    }

    @Test fun previewIsDownsampledByTheNativeDecoder() {
        val original = picture(Bitmap.CompressFormat.PNG)
        val result = PhoneImages.decode(Base64.getEncoder().encodeToString(original), 32, activity.cacheDir)
        assertEquals(32, result.width)
        assertEquals(24, result.height)
        result.recycle()
    }

    @Test fun reusedTargetsIgnoreLateRepliesAndConcurrentViewsShareOneFetch() {
        val data = Base64.getEncoder().encodeToString(picture(Bitmap.CompressFormat.PNG))
        val key = JSONObject().put("op", "picture").put("id", "test")
            .put("mid", "preview").put("index", 0).toString()
        val started = CountDownLatch(1)
        val gate = CountDownLatch(1)
        val count = AtomicInteger()
        PhoneImages(activity, {
            count.incrementAndGet()
            started.countDown()
            gate.await(10, TimeUnit.SECONDS)
            JSONObject().put("data", data)
        }, { error("Unexpected alert") }).use { images ->
            val old = ImageView(activity)
            val current = ImageView(activity)
            images.load(key, old)
            assertTrue(started.await(10, TimeUnit.SECONDS))
            images.load(key, old)
            images.load(key, current)
            old.tag = "different"
            gate.countDown()
            awaitResult { current.drawable != null }
            assertEquals(120, (current.drawable as BitmapDrawable).bitmap.width)
            assertNull(old.drawable)
            val cached = ImageView(activity)
            images.load(key, cached)
            assertTrue(cached.drawable is BitmapDrawable)
            assertEquals(1, count.get())
            images.trim()
            images.load(key, old)
            awaitResult { old.drawable != null }
            assertEquals(2, count.get())
            images.close()
            assertFalse(images.loadAfterClose(key))
        }
    }

    private fun PhoneImages.loadAfterClose(key: String): Boolean {
        val view = ImageView(activity)
        load(key, view)
        return view.tag != null || view.drawable != null
    }

    @Test fun explicitBuildPausesWithTheWindowAndResumesByReceipt() {
        val calls = java.util.concurrent.CopyOnWriteArrayList<JSONObject>()
        val submitted = CountDownLatch(1)
        val errors = mutableListOf<String>()
        lateinit var first: Thread
        val host = object : AppUpdates.Host {
            override fun request(body: JSONObject): JSONObject {
                calls += body
                if (calls.size == 1) {
                    first = Thread.currentThread()
                    submitted.countDown()
                    return JSONObject().put("status", "queued")
                }
                return JSONObject().put("status", "interrupted")
            }
            override fun available(versionCode: Int, versionName: String) = error("No build was published")
            override fun message(message: String) { errors += message }
            override fun kit() = Kit(activity, true)
            override fun beforeInstall(done: (Boolean) -> Unit) = error("An interrupted build must never trigger installation")
        }
        AppUpdates(activity, host).use { updates ->
            updates.onResume()
            updates.build()
            updates.build()
            assertTrue(submitted.await(10, TimeUnit.SECONDS))
            updates.onPause()
            first.join(10_000)
            assertFalse(first.isAlive)
            shadowOf(Looper.getMainLooper()).idleFor(30, TimeUnit.SECONDS)
            assertEquals(1, calls.size)
            updates.onResume()
            awaitResult { errors.isNotEmpty() }
            assertEquals(listOf("android_build", "android_build_status"), calls.map { it.getString("op") })
            assertEquals(calls[0].getString("request_id"), calls[1].getString("request_id"))
            assertTrue(errors.single().contains("interrupted"))
        }
    }

    @Test fun reopeningRecoversOnlyByReceiptAndOffersTheFinishedBuild() {
        val calls = java.util.concurrent.CopyOnWriteArrayList<JSONObject>()
        var key: String? = null
        var announced = false
        val host = object : AppUpdates.Host {
            override fun loadBuild(done: (String?) -> Unit) = done(key)
            override fun saveBuild(id: String?, done: (Boolean) -> Unit) { key = id; done(true) }
            override fun request(body: JSONObject): JSONObject {
                calls += body
                val metadata = JSONObject().put("sha256", "a".repeat(64)).put("version_code", Int.MAX_VALUE)
                return when (body.getString("op")) {
                    "android_build" -> JSONObject().put("status", "queued")
                    "android_build_status" -> metadata.put("status", "ready")
                    "android_update" -> metadata.put("status", "available").put("size", 32).put("version_name", "Next")
                    else -> error("A recovered build must wait for an Install tap")
                }
            }
            override fun available(versionCode: Int, versionName: String) { announced = true }
            override fun beforeInstall(done: (Boolean) -> Unit) = error("No automatic install after close")
            override fun message(message: String) = error("Unexpected update message")
            override fun kit() = Kit(activity, true)
        }
        AppUpdates(activity, host).use { updates ->
            updates.onResume()
            updates.build()
            awaitResult { calls.isNotEmpty() }
            updates.onPause()
        }
        val id = calls.first().getString("request_id")
        assertEquals(id, key)
        AppUpdates(activity, host).use { updates ->
            updates.onResume()
            awaitResult { announced }
            assertEquals(listOf("android_build", "android_build_status", "android_update"),
                calls.map { it.getString("op") })
            assertEquals(id, calls[1].getString("request_id"))
            assertNull(key)
        }
    }

    @Test fun pendingInstallerConfirmationWaitsForForegroundAndIgnoresOtherSessions() {
        val messages = mutableListOf<String>()
        val host = object : AppUpdates.Host {
            override fun request(body: JSONObject): JSONObject = error("No network")
            override fun available(versionCode: Int, versionName: String) = error("No download")
            override fun message(message: String) { messages.add(message) }
            override fun kit() = Kit(activity, true)
        }
        val receiver = AppUpdates.InstallReceiver()
        fun status(value: Int) = Intent("io.github.jx3yang.nightwire.INSTALL_RESULT")
            .putExtra("io.github.jx3yang.nightwire.INSTALL_SESSION", 81)
            .putExtra(PackageInstaller.EXTRA_STATUS, value)
        AppUpdates(activity, host).use { updates ->
            updates.onResume()
            updates.onPause()
            val fakePrompt = Intent(activity, Activity::class.java).setAction("mock-confirmation")
            receiver.onReceive(activity, status(PackageInstaller.STATUS_PENDING_USER_ACTION)
                .putExtra(Intent.EXTRA_INTENT, fakePrompt))
            assertNull(shadowOf(activity).nextStartedActivity)
            updates.onResume()
            assertEquals("mock-confirmation", shadowOf(activity).nextStartedActivity?.action)
            receiver.onReceive(activity, status(PackageInstaller.STATUS_SUCCESS)
                .putExtra(PackageInstaller.EXTRA_SESSION_ID, 82))
            assertTrue(messages.isEmpty())
            receiver.onReceive(activity, status(PackageInstaller.STATUS_FAILURE_ABORTED))
            assertEquals(listOf("Update cancelled."), messages)
        }
    }

    @Test fun backgroundCheckCoalescesWithoutOpeningTheInstaller() {
        val calls = AtomicInteger()
        val versions = mutableListOf<Int>()
        val host = object : AppUpdates.Host {
            override fun request(body: JSONObject): JSONObject {
                assertEquals("android_update", body.getString("op"))
                calls.incrementAndGet()
                return JSONObject().put("status", "available").put("sha256", "b".repeat(64))
                    .put("version_name", "Next").put("version_code", Int.MAX_VALUE).put("size", 50)
            }
            override fun available(versionCode: Int, versionName: String) {
                assertEquals(Looper.getMainLooper(), Looper.myLooper())
                versions += versionCode
            }
            override fun message(message: String) = error("Silently checking")
            override fun kit(): Kit = error("No dialog until tapped")
            override fun beforeInstall(done: (Boolean) -> Unit) = error("No install until tapped")
        }
        AppUpdates(activity, host).use { updates ->
            updates.onResume()
            repeat(4) { updates.check(false) }
            awaitResult { versions.isNotEmpty() }
            updates.check(false)
            assertEquals(1, calls.get())
            assertEquals(listOf(Int.MAX_VALUE), versions)
        }
    }
}
