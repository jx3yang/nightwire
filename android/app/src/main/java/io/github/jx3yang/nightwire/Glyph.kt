package io.github.jx3yang.nightwire

import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ColorFilter
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PixelFormat
import android.graphics.drawable.Drawable
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/** Small scalable stroke icons in a 24-unit coordinate space. */
internal class Glyph(name: String, color: Int, private val size: Int) : Drawable() {
    private val opacity = Color.alpha(color)
    private val ink = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        this.color = color
        strokeWidth = 1.75f
        strokeJoin = Paint.Join.ROUND
        strokeCap = Paint.Cap.ROUND
        style = Paint.Style.STROKE
    }
    private val shape = Path()

    init {
        when (name) {
            "menu" -> {
                line(3, 5, 21, 5)
                line(3, 12, 21, 12)
                line(3, 19, 21, 19)
            }
            "back" -> {
                line(11, 4, 3, 12, 11, 20)
                line(3, 12, 21, 12)
            }
            "close" -> {
                line(5, 5, 19, 19)
                line(5, 19, 19, 5)
            }
            "home" -> {
                line(2, 11, 12, 2, 22, 11)
                line(5, 9, 5, 21, 10, 21, 10, 15, 14, 15, 14, 21, 19, 21, 19, 9)
            }
            "search" -> {
                circle(10, 10, 6.75f)
                line(15, 15, 21, 21)
            }
            "refresh" -> {
                shape.addArc(4f, 4f, 20f, 20f, 0f, 310f)
                line(12, 6, 18, 6, 18, 1)
            }
            "copy" -> {
                box(8, 8, 21, 21, 2.5f)
                line(4, 15, 3, 15, 3, 3, 15, 3, 15, 4)
            }
            "reply" -> {
                line(10, 4, 3, 11, 10, 18)
                line(3, 11, 14, 11)
                shape.quadTo(21f, 11f, 21f, 18f)
            }
            "down" -> line(6, 9, 12, 15, 18, 9)
            "right" -> line(9, 6, 15, 12, 9, 18)
            "up" -> line(6, 15, 12, 9, 18, 15)
            "tune" -> {
                line(3, 7, 6, 7)
                circle(9, 7, 3f)
                line(12, 7, 21, 7)
                line(3, 17, 12, 17)
                circle(15, 17, 3f)
                line(18, 17, 21, 17)
            }
            "gear" -> {
                for (i in 0..31) {
                    val radius = if (i % 4 == 0 || i % 4 == 3) 8 else 10
                    val angle = (i - 1.5) * PI / 16
                    val x = 12 + radius * cos(angle).toFloat()
                    val y = 12 + radius * sin(angle).toFloat()
                    if (i == 0) shape.moveTo(x, y) else shape.lineTo(x, y)
                }
                shape.close()
                circle(12, 12, 3f)
            }
            "folder", "folder_add" -> {
                line(2, 20, 2, 4, 9, 4, 12, 7, 22, 7, 22, 20)
                shape.close()
                if (name == "folder_add") {
                    line(8, 13, 16, 13)
                    line(12, 9, 12, 17)
                }
            }
            "more" -> {
                ink.style = Paint.Style.FILL
                for (i in 5..19 step 7) circle(i, 12, 1.75f)
            }
            "edit" -> {
                line(3, 21, 4, 16, 17, 3, 21, 7, 8, 20)
                shape.close()
                line(14, 6, 18, 10)
            }
            "image" -> {
                box(2, 3, 22, 21, 3f)
                circle(8, 9, 2f)
                line(4, 20, 15, 10, 22, 17)
            }
            "mic" -> {
                box(9, 2, 15, 15, 3f)
                line(5, 10, 5, 12)
                shape.cubicTo(5f, 21f, 19f, 21f, 19f, 12f)
                shape.lineTo(19f, 10f)
                line(12, 19, 12, 22)
                line(9, 22, 15, 22)
            }
            "attach" -> {
                line(20, 12, 12, 20)
                shape.cubicTo(6f, 26f, -2f, 18f, 4f, 12f)
                shape.lineTo(13f, 3f)
                shape.cubicTo(17f, -1f, 23f, 5f, 19f, 9f)
                shape.lineTo(10f, 18f)
                shape.cubicTo(8f, 20f, 5f, 17f, 7f, 15f)
                shape.lineTo(15f, 7f)
            }
            "send", "arrow" -> {
                line(4, 11, 12, 3, 20, 11)
                line(12, 3, 12, 21)
            }
            "stop" -> {
                ink.style = Paint.Style.FILL
                box(5, 5, 19, 19, 3f)
            }
            "machine" -> {
                box(2, 3, 22, 17, 3f)
                line(12, 17, 12, 21)
                line(7, 21, 17, 21)
            }
            "check" -> line(3, 12, 9, 18, 21, 5)
            "code" -> {
                line(7, 6, 2, 12, 7, 18)
                line(17, 6, 22, 12, 17, 18)
                line(14, 3, 10, 21)
            }
            "terminal" -> {
                box(2, 4, 22, 20, 3f)
                line(6, 9, 9, 12, 6, 15)
                line(12, 15, 17, 15)
            }
            "download" -> {
                line(12, 2, 12, 15)
                line(6, 9, 12, 15, 18, 9)
                line(3, 16, 3, 21, 21, 21, 21, 16)
            }
            "share" -> {
                circle(6, 12, 3f)
                circle(18, 5, 3f)
                circle(18, 19, 3f)
                line(9, 10, 15, 7)
                line(9, 14, 15, 17)
            }
            "link" -> {
                line(9, 15, 15, 9)
                line(8, 10, 4, 14)
                shape.cubicTo(0f, 18f, 6f, 24f, 10f, 20f)
                shape.lineTo(14f, 16f)
                line(10, 8, 14, 4)
                shape.cubicTo(18f, 0f, 24f, 6f, 20f, 10f)
                shape.lineTo(16f, 14f)
            }
            "clear" -> {
                line(3, 6, 21, 6)
                line(9, 6, 9, 3, 15, 3, 15, 6)
                line(5, 6, 6, 21, 18, 21, 19, 6)
                line(10, 10, 10, 17)
                line(14, 10, 14, 17)
            }
            else -> {
                line(4, 12, 20, 12)
                line(12, 4, 12, 20)
            }
        }
    }

    private fun line(vararg points: Int) {
        shape.moveTo(points[0].toFloat(), points[1].toFloat())
        for (i in 2 until points.size step 2) shape.lineTo(points[i].toFloat(), points[i + 1].toFloat())
    }

    private fun circle(x: Int, y: Int, radius: Float) =
        shape.addCircle(x.toFloat(), y.toFloat(), radius, Path.Direction.CW)

    private fun box(a: Int, b: Int, c: Int, d: Int, radius: Float) =
        shape.addRoundRect(a.toFloat(), b.toFloat(), c.toFloat(), d.toFloat(), radius, radius, Path.Direction.CW)

    override fun draw(canvas: Canvas) {
        val b = bounds
        val save = canvas.save()
        canvas.translate(b.left.toFloat(), b.top.toFloat())
        canvas.scale(b.width() / 24f, b.height() / 24f)
        canvas.drawPath(shape, ink)
        canvas.restoreToCount(save)
    }

    override fun setAlpha(alpha: Int) {
        ink.alpha = alpha * opacity / 255
        invalidateSelf()
    }

    override fun setColorFilter(colorFilter: ColorFilter?) {
        ink.colorFilter = colorFilter
        invalidateSelf()
    }

    override fun getIntrinsicWidth() = size
    override fun getIntrinsicHeight() = size
    @Suppress("OVERRIDE_DEPRECATION")
    override fun getOpacity() = PixelFormat.TRANSLUCENT
}
