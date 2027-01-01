package io.github.jx3yang.nightwire

import android.content.ClipData
import android.content.ClipboardManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Looper
import android.text.method.PasswordTransformationMethod
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.EditText
import android.widget.TextView
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowDialog
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PhoneMenusTest {
    // Attach an Activity context without starting MainActivity's real storage and host controller.
    class Harness : MainActivity() {
        val requested = CountDownLatch(1)
        var requestThread: Thread? = null
        var operation = ""
        var origin = ""
        override fun connect(machine: Machine) = Transport { body ->
            operation = body.getString("op")
            origin = machine.origin
            requestThread = Thread.currentThread()
            requested.countDown()
            throw Rejected(401)
        }
    }

    private fun harness() = Robolectric.buildActivity(Harness::class.java).get().apply { k = Kit(this, false) }
    private fun View.tree(): Sequence<View> = sequence {
        yield(this@tree)
        if (this@tree is ViewGroup) {
            for (i in 0 until childCount) yieldAll(getChildAt(i).tree())
        }
    }
    private fun View.label(value: String) = tree().filterIsInstance<TextView>().first { it.text == value }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    @Config(sdk = [35], qualifiers = "en-rUS-w390dp-h844dp-xhdpi")
    fun welcomeShowsNoSecretsAndOnlyAcceptsPrivateHostOrigins() {
        val a = harness()
        val menus = PhoneMenus(a)
        val view = menus.welcome()
        System.getProperty("nightwire.output")?.let { path ->
            fun spec(dp: Int) = View.MeasureSpec.makeMeasureSpec(a.k.dp(dp), View.MeasureSpec.EXACTLY)
            view.measure(spec(390), spec(844))
            view.layout(0, 0, view.measuredWidth, view.measuredHeight)
            view.viewTreeObserver.dispatchOnPreDraw()
            val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
            try {
                view.draw(Canvas(bitmap))
                File(path, "phone-welcome.png").outputStream().use {
                    assertTrue(bitmap.compress(Bitmap.CompressFormat.PNG, 100, it))
                }
            } finally {
                bitmap.recycle()
            }
        }
        assertTrue(view.label("Scan QR code").isEnabled)
        view.label("Enter address and key instead").performClick()
        val fields = view.tree().filterIsInstance<EditText>().toList()
        assertEquals(2, fields.size)
        val address = fields.last()
        address.setText("https://pc.private.ts.net:8443/?key=never")
        view.label("Continue").performClick()
        assertNotNull(address.error)
        assertEquals(1L, a.requested.count)
        assertTrue(a.profile.machines.isEmpty())
        menus.dismiss()
    }

    @Test fun clipboardReadNeedsATapAndOnlyAListCheckRunsBeforePairing() {
        val a = harness()
        val menus = PhoneMenus(a)
        val clipboard = a.getSystemService(ClipboardManager::class.java)!!
        val fake = "c".repeat(64)
        clipboard.setPrimaryClip(ClipData.newPlainText("Fixture", fake))
        val view = menus.welcome()
        view.label("Enter address and key instead").performClick()
        view.tree().filterIsInstance<EditText>().last().setText("https://PC.PRIVATE.TS.NET:8443/")
        view.label("Continue").performClick()
        val dialog = ShadowDialog.getLatestDialog() as ChatSheet
        assertTrue(dialog.window!!.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
        assertNotNull(dialog.body.label("https://pc.private.ts.net:8443"))
        val key = dialog.body.tree().filterIsInstance<EditText>().single()
        assertFalse(key.isSaveEnabled)
        assertTrue(key.transformationMethod is PasswordTransformationMethod)
        assertEquals(View.IMPORTANT_FOR_AUTOFILL_NO, key.importantForAutofill)
        assertEquals(0, key.length())
        dialog.body.label("Paste key").performClick()
        assertEquals(64, key.length())
        assertEquals(1L, a.requested.count)
        dialog.body.label("Pair PC").performClick()
        assertTrue(a.requested.await(5, TimeUnit.SECONDS))
        a.requestThread!!.join(5000)
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals("list", a.operation)
        assertEquals("https://pc.private.ts.net:8443", a.origin)
        assertTrue(a.requestThread !== Looper.getMainLooper().thread)
        assertTrue(a.profile.machines.isEmpty())
        assertNotNull(dialog.body.label("Try again"))
        menus.dismiss()
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals(0, key.length())
    }

    @Test fun scannedCodeRequiresConfirmationAndAnExpiredTicketOffersAnotherScan() {
        val activity = harness()
        val menus = PhoneMenus(activity)
        val ticket = "C".repeat(64)
        assertFalse(menus.scanned("https://example.org/"))
        assertTrue(menus.scanned("NW1 HTTPS://PC.EXAMPLE.TS.NET:8443 $ticket"))
        val dialog = ShadowDialog.getLatestDialog() as ChatSheet
        assertTrue(dialog.window!!.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0)
        assertEquals(1L, activity.requested.count)
        assertNotNull(dialog.body.label("https://pc.example.ts.net:8443"))
        assertFalse(dialog.body.tree().any { it is EditText || it is TextView && it.text.contains(ticket, true) })
        dialog.body.label("Pair PC").performClick()
        assertTrue(activity.requested.await(5, TimeUnit.SECONDS))
        activity.requestThread!!.join(5000)
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals("phone_accept",activity.operation)
        assertTrue(activity.profile.machines.isEmpty())
        assertNotNull(dialog.body.label("Scan again"))
        menus.dismiss()
    }

    @Test fun cameraPermissionIsRequestedOnlyAfterTappingScanAndDenialKeepsManualPairing() {
        val activity = harness()
        val menus = PhoneMenus(activity)
        val welcome = menus.welcome()
        val shadow = shadowOf(activity)
        assertEquals(null, shadow.lastRequestedPermission)
        welcome.label("Scan QR code").performClick()
        val req = shadow.lastRequestedPermission
        assertEquals(PhoneMenus.CAMERA_REQUEST, req.requestCode)
        assertEquals(listOf(android.Manifest.permission.CAMERA), req.requestedPermissions.toList())
        menus.cameraPermissionResult()
        val dialog = ShadowDialog.getLatestDialog() as ChatSheet
        (dialog.body.label("Enter address and key").parent as View).performClick()
        val manual = ShadowDialog.getLatestDialog() as ChatSheet
        assertNotNull(manual.body.label("Tailscale HTTPS address"))
        assertEquals(1L, activity.requested.count)
        menus.dismiss()
    }

    @Test fun dismissingTheShareDestinationDoesNotAcceptAnything() {
        val menus = PhoneMenus(harness())
        var accepted: Boolean? = null
        menus.offerShare(true) { accepted = it }
        menus.dismiss()
        assertEquals(null, accepted)
        menus.offerShare(true) { accepted = it }
        val dialog = ShadowDialog.getLatestDialog() as ChatSheet
        (dialog.body.label("Current session").parent as View).performClick()
        assertEquals(true, accepted)
    }
}
