package io.github.jx3yang.nightwire

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.KeyStore
import java.util.concurrent.Executors
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal data class Profile(
    val machines: List<Machine> = emptyList(), val selected: String = "",
    val blue: Boolean = false, val last: Location? = null
) {
    val current get() = machines.firstOrNull { it.id == selected } ?: machines.firstOrNull()
    fun encode() = JSONObject().put("machines", JSONArray().apply { machines.forEach { put(it.encode()) } })
        .put("selected", selected).put("blue", blue).also { obj ->
            last?.let {
                obj.put("id", it.id).put("folder", it.folder).put("discord", it.discord)
            }
        }
    companion object {
        fun decode(o: JSONObject): Profile {
            val machines = buildList { o.getJSONArray("machines").eachObject { add(Machine.decode(it)) } }
            val last = o.chatString("id").takeIf { it.isNotBlank() }?.let {
                Location(it, o.chatString("folder"), o.optBoolean("discord"))
            }
            return Profile(machines, o.chatString("selected"), o.optBoolean("blue"), last)
        }
    }
}

/** Drafts are scoped to one host and one conversation. A retry records a
 * request ID and target, never an instruction to dispatch work on startup. */
internal class Draft(val text: String = "", val images: JSONArray = JSONArray(), val retry: Pending? = null) {
    val empty get() = text.isEmpty() && images.length() == 0
    fun without(sent: Pending): Draft {
        val original = sent.body.chatString("prompt")
        val remaining = JSONArray()
        val attachments = sent.body.optJSONArray("images")
        val consumed = mutableSetOf<Int>()
        images.eachObject { image ->
            val match = (0 until (attachments?.length() ?: 0)).firstOrNull { i ->
                i !in consumed && attachments?.optJSONObject(i).chatString("data") == image.chatString("data") &&
                    attachments?.optJSONObject(i).chatString("name") == image.chatString("name")
            }
            if (match == null) remaining.put(image) else consumed.add(match)
        }
        return Draft(text.removePrefix(original), remaining)
    }
}

/** No plaintext preferences, key backups or plaintext transcripts. All IO and
 * Android Keystore operations run serially off the main thread, even on rotation. */
