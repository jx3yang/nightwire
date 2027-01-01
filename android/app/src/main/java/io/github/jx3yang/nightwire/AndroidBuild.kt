package io.github.jx3yang.nightwire

import org.json.JSONObject
import java.util.UUID

/** One deliberate tap, one build request. A lost ACK only triggers status reads. */
internal class AndroidBuild private constructor(val key: String, recovered: Boolean) {
    constructor() : this(UUID.randomUUID().toString().replace("-", ""), false)

    companion object {
        // A recovered receipt can only check a previous job. It cannot authorize
        // another build or an unattended install after reopening the app.
        fun recover(key: String?): AndroidBuild? = key?.takeIf { it.matches(Regex("[0-9a-f]{32}")) }
            ?.let { AndroidBuild(it, true) }
    }

    private var submitted = recovered
    var installWhenReady = !recovered

    sealed interface State
    class Waiting(val text: String, val delayMs: Long = 3500) : State
    class Failed(val message: String) : State
    class Ready(val release: AppUpdates.Release) : State

    fun poll(request: (JSONObject) -> JSONObject, installed: () -> Long): State {
        val op = if (submitted) "android_build_status" else "android_build"
        submitted = true
        val receipt = request(JSONObject().put("op", op).put("request_id", key))
        return when (receipt.opt("status")) {
            "queued" -> Waiting("Waiting for the PC to start the build…")
            "building" -> Waiting("Building and testing the Android app…")
            "ready" -> {
                val release = AppUpdates.Release.parse(request(JSONObject().put("op", "android_update")))
                val code = receipt.opt("version_code")
                if (release == null || receipt.opt("sha256") != release.hash ||
                    (code != release.code && code != release.code.toLong()))
                    Failed("This build is no longer published. Check for updates to review the latest version.")
                else if (release.code <= installed())
                    Failed("This build isn’t newer than your installed version.")
                else Ready(release)
            }
            "busy" -> Failed("Another build is running. Check for updates when it finishes.")
            "unavailable" -> Failed("Builds require full host access on the original signing PC.")
            "unknown" -> Failed("The PC has no record of this build request. Try again.")
            "interrupted" -> Failed("The build was interrupted. Your installed version is unchanged.")
            else -> Failed("The Android build failed. Check the build results on the PC.")
        }
    }
}
