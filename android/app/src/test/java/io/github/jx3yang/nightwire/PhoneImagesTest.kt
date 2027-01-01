package io.github.jx3yang.nightwire

import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.util.Base64

class PhoneImagesTest {
    @Test fun pictureRequestsHaveOnlyTranscriptCoordinates() {
        val entry = JSONObject().put("op", "picture").put("id", "child:a:b")
            .put("mid", "past:message").put("index", 0).put("request_id", "discard")
        val safe = PhoneImages.picture(entry)
        assertEquals(setOf("op", "id", "mid", "index"), safe.keys().asSequence().toSet())
        assertEquals("child:a:b", safe.getString("id"))
        assertEquals("past:message", safe.getString("mid"))
        assertEquals(0, safe.getInt("index"))
        val hash = "90".repeat(32) + ".webp"
        val stored = PhoneImages.picture(entry.put("stored", hash))
        assertEquals(setOf("op", "id", "stored"), stored.keys().asSequence().toSet())
        assertEquals(hash, stored.getString("stored"))
        assertThrows(IllegalArgumentException::class.java) {
            PhoneImages.picture(entry.put("stored", "../$hash"))
        }
        entry.remove("stored")
        for (bad in listOf(-1, "2", 1.5, false))
            assertThrows(IllegalArgumentException::class.java) {
                PhoneImages.picture(entry.put("index", bad))
            }
        assertThrows(IllegalArgumentException::class.java) {
            PhoneImages.picture(entry.put("index", 1).put("op", "stop"))
        }
    }

    @Test fun onlyDiscordAttachmentUrlsBypassThePairedHost() {
        val path = "/attachments/1/2/My%20photo.png?width=512"
        for (host in listOf("cdn.discordapp.com", "media.discordapp.net"))
            assertEquals(host, PhoneImages.discord("https://$host$path").host)
        for (link in listOf(
            "http://cdn.discordapp.com$path", "https://cdn.discordapp.com.evil.test$path",
            "https://cdn.discordapp.com@host.test$path", "https://user@cdn.discordapp.com$path",
            "https://cdn.discordapp.com:444$path", "https://cdn.discordapp.com/api",
            "https://cdn.discordapp.com/attachments/%2E%2E/api", "https://127.0.0.1$path",
            "file:/tmp/file.png"
        )) assertThrows(IllegalArgumentException::class.java) { PhoneImages.discord(link) }
    }

    @Test fun decodesSplitBlocksWithoutChangingOriginalBytes() {
        for (size in listOf(1, 2, 3, 49151, 49152, 49153, 98309)) {
            val original = ByteArray(size) { (it * 43).toByte() }
            val bytes = ByteArrayOutputStream()
            PhoneImages.unpack(Base64.getEncoder().encodeToString(original)) { bytes.write(it) }
            assertArrayEquals(original, bytes.toByteArray())
        }
        for (bad in listOf("", "YWJ", "!!!=", "AAAA".repeat(16383) + "YQ==YQ=="))
            assertThrows(IllegalArgumentException::class.java) { PhoneImages.unpack(bad) {} }
    }

    @Test fun downsamplingHandlesPortraitPanoramaAndSmallOriginals() {
        assertEquals(960 to 1280, PhoneImages.targetSize(3000, 4000, 1280))
        assertEquals(2400 to 1, PhoneImages.targetSize(Int.MAX_VALUE, 1, 2400))
        assertEquals(120 to 20, PhoneImages.targetSize(120, 20, 640))
        assertThrows(IllegalArgumentException::class.java) { PhoneImages.targetSize(400, 0, 2400) }
    }

    @Test fun untrustedNamesAreLabelsOnlyAndConvertedPhotosUseJpeg() {
        assertEquals("A day.jpeg", PhoneImages.fileName("A day.jpeg", "jpg"))
        assertEquals("Day 1.jpg", PhoneImages.fileName("Day 1.HEIC", "jpg"))
        assertEquals("Image.png", PhoneImages.fileName(null, "png"))
        for (bad in listOf("../here.png", "..\\here.png", "bad\nlabel.png", "💎".repeat(70)))
            assertEquals("Image.png", PhoneImages.fileName(bad, "png"))
    }
}