internal class PhoneStore(private val root: File, private val keySource: () -> SecretKey = ::deviceKey) {
    constructor(context: Context) : this(File(context.noBackupFilesDir, "nightwire"))
    private val key by lazy(keySource)
    private fun file(name: String) = File(root, name)
    private fun seal(name: String, data: ByteArray) {
        if (!root.exists()) check(root.mkdirs() || root.isDirectory)
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, key)
        c.updateAAD(name.toByteArray())
        val dest = file(name)
        val temp = File.createTempFile("write-", ".tmp", root)
        try {
            check(c.iv.size == 12)
            temp.outputStream().use { out ->
                out.write(c.iv)
                out.write(c.doFinal(data))
                out.fd.sync()
            }
            // AtomicFile can report a rename failure only in logcat. Do not
            // discard the prior image blobs unless replacing metadata succeeded.
            Files.move(temp.toPath(), dest.toPath(),
                StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
        } finally { temp.delete() }
    }
    private fun open(name: String): ByteArray {
        val bytes = file(name).readBytes()
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes, 0, 12))
        c.updateAAD(name.toByteArray())
        return c.doFinal(bytes, 12, bytes.size - 12)
    }

    fun profile(): Profile = if (file("profile").exists()) Profile.decode(JSONObject(String(open("profile")))) else Profile()
    fun save(profile: Profile) = seal("profile", profile.encode().toString().toByteArray())

    private fun prefix(host: Machine) = host.id + "."
    private fun previewFile(host: Machine, target: Location) =
        prefix(host) + "preview-" + digestId(host.origin + "|" + target.key + "|" + target.discord)

    fun preview(host: Machine, target: Location): JSONObject? {
        val name = previewFile(host, target)
        val saved = file(name)
        if (!saved.isFile) return null
        if (System.currentTimeMillis() - saved.lastModified() !in 0L..86_400_000L ||
            saved.length() > 98_304 + 28) {
            saved.delete()
            return null
        }
        return JSONObject(String(open(name), Charsets.UTF_8))
    }

    fun savePreview(host: Machine, target: Location, data: JSONObject?) {
        val name = previewFile(host, target)
        val bytes = data?.toString()?.toByteArray()
        if (bytes == null || bytes.size > 98_304) {
            file(name).delete()
            return
        }
        seal(name, bytes)
        root.listFiles()?.filter { it.name.startsWith(prefix(host) + "preview-") && it.name != name }
            ?.sortedByDescending { it.lastModified() }?.drop(15)?.forEach { it.delete() }
    }
    private fun job(host: Machine) = prefix(host) + "job-" + digestId(host.origin)

    // The only persisted update state is a receipt. Reopening an app can
    // check its status, but it can't submit another build or approve an APK.
    fun loadBuild(host: Machine): String? {
        val name = job(host)
        if (!file(name).exists()) return null
        return String(open(name), Charsets.US_ASCII).also { require(receipt.matches(it)) }
    }
    fun saveBuild(host: Machine, id: String?) {
        val name = job(host)
        if (id == null) {
            val f = file(name)
            check(!f.exists() || f.delete())
        } else {
            require(receipt.matches(id))
            seal(name, id.toByteArray(Charsets.US_ASCII))
        }
    }

    private fun name(host: Machine, target: Location) = prefix(host) + digestId(target.key)
    fun forget(host: Machine) {
        root.listFiles()?.filter { it.name.startsWith(prefix(host)) }?.forEach { it.delete() }
    }

    fun load(host: Machine, target: Location): Draft {
        val name = name(host, target)
        if (!file(name).exists()) return Draft()
        val raw = JSONObject(String(open(name)))
        val text = raw.getString("text")
        val pictures = JSONArray()
        raw.optJSONArray("images").eachObject {
            val key = it.getString("blob")
            require(key.matches(Regex("[a-f0-9]{64}")))
            pictures.put(JSONObject().put("name", it.getString("name"))
                .put("data", String(open("$name.$key"), Charsets.US_ASCII)))
        }
        val retry = raw.optJSONObject("pending")?.let {
            it.put("prompt", text)
            if (pictures.length() > 0) it.put("images", pictures)
            Pending(it)
        }
        return Draft(text, pictures, retry)
    }

    // Use separate immutable image blobs. Typing a letter never re-encrypts
    // the whole image tray. Commit metadata last so an interrupted save stays readable.
    fun save(host: Machine, target: Location, draft: Draft) {
        val name = name(host, target)
        val keep = mutableSetOf<String>()
        if (draft.empty) file(name).delete()
        else {
            val raw = JSONObject().put("text", draft.text)
            val images = JSONArray()
            draft.images.eachObject { image ->
                val data = image.getString("data")
                val hash = hashes.getOrPut(image) { digestId(data) }
                val path = "$name.$hash"
                keep += path
                if (!file(path).exists()) seal(path, data.toByteArray(Charsets.US_ASCII))
                images.put(JSONObject().put("name", image.getString("name")).put("blob", hash))
            }
            raw.put("images", images)
            draft.retry?.takeIf { it.sameDraft(draft.text, draft.images) }?.let { raw.put("pending", it.metadata()) }
            seal(name, raw.toString().toByteArray())
        }
        root.listFiles()?.forEach {
            if (it.name.startsWith("$name.") && it.name !in keep && it.name.substringAfterLast('.').length == 64)
                it.delete()
        }
    }

    private val hashes = java.util.WeakHashMap<JSONObject, String>()
    companion object {
        val io = Executors.newSingleThreadExecutor { task -> Thread(task, "Nightwire private storage") }
        private val receipt = Regex("[a-f0-9]{32}")
        private fun deviceKey(): SecretKey {
            val alias = "nightwire.pairings.v1"
            val keys = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            (keys.getKey(alias, null) as? SecretKey)?.let { return it }
            return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
                init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build())
                generateKey()
            }
        }
    }
}
