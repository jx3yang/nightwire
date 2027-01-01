package io.github.jx3yang.nightwire

import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.IOException
import java.nio.ByteBuffer
import java.security.MessageDigest

class PhoneInviteTest {
    private val ticket = "3A".repeat(32)
    private val raw = "NW1 HTTPS://STUDIO.EXAMPLE.TS.NET:8443 $ticket"
    private val invite = requireNotNull(PhoneInvite.parse(raw))
    private fun list() = JSONObject().put("sessions", JSONArray())

    @Test fun exactVersionCanonicalOriginAndTicketAreRequired() {
        assertEquals("https://studio.example.ts.net:8443", invite.origin)
        assertFalse(invite.toString().contains(ticket))
        for (text in listOf(raw+"\n",raw+" ",raw.lowercase(),raw.dropLast(1),raw+"A",raw.replace("NW1", "NW2"),
            raw.replace(ticket,"Z".repeat(64)), "HTTPS://PC.EXAMPLE.TS.NET/?KEY=$ticket", "A".repeat(5000))) {
            assertNull(PhoneInvite.parse(text))
        }
        for (bad in listOf("HTTP://PC.EXAMPLE.TS.NET","HTTPS://EXAMPLE.COM","HTTPS://PC.TS.NET",
            "HTTPS://USER@PC.EXAMPLE.TS.NET","HTTPS://PC.EXAMPLE.TS.NET:443","HTTPS://PC.EXAMPLE.TS.NET#",
            "HTTPS://PC.EXAMPLE.TS.NET/?KEY=BAD","HTTPS://PC.EXAMPLE.TS.NET/PATH","HTTPS://PC.EXAMPLE.TS.NET:65536")) {
            assertNull(PhoneInvite.parse("NW1 $bad $ticket"))
        }
    }

    @Test fun noOriginalCredentialCrossesTheEnrollmentBoundaryAndRePairingKeepsDraftIdentity() {
        val original = Machine.create("My PC",invite.origin,"b".repeat(64))
        val attempt = invite.prepare("studio", original)
        assertEquals(original.id,attempt.device.id)
        assertEquals("My PC",attempt.device.name)
        val fresh = attempt.device.encode().getString("key")
        assertNotEquals(original.encode().getString("key"), fresh)
        assertNotEquals(ticket.lowercase(),fresh)
        val calls = mutableListOf<String>()
        attempt.verify { machine, body ->
            val op = body.getString("op")
            calls += op
            assertEquals(invite.origin, machine.origin)
            if (op == "phone_accept") {
                assertEquals("/v1/pair",SessionTransport.path(op))
                assertEquals(ticket.lowercase(),machine.encode().getString("key"))
                val digest = MessageDigest.getInstance("SHA-256").digest(fresh.toByteArray())
                assertEquals(digest.joinToString("") { "%02x".format(it) },body.getString("fingerprint"))
                assertFalse(body.toString().contains(fresh))
                assertFalse(body.toString().contains(ticket.lowercase()))
                JSONObject().put("paired",true)
            } else {
                assertEquals("/v1",SessionTransport.path(op))
                assertSame(attempt.device,machine)
                list()
            }
        }
        assertEquals(listOf("phone_accept","list"),calls)
        val other = Machine.create("Other","https://other.example.ts.net","a".repeat(64))
        assertThrows(IllegalArgumentException::class.java) { invite.prepare("studio",other) }
    }

    @Test fun retriesCheckTheFreshCredentialBeforeRepeatingAnUncertainAction() {
        val attempt = invite.prepare("Studio",null)
        assertThrows(IOException::class.java) { attempt.verify { _, _ -> throw IOException() } }
        attempt.verify { machine, body ->
            assertSame(attempt.device,machine)
            assertEquals("list",body.getString("op"))
            list()
        }
        val second = invite.prepare("Studio",null)
        assertThrows(IOException::class.java) {
            second.verify { _, body ->
                if (body.getString("op") == "list") throw IOException()
                JSONObject().put("paired",true)
            }
        }
        second.verify { machine, body ->
            assertSame(second.device,machine)
            assertEquals("list",body.getString("op"))
            list()
        }
    }

    @Test fun rejectedOrMalformedExchangeNeverStartsReadingSessions() {
        for (status in listOf(401,404,200)) {
            val attempt = invite.prepare("Studio",null)
            assertThrows(InvalidInvite::class.java) {
                attempt.verify { _, body ->
                    assertEquals("phone_accept",body.getString("op"))
                    if (status != 200) throw Rejected(status)
                    JSONObject().put("paired","true")
                }
            }
        }
    }

    @Test fun scansRotatedPaddedCameraPlanesAndIgnoresEmptyAndTruncatedFrames() {
        val matrix = QRCodeWriter().encode(raw,BarcodeFormat.QR_CODE,400,400)
        val height = 400
        val stride = 648
        val decoder = QrDecoder()
        val pixels = ByteArray(stride*height+7) { 0xff.toByte() }
        assertNull(decoder.decode(ByteBuffer.wrap(pixels),640,height,stride))
        for (turn in 0..3) {
            for (y in 0 until height) for (x in 0 until height) {
                pixels[7 + stride*y + x + 120] = if (matrix[x,y]) 0 else 0xff.toByte()
            }
            val plane = ByteBuffer.wrap(pixels).apply { position(7) }
            assertEquals(raw,decoder.decode(plane,640,height,stride))
            matrix.rotate90()
        }
        assertNull(decoder.decode(ByteBuffer.wrap(pixels,0,100),640,height,stride))
    }

    @Test fun decodeRustDesktopRendersWhenSupplied() {
        val directory = System.getenv("NIGHTWIRE_CLIENT_SNAPSHOTS") ?: return
        for (name in listOf("pair-phone", "pair-compact")) {
            val image = javax.imageio.ImageIO.read(java.io.File(directory, "$name.png"))
            val pixels = ByteBuffer.allocate(image.width * image.height)
            for (y in 0 until image.height) for (x in 0 until image.width) {
                pixels.put((image.getRGB(x,y) shr 8).toByte())
            }
            pixels.flip()
            val text = QrDecoder().decode(pixels, image.width, image.height, image.width)
            assertEquals("NW1 HTTPS://STUDIO.EXAMPLE.TS.NET:8443 " + "A".repeat(64), text)
            assertNotNull(PhoneInvite.parse(requireNotNull(text)))
        }
    }
}
