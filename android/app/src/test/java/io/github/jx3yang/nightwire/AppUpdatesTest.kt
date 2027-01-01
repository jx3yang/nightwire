package io.github.jx3yang.nightwire

import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.security.MessageDigest
import java.util.Base64

class AppUpdatesTest {
    @get:Rule val tmp = TemporaryFolder()
    private val chunk = 512 * 1024
    private val bytes = ByteArray(chunk + 9) { (it * 31).toByte() }
    private val hash = MessageDigest.getInstance("SHA-256").digest(bytes)
        .joinToString("") { "%02x".format(it) }

    private fun manifest() = JSONObject().put("status", "available").put("size", bytes.size)
        .put("sha256", hash).put("version_name", "Build 3").put("version_code", 3)

    private fun reply(req: JSONObject): JSONObject {
        assertEquals("android_apk", req.getString("op"))
        assertEquals(hash, req.getString("sha256"))
        val offset = req.getInt("offset")
        val part = bytes.copyOfRange(offset, minOf(offset + chunk, bytes.size))
        return JSONObject().put("status", "available").put("sha256", hash).put("offset", offset)
            .put("data", Base64.getEncoder().encodeToString(part))
    }

    @Test fun acceptsOnlyPublishableManifests() {
        assertNull(AppUpdates.Release.parse(JSONObject().put("status", "unavailable")))
        assertEquals(3, AppUpdates.Release.parse(manifest())?.code)
        for ((key, value) in listOf(
            "status" to "redirect", "size" to -1, "size" to 268435457, "size" to 1.5,
            "sha256" to "../$hash", "sha256" to hash.uppercase(), "version_name" to "\n",
            "version_code" to 0, "version_code" to 4294967297L, "version_code" to "3",
            "notes" to "x".repeat(4097)
        )) assertThrows(IllegalArgumentException::class.java) {
            AppUpdates.Release.parse(manifest().put(key, value))
        }
    }

    @Test fun onlyTheSameAppWithAllOriginalSignersAndANewerVersionCanReplaceIt() {
        val release = requireNotNull(AppUpdates.Release.parse(manifest()))
        fun app(code: Long, name: String = "Build $code", id: String = "nightwire",
                signers: Set<String> = setOf("one", "two")) =
            AppUpdates.Identity(id, code, name, signers)
        release.verify(app(2), app(3, signers = setOf("two", "one")))
        for (bad in listOf(app(3, id = "other"), app(2), app(4), app(3, "other"),
            app(3, signers = setOf("one")), app(3, signers = setOf("one", "unknown")),
            app(3, signers = emptySet())))
            assertThrows(SecurityException::class.java) { release.verify(app(2), bad) }
        for (current in listOf(app(3), app(4), app(2, signers = emptySet())))
            assertThrows(SecurityException::class.java) { release.verify(current, app(3)) }
    }

    @Test fun exactOffsetsProgressAndDigest() {
        val file = tmp.newFile()
        val progress = mutableListOf<Int>()
        val offsets = mutableListOf<Int>()
        val release = requireNotNull(AppUpdates.Release.parse(manifest()))
        release.fetch(file, { req -> offsets += req.getInt("offset"); reply(req) }) { progress += it }
        assertEquals(listOf(0, chunk), offsets)
        assertEquals(listOf(99, 100), progress)
        assertArrayEquals(bytes, file.readBytes())
    }

    @Test fun abortsOnChangedReleaseMissingBytesOrWrongOrdinal() {
        val release = requireNotNull(AppUpdates.Release.parse(manifest()))
        for ((key, value) in listOf(
            "status" to "unavailable", "offset" to 0, "offset" to chunk.toString(),
            "sha256" to "a".repeat(64), "data" to "YQ=="
        )) assertThrows(IllegalArgumentException::class.java) {
            release.fetch(tmp.newFile(), { req ->
                reply(req).also { if (req.getInt("offset") == chunk) it.put(key, value) }
            }) {}
        }
    }

    @Test fun rejectsCorruptBytesEvenWhenEncodedLengthAndHostHashMatch() {
        val release = requireNotNull(AppUpdates.Release.parse(manifest()))
        bytes[4] = (bytes[4] + 1).toByte()
        assertThrows(SecurityException::class.java) {
            release.fetch(tmp.newFile(), ::reply) {}
        }
    }

    @Test fun dataHandedToInstallerMustStillMatchTheDownload() {
        val release = requireNotNull(AppUpdates.Release.parse(manifest()))
        val output = ByteArrayOutputStream()
        release.copyVerified(bytes.inputStream(), output)
        assertArrayEquals(bytes, output.toByteArray())
        for (invalid in listOf(bytes.copyOf(bytes.size - 1), bytes + 1.toByte(),
            bytes.clone().also { it[0] = 99 })) {
            output.reset()
            assertThrows(SecurityException::class.java) { release.copyVerified(invalid.inputStream(), output) }
        }
    }

    @Test fun restoredReceiptCanOnlyCheckTheOriginalJob() {
        for (bad in listOf(null, "b", "A".repeat(32), "../secret")) assertNull(AndroidBuild.recover(bad))
        val id = "5a".repeat(16)
        val job = requireNotNull(AndroidBuild.recover(id))
        assertEquals(false, job.installWhenReady)
        repeat(2) {
            val status = job.poll({ request ->
                assertEquals("android_build_status", request.getString("op"))
                assertEquals(id, request.getString("request_id"))
                JSONObject().put("status", "building")
            }) { 1 }
            assertEquals(AndroidBuild.Waiting::class.java, status.javaClass)
        }
    }

    @Test fun ambiguousBuildReceiptQueriesTheSameJobAndNeverBuildsTwice() {
        val job = AndroidBuild()
        val requests = mutableListOf<JSONObject>()
        val api = { body: JSONObject ->
            requests.add(body)
            when (requests.size) {
                1 -> throw java.io.IOException("Lost reply")
                2 -> JSONObject().put("status", "building")
                3 -> JSONObject().put("status", "ready").put("sha256", hash).put("version_code", 3)
                else -> manifest()
            }
        }
        assertThrows(java.io.IOException::class.java) { job.poll(api) { 2 } }
        assertEquals(AndroidBuild.Waiting::class.java, job.poll(api) { 2 }.javaClass)
        assertEquals(hash, (job.poll(api) { 2 } as AndroidBuild.Ready).release.hash)
        assertEquals(listOf("android_build", "android_build_status", "android_build_status", "android_update"),
            requests.map { it.getString("op") })
        val id = requests.first().getString("request_id")
        assertEquals(32, id.length)
        for (request in requests.take(3)) {
            assertEquals(2, request.length())
            assertEquals(id, request.getString("request_id"))
        }
    }

    @Test fun failedOrSupersededBuildsNeverAuthorizeInstallingAnUnrelatedRelease() {
        for (status in listOf("busy", "failed", "unavailable", "unknown", "interrupted")) {
            val result = AndroidBuild().poll({ body ->
                assertEquals("android_build", body.getString("op"))
                JSONObject().put("status", status)
            }) { 2 }
            assertEquals(AndroidBuild.Failed::class.java, result.javaClass)
        }
        for ((digest, code, previous) in listOf(Triple("0".repeat(64), 3, 2L),
            Triple(hash, 4, 2L), Triple(hash, 3, 3L))) {
            val result = AndroidBuild().poll({ body ->
                if (body.getString("op") == "android_update") manifest()
                else JSONObject().put("status", "ready").put("sha256", digest).put("version_code", code)
            }) { previous }
            assertEquals(AndroidBuild.Failed::class.java, result.javaClass)
        }
    }
}
