package io.github.jx3yang.nightwire

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Typeface
import android.text.style.ReplacementSpan
import kotlin.math.ceil
import kotlin.math.max

/**
 * Small local typesetter for chat equations. Unsupported TeX stays selectable as text.
 * Widths and baselines are in ems. The same boxes are used for measurement and drawing.
 */
internal class MathSpan private constructor(private val expression: Part) : ReplacementSpan() {
    private sealed interface Part
    private data class Atom(val text: String) : Part
    private data class Row(val parts: List<Part>) : Part
    private data class Fraction(val top: Part, val bottom: Part) : Part
    private data class Radical(val part: Part) : Part
    private data class Scripts(val base: Part, val high: Part?, val low: Part?) : Part

    companion object {
        fun parse(value: String): MathSpan? {
            if (value.length !in 1..1200 || value.isBlank()) return null
            return try {
                MathSpan(Parser(value).read())
            } catch (_: IllegalArgumentException) {
                null
            }
        }

        private val names = mapOf(
            "alpha" to "α", "beta" to "β", "gamma" to "γ", "delta" to "δ", "epsilon" to "ε",
            "varepsilon" to "ϵ", "zeta" to "ζ", "eta" to "η", "theta" to "θ", "vartheta" to "ϑ",
            "iota" to "ι", "kappa" to "κ", "lambda" to "λ", "mu" to "μ", "nu" to "ν",
            "xi" to "ξ", "omicron" to "ο", "pi" to "π", "rho" to "ρ", "sigma" to "σ",
            "tau" to "τ", "upsilon" to "υ", "phi" to "φ", "varphi" to "ϕ", "chi" to "χ",
            "psi" to "ψ", "omega" to "ω", "Gamma" to "Γ", "Delta" to "Δ", "Theta" to "Θ",
            "Lambda" to "Λ", "Xi" to "Ξ", "Pi" to "Π", "Sigma" to "Σ", "Upsilon" to "Υ",
            "Phi" to "Φ", "Psi" to "Ψ", "Omega" to "Ω", "sum" to "∑", "prod" to "∏",
            "int" to "∫", "iint" to "∬", "oint" to "∮", "infty" to "∞", "partial" to "∂",
            "cdot" to "·", "cdots" to "⋯", "ldots" to "…", "dots" to "…", "vdots" to "⋮",
            "times" to "×", "div" to "÷", "approx" to "≈", "ne" to "≠", "neq" to "≠",
            "pm" to "±", "mp" to "∓", "leq" to "≤", "geq" to "≥", "le" to "≤", "ge" to "≥",
            "equiv" to "≡", "sim" to "∼", "simeq" to "≃", "propto" to "∝", "nabla" to "∇",
            "to" to "→", "rightarrow" to "→", "leftarrow" to "←", "Rightarrow" to "⇒",
            "Leftarrow" to "⇐", "Leftrightarrow" to "⇔", "mapsto" to "↦", "in" to "∈",
            "notin" to "∉", "subset" to "⊂", "subseteq" to "⊆", "cup" to "∪", "cap" to "∩",
            "forall" to "∀", "exists" to "∃", "emptyset" to "∅", "land" to "∧", "lor" to "∨",
            "langle" to "⟨", "rangle" to "⟩", "mid" to "∣", "vert" to "|", "Vert" to "‖",
            "circ" to "∘", "bullet" to "•", "perp" to "⊥", "quad" to "  ", "qquad" to "    ",
            "left" to "", "right" to "", "limits" to "", "displaystyle" to ""
        )
        private val functions = setOf("sin", "cos", "tan", "ln", "log", "lim", "max", "min", "exp",
            "arg", "det", "arctan", "arcsin", "arccos", "sinh", "cosh", "tanh", "mod")
    }

    private class Parser(private val value: String) {
        private var pos = 0
        private var count = 0

        fun read(): Part {
            val part = row(0)
            require(pos == value.length)
            return part
        }

        private fun row(depth: Int): Part {
            val items = mutableListOf<Part>()
            while (pos < value.length && value[pos] != '}') {
                var entry = part(depth)
                var high: Part? = null
                var low: Part? = null
                repeat(2) {
                    val marker = value.getOrNull(pos)
                    if (marker == '^' || marker == '_') {
                        pos++
                        val script = argument(depth)
                        if (marker == '^') {
                            require(high == null)
                            high = script
                        } else {
                            require(low == null)
                            low = script
                        }
                    }
                }
                if (high != null || low != null) entry = Scripts(entry, high, low)
                items += entry
            }
            return if (items.size == 1) items.first() else Row(items)
        }

        private fun argument(depth: Int): Part {
            while (value.getOrNull(pos)?.isWhitespace() == true) pos++
            return part(depth + 1)
        }

