package io.github.jx3yang.nightwire

import android.content.ClipData
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PhoneShareTest {
    private val first = Uri.parse("content://photos/one.png")
    private val second = Uri.parse("content://photos/two.jpeg")
    private val file = Uri.parse("file:///private/photo.png")
    private val external = Uri.parse("https://files.invalid/a.png")

    private fun clip(vararg values: Uri) = ClipData("Images", arrayOf("image/png"),
        ClipData.Item(values.first())).also { clip ->
        values.drop(1).forEach { clip.addItem(ClipData.Item(it)) }
    }

    @Test fun plainTextSurvivesButArbitraryIntentsAndBadPayloadsAreIgnored() {
        val intent = Intent(Intent.ACTION_SEND).setType("text/plain")
            .putExtra(Intent.EXTRA_TEXT, "Draft\nsecond line")
            .putExtra("host", "ignored").putExtra("op", "send")
        assertEquals(Share("Draft\nsecond line", emptyList()), Share.from(intent))
        assertNull(Share.from(Intent(Intent.ACTION_VIEW, first).putExtra(Intent.EXTRA_TEXT, "Hi")))
        assertNull(Share.from(Intent(Intent.ACTION_MAIN).putExtra(Intent.EXTRA_STREAM, first)))
        assertNull(Share.from(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_TEXT, "   ")))
        assertNull(Share.from(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, Bundle())))
        assertNull(Share.from(Intent(Intent.ACTION_SEND_MULTIPLE).putExtra(Intent.EXTRA_STREAM, "not a list")))
    }

    @Test fun singleAndMultiShareUseOnlyContentUrisAndKeepTheOriginalOrder() {
        val single = Intent(Intent.ACTION_SEND).setType("image/png").putExtra(Intent.EXTRA_STREAM, first)
        assertEquals(Share("", listOf(first)), Share.from(single))
        val batch = Intent(Intent.ACTION_SEND_MULTIPLE).setType("image/*")
            .putParcelableArrayListExtra(Intent.EXTRA_STREAM, arrayListOf(second, first, file, external))
            .putExtra(Intent.EXTRA_TEXT, "Review")
        batch.clipData = clip(first, second, file)
        assertEquals(Share("Review", listOf(second, first)), Share.from(batch))
        val onlyClip = Intent(Intent.ACTION_SEND_MULTIPLE)
        onlyClip.clipData = clip(file, first, external)
        assertEquals(Share("", listOf(first)), Share.from(onlyClip))
        for (uri in listOf(file, external, Uri.parse("content:/no-authority"))) {
            assertNull(Share.from(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uri)))
        }
    }

    @Test fun pickerDeduplicatesDataAndClipAndDoesNotFollowNestedIntents() {
        assertTrue(pickerImages(null).isEmpty())
        val data = Intent().setData(first)
        data.clipData = clip(second, first, file, external).apply {
            addItem(ClipData.Item(Intent(Intent.ACTION_VIEW, external)))
        }
        assertEquals(listOf(first, second), pickerImages(data))
        assertTrue(pickerImages(Intent().setData(file)).isEmpty())
    }

    @Test fun onlyWebAndEmailLinksCanCreateAnExternalViewIntent() {
        val web = requireNotNull(browserLink("https://demo.example/path with space?a=1#review"))
        assertEquals(Intent.ACTION_VIEW, web.action)
        assertEquals("https://demo.example/path%20with%20space?a=1#review", web.dataString)
        assertTrue(web.hasCategory(Intent.CATEGORY_BROWSABLE))
        assertEquals(0, web.flags)
        assertNull(web.extras)
        assertNull(web.component)
        assertEquals("mailto", browserLink("mailto:test@example.org")?.scheme)
        assertEquals("http", browserLink("HTTP://localhost:123/demo")?.scheme)
        for (path in listOf("C:/one/demo.html", "file:///C:/one/demo.html", "content://docs/1",
            "javascript:alert(1)", "data:text/html,unsafe", "intent://launch#Intent;end",
            "https://example.com@other.org/", "https://bad.host:99999/", "https://a.test\\path",
            "https://a.test/%0Aheader", "mailto:x@example.org%0d%0aInjected", "//host/path"))
            assertNull(path, browserLink(path))
    }
}
