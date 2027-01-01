package io.github.jx3yang.nightwire

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.ByteArrayOutputStream

class TransportTest {
    private fun bytes(data: JSONObject, limit: Int = 4 * 1024 * 1024): ByteArray {
        val body = JsonBody(data, limit)
        return ByteArrayOutputStream().also(body::writeTo).toByteArray().also { assertEquals(body.size, it.size) }
    }
    @Test fun imagesAreWrittenOnceAndUtf8LengthIsExactEvenAcrossMultipleOutputBuffers() {
        val images = JSONArray()
        for (payload in listOf("+/8=", "aGVsbG8=", "/+/+".repeat(32000))) {
            images.put(JSONObject().put("name", "📎 quote\".png").put("data", payload))
        }
        val message = operation("steer_images", "linked:5").put("images", images).put("prompt", "3.141 π\n👋")
            .put("steer", "active").requestId()
        val data = bytes(message)
        val sent = JSONObject(String(data))
        assertEquals(message.getString("prompt"), sent.getString("prompt"))
        assertEquals(message.getString("request_id"), sent.getString("request_id"))
        assertEquals("active", sent.getString("steer"))
        assertEquals(images.toString(), sent.getJSONArray("images").toString())
        assertArrayEquals(data, bytes(message, data.size))
        assertThrows(TooLarge::class.java) { bytes(message, data.size - 1) }
    }
    @Test fun invalidBase64CannotModifyTheRequestOrRedirectItToAnotherChat() {
        val images = JSONArray().put(JSONObject().put("name","demo").put("data", "AAA\""))
        assertThrows(IllegalArgumentException::class.java) { bytes(operation("send_images").put("images", images)) }
    }
    @Test fun onlyPictureRequestsUseTheLargerEndpointAndResponseLimitsApplyBeforeParsing() {
        for (op in listOf("picture","steer_images","send_images")) assertTrue(SessionTransport.isPicture(op))
        for (op in listOf("send","events","read","steer","android_apk","list","organize")) {
            assertFalse(SessionTransport.isPicture(op))
            assertEquals(op, JSONObject(String(bytes(operation(op)))).getString("op"))
        }
        val bytes = "👋".toByteArray()
        assertEquals("👋", SessionTransport.readBounded(bytes.inputStream(), 4))
        assertThrows(TooLarge::class.java) { SessionTransport.readBounded(bytes.inputStream(), 3) }
    }
}
