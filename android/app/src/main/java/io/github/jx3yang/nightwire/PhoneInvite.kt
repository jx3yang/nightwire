package io.github.jx3yang.nightwire

import org.json.JSONObject
import java.io.IOException
import java.security.MessageDigest
import java.security.SecureRandom

/** The QR is plain Nightwire data, never a URL, an Intent or a permanent key. */
internal class PhoneInvite private constructor(val origin: String, private val ticket: String) {
    companion object {
        private val format = Regex("NW1 ([A-Z0-9.:/-]{1,276}) ([0-9A-F]{64})")

        fun parse(text: String): PhoneInvite? {
            if (text.length > 350) return null
            val match = format.matchEntire(text) ?: return null
            val url = match.groupValues[1].lowercase()
            val origin = runCatching { Machine.normalize(url) }.getOrNull() ?: return null
            if (url != origin) return null
            return PhoneInvite(origin, match.groupValues[2].lowercase())
        }

        private fun hex(bytes: ByteArray) = buildString(bytes.size * 2) {
            val digits = "0123456789abcdef"
            for (b in bytes) {
                append(digits[(b.toInt() ushr 4) and 15])
                append(digits[b.toInt() and 15])
            }
        }
    }

    fun prepare(name: String, previous: Machine?): Registration {
        require(previous == null || origin == previous.origin)
        val key = hex(ByteArray(32).also { SecureRandom().nextBytes(it) })
        val device = if (previous == null) Machine.create(name, origin, key)
            else Machine.create(previous.name, origin, key, previous.id)
        val fingerprint = hex(MessageDigest.getInstance("SHA-256").digest(key.toByteArray()))
        return Registration(device, Machine.create(name, origin, ticket), fingerprint)
    }

    class Registration(val device: Machine, private val invitation: Machine, private val fingerprint: String) {
        private var accepted = false
        private var uncertain = false

        /** A response can be lost after enrollment. Try the new key first on a retry.
         * Never replay a successful exchange when only the list check failed. */
        fun verify(call: (Machine, JSONObject) -> JSONObject): JSONObject {
            if (uncertain) {
                try {
                    return call(device, operation("list")).also { accepted = true; uncertain = false }
                } catch (e: Rejected) {
                    if (e.code != 401) throw e
                    uncertain = false
                }
            }
            if (!accepted) {
                val result = try {
                    call(invitation, operation("phone_accept").put("fingerprint", fingerprint))
                } catch (e: Rejected) {
                    if (e.code == 401 || e.code == 404) throw InvalidInvite()
                    throw e
                } catch (e: IOException) {
                    uncertain = true
                    throw e
                }
                if (result.opt("paired") != true) throw InvalidInvite()
                accepted = true
            }
            return call(device, operation("list"))
        }
    }
}

internal class InvalidInvite : IOException()
