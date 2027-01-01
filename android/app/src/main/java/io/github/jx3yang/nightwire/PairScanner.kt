package io.github.jx3yang.nightwire

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics as Lens
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.SystemClock
import android.util.Size
import android.view.Surface
import android.view.TextureView
import com.google.zxing.BinaryBitmap
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.nio.ByteBuffer
import kotlin.math.abs

/** The camera and decoder only live while the scan sheet is visible. */
internal class PairScanner(
    context: Context, private val scanned: (String) -> Unit, private val failed: () -> Unit
) : TextureView(context), TextureView.SurfaceTextureListener {
    private val main = Handler(Looper.getMainLooper())
    private var running: Capture? = null
    private var resumed = false

    init {
        surfaceTextureListener = this
        contentDescription = "Point the camera at Nightwire’s QR code on your PC"
    }

    override fun onMeasure(widthSpec: Int, heightSpec: Int) {
        val side = minOf(MeasureSpec.getSize(widthSpec), (resources.displayMetrics.heightPixels * .43f).toInt())
        setMeasuredDimension(side, side)
    }

    fun resume() {
        resumed = true
        if (running != null) return
        val surface = surfaceTexture ?: return
        val capture = Capture()
        running = capture
        capture.start(surface)
    }
    fun pause() {
        resumed = false
        stop()
    }
    private fun stop() {
        val capture = running
        running = null
        capture?.close()
    }

    override fun onSurfaceTextureAvailable(surface: SurfaceTexture, w: Int, h: Int) {
        if (resumed) resume()
    }
    override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, w: Int, h: Int) {
        running?.transform()
    }
    override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean {
        stop()
        return true
    }
    override fun onSurfaceTextureUpdated(surface: SurfaceTexture) = Unit

    private inner class Capture : CameraDevice.StateCallback() {
        private val decodeThread = HandlerThread("Nightwire QR").apply { start() }
        private val worker = Handler(decodeThread.looper)
        private var camera: CameraDevice? = null
        private var reader: ImageReader? = null
        private var preview: Surface? = null
        private var size: Size? = null
        private var sensor = 0
        private var autofocus = false
        private var nextFrame = 0L
        private val decoder = QrDecoder()

        fun transform() {
            val frame = size ?: return
            val angle = (display?.rotation ?: 0) * 90
            val sideways = sensor % 180 != 0
            val ratio = frame.width.toFloat() / frame.height
            val center = width / 2f
            setTransform(Matrix().apply {
                setScale(if (sideways) 1f else ratio, if (sideways) ratio else 1f, center, center)
                postRotate(-angle.toFloat(), center, center)
            })
        }

        @SuppressLint("MissingPermission") // Requested by the scan button before showing this sheet.
        fun start(texture: SurfaceTexture) {
            worker.post {
                try {
                    val manager = requireNotNull(context.getSystemService(CameraManager::class.java))
                    val lenses = manager.cameraIdList.map { it to manager.getCameraCharacteristics(it) }
                    val (id, lens) = lenses.firstOrNull { it.second[Lens.LENS_FACING] == Lens.LENS_FACING_BACK }
                        ?: lenses.first()
                    val configs = requireNotNull(lens[Lens.SCALER_STREAM_CONFIGURATION_MAP])
                    val sizes = configs.getOutputSizes(ImageFormat.YUV_420_888).toSet()
                    val frame = configs.getOutputSizes(SurfaceTexture::class.java)
                        .filter { it in sizes && it.width <= 1920 && it.height <= 1080 }
                        .minByOrNull { abs(it.height - 720) + abs(it.width - 1280) } ?: error("No preview")
                    main.post {
                        if (running !== this) return@post
                        try {
                            size = frame
                            sensor = lens[Lens.SENSOR_ORIENTATION] ?: 0
                            autofocus = lens[Lens.CONTROL_AF_AVAILABLE_MODES]
                                ?.contains(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE) == true
                            transform()
                            texture.setDefaultBufferSize(frame.width, frame.height)
                            preview = Surface(texture)
                            reader = ImageReader.newInstance(frame.width, frame.height, ImageFormat.YUV_420_888, 2)
                                .also { it.setOnImageAvailableListener(::decode, worker) }
                            manager.openCamera(id, this, main)
                        } catch (_: Exception) { fail() }
                    }
                } catch (_: Exception) { main.post { fail() } }
            }
        }

        private fun decode(source: ImageReader) {
            try {
                source.acquireLatestImage()?.use { image ->
                    val now = SystemClock.elapsedRealtime()
                    if (now < nextFrame) return
                    nextFrame = now + 160
                    val y = image.planes[0]
                    val text = decoder.decode(y.buffer, image.width, image.height, y.rowStride) ?: return
                    main.post { if (running === this) scanned(text) }
                }
            } catch (_: Exception) { main.post { fail() } }
        }

        @Suppress("DEPRECATION")
        override fun onOpened(device: CameraDevice) {
            if (running !== this) { device.close(); return }
            camera = device
            try {
                val surfaces = listOf(requireNotNull(preview), requireNotNull(reader).surface)
                val request = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                    surfaces.forEach { addTarget(it) }
                    if (autofocus) set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                }.build()
                device.createCaptureSession(surfaces, object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(session: CameraCaptureSession) {
                        if (running !== this@Capture) { session.close(); return }
                        try { session.setRepeatingRequest(request, null, main) } catch (_: Exception) { fail() }
                    }
                    override fun onConfigureFailed(session: CameraCaptureSession) = fail()
                }, main)
            } catch (_: Exception) { fail() }
        }
        override fun onDisconnected(device: CameraDevice) { device.close(); fail() }
        override fun onError(device: CameraDevice, error: Int) { device.close(); fail() }

        private fun fail() {
            if (running !== this) return
            stop()
            failed()
        }

        fun close() {
            camera?.close()
            preview?.release()
            // Release ImageReader on the same thread as the in-flight image.
            worker.post {
                reader?.close()
                decodeThread.quitSafely()
            }
        }
    }
}

/** Decode only the visible square of the Y plane. No RGB copies, files or cloud service. */
internal class QrDecoder {
    private val reader = QRCodeReader()
    private var bytes = ByteArray(0)
    fun decode(y: ByteBuffer, width: Int, height: Int, stride: Int): String? {
        val side = minOf(width, height)
        if (side !in 32..1920 || stride < width) return null
        val start = y.position() + (height - side) / 2 * stride + (width - side) / 2
        if (start + (side - 1L) * stride + side > y.limit()) return null
        if (bytes.size != side * side) bytes = ByteArray(side * side)
        for (row in 0 until side) {
            y.position(start + row * stride)
            y.get(bytes, row * side, side)
        }
        val pixels = PlanarYUVLuminanceSource(bytes, side, side, 0, 0, side, side, false)
        return try {
            reader.decode(BinaryBitmap(HybridBinarizer(pixels))).text
        } catch (_: ReaderException) { null } finally { reader.reset() }
    }
}