        private fun part(depth: Int): Part {
            require(depth <= 18 && ++count < 512 && pos < value.length)
            return when (val current = value[pos++]) {
                '{' -> row(depth + 1).also { require(value.getOrNull(pos++) == '}') }
                '}', '^', '_' -> throw IllegalArgumentException()
                '\\' -> {
                    val begin = pos
                    while (value.getOrNull(pos)?.isLetter() == true) pos++
                    if (pos == begin) {
                        require(pos < value.length)
                        val c = value[pos++]
                        return Atom(when (c) { ',', ';', ':', ' ' -> " "; '!' -> ""; else -> c.toString() })
                    }
                    when (val name = value.substring(begin, pos)) {
                        "frac", "dfrac", "tfrac" -> Fraction(argument(depth), argument(depth))
                        "sqrt" -> Radical(argument(depth))
                        "mathrm", "mathbf", "text", "operatorname", "mathit" -> argument(depth)
                        in functions -> Atom(name)
                        else -> Atom(requireNotNull(names[name]))
                    }
                }
                '-' -> Atom("−")
                else -> Atom(current.toString())
            }
        }
    }

    private data class Box(val width: Float, val up: Float, val down: Float)
    private data class Glyph(val text: String, val size: Float, var x: Float = 0f, var y: Float = 0f)
    private data class Rule(val width: Float, var x: Float, var y: Float)
    private val glyphs = ArrayList<Glyph>()
    private val rules = ArrayList<Rule>()
    private var shape: Box? = null

    private fun shape(paint: Paint): Box {
        shape?.let { return it }
        val pen = Paint(paint).apply {
            typeface = Typeface.SERIF
            textSize = 100f
            isFakeBoldText = false
        }

        fun place(start: Int, line: Int, dx: Float, dy: Float) {
            for (i in start until glyphs.size) {
                glyphs[i].x += dx
                glyphs[i].y += dy
            }
            for (i in line until rules.size) {
                rules[i].x += dx
                rules[i].y += dy
            }
        }

        fun box(part: Part, size: Float): Box = when (part) {
            is Atom -> {
                glyphs += Glyph(part.text, size)
                Box(pen.measureText(part.text) * size / 100f, size * .89f, size * .24f)
            }
            is Row -> {
                var x = 0f
                var up = 0f
                var down = 0f
                for (item in part.parts) {
                    val g = glyphs.size
                    val r = rules.size
                    val child = box(item, size)
                    place(g, r, x, 0f)
                    x += child.width
                    up = max(up, child.up)
                    down = max(down, child.down)
                }
                Box(x, up, down)
            }
            is Fraction -> {
                val top = glyphs.size
                val tLine = rules.size
                val a = box(part.top, size * .85f)
                val bottom = glyphs.size
                val bLine = rules.size
                val b = box(part.bottom, size * .85f)
                val width = max(a.width, b.width) + .24f * size
                val y = -.30f * size
                val y1 = y - .12f * size - a.down
                val y2 = y + .12f * size + b.up
                val x1 = (width - a.width) / 2
                place(top, tLine, x1, y1)
                place(bottom, bLine, (width - b.width) / 2 - x1, y2 - y1)
                rules += Rule(width, 0f, y)
                Box(width, a.up - y1, b.down + y2)
            }
            is Radical -> {
                val sign = box(Atom("√"), size * 1.05f)
                val g = glyphs.size
                val r = rules.size
                val child = box(part.part, size)
                place(g, r, sign.width, 0f)
                rules += Rule(child.width, sign.width, -child.up - .04f * size)
                Box(sign.width + child.width, max(sign.up, child.up + .1f * size), max(sign.down, child.down))
            }
            is Scripts -> {
                val base = box(part.base, size)
                var width = base.width
                var up = base.up
                var down = base.down
                for (script in listOfNotNull(part.high, part.low)) {
                    val g = glyphs.size
                    val r = rules.size
                    val child = box(script, size * .72f)
                    val shift = if (script === part.high) -base.up * .58f else base.down + .08f * size
                    place(g, r, base.width, shift)
                    up = max(up, child.up - shift)
                    down = max(down, child.down + shift)
                    width = max(width, base.width + child.width)
                }
                Box(width, up, down)
            }
        }
        return box(expression, 1f).also { shape = it }
    }

    override fun getSize(paint: Paint, text: CharSequence?, start: Int, end: Int, fm: Paint.FontMetricsInt?): Int {
        val layout = shape(paint)
        if (fm != null) {
            fm.ascent = minOf(fm.ascent, -ceil((layout.up + .08f) * paint.textSize).toInt())
            fm.descent = maxOf(fm.descent, ceil((layout.down + .08f) * paint.textSize).toInt())
            fm.top = minOf(fm.top, fm.ascent)
            fm.bottom = maxOf(fm.bottom, fm.descent)
        }
        return ceil((layout.width + .12f) * paint.textSize).toInt()
    }

    override fun draw(canvas: Canvas, text: CharSequence?, start: Int, end: Int, x: Float, top: Int,
                      y: Int, bottom: Int, paint: Paint) {
        shape(paint)
        val em = paint.textSize
        val pen = Paint(paint).apply { typeface = Typeface.SERIF; isFakeBoldText = false }
        for (glyph in glyphs) {
            pen.textSize = glyph.size * em
            canvas.drawText(glyph.text, x + glyph.x * em, y + glyph.y * em, pen)
        }
        pen.strokeWidth = max(1f, .05f * em)
        for (line in rules) {
            val left = x + line.x * em
            val top = y + line.y * em
            canvas.drawLine(left, top, left + line.width * em, top, pen)
        }
    }
}
