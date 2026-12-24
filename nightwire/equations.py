"""Discord math presentation. Never run a TeX engine or send formulas to a web service."""

import io
import re
import threading

from . import diagrams

# Match code before looking for math. Dollar pairs must touch the expression
# to avoid treating ordinary prices like "from $5 to $10" as a formula.
_TOKEN = re.compile(
    r"(?P<code>^ {0,3}(?P<fence>`{3,}|~{3,})[^\n]*\n.*?(?:^ {0,3}(?P=fence)[ \t]*$|\Z)"
    r"|(?P<ticks>`+)[^\n]*?(?P=ticks))"
    r"|(?<!\\)(?:\\\[(?P<bracket>.*?)\\\]|\$\$(?P<block>.*?)\$\$"
    r"|\\\((?P<paren>[^\n]*?)\\\)|(?<!\$)\$(?![\s$])(?P<inline>[^\n$]+?)(?<![\s\\])\$(?![\d$]))",
    re.MULTILINE | re.DOTALL,
)
_SYMBOLS = dict(
    sum="∑",
    prod="∏",
    int="∫",
    infty="∞",
    partial="∂",
    nabla="∇",
    sqrt="√",
    times="×",
    cdot="·",
    div="÷",
    pm="±",
    le="≤",
    leq="≤",
    ge="≥",
    geq="≥",
    ne="≠",
    neq="≠",
    approx="≈",
    equiv="≡",
    to="→",
    rightarrow="→",
    in_="∈",
    leftarrow="←",
    Rightarrow="⇒",
    propto="∝",
    forall="∀",
    exists="∃",
    notin="∉",
    ldots="…",
    dots="…",
    cdots="⋯",
    left="",
    right="",
    quad=" ",
    qquad="  ",
    sin="sin",
    cos="cos",
    tan="tan",
    log="log",
    ln="ln",
    exp="exp",
    max="max",
    min="min",
    lim="lim",
    mathbb="",
    vert="|",
    mid="∣",
    langle="⟨",
    rangle="⟩",
)
_SYMBOLS["in"] = _SYMBOLS.pop("in_")
for _name, _letter in zip(
    "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega".split(),
    "αβγδεζηθικλμνξοπρστυϕχψω",
    strict=True,
):
    _SYMBOLS[_name] = _letter
    _SYMBOLS[_name.title()] = _letter.upper()
_SCRIPTS = {
    "^": dict(zip("0123456789+-=()in", "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ⁱⁿ", strict=True)),
    "_": dict(
        zip("0123456789+-=()aehijklmnoprstuvx", "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓ", strict=True)
    ),
}
_RENDER_LOCK = threading.Lock()


def readable(source):
    """Keep inline math copyable and preserve unsupported notation verbatim."""

    def script(match):
        table = _SCRIPTS[match[1]]
        value = match[2] or match[3]
        if all(c in table for c in value):
            return "".join(table[c] for c in value)
        return match[0]

    text = " ".join(source.split())
    text = re.sub(r"\\(?:text|mathrm|operatorname|mathbf)\{([^{}]+)\}", r"\1", text)
    text = re.sub(r"\\(?:d|t)?frac\{([^{}]+)\}\{([^{}]+)\}", r"(\1)/(\2)", text)
    text = re.sub(r"\\sqrt\{([^{}]+)\}", r"√(\1)", text)
    text = re.sub(r"\\([a-zA-Z]+)", lambda m: _SYMBOLS.get(m[1], m[0]), text)
    text = re.sub(r"([_^])(?:\{([^{}]+)\}|([a-zA-Z0-9]))", script, text)
    text = re.sub(r"\\[,;: ]", " ", text).replace(r"\!", "").replace("{,}", ",")
    if any(ch in text for ch in r"\^_{}*|") and "`" not in source:
        return "`" + source.strip() + "`"
    return text


def sections(text):
    """Yield each stretch of prose with the equation or diagram that follows it."""
    if not any(token in text for token in ("$", r"\(", r"\[", "```", "~~~")):
        yield text, None
        return
    start = 0
    parts = []
    for match in _TOKEN.finditer(text):
        if match["code"] is not None:
            if match["fence"] and (diagram := diagrams.parse(match[0], match["fence"])):
                parts.append(text[start : match.start()])
                yield "".join(parts), diagram
                parts.clear()
                start = match.end()
            continue
        parts.append(text[start : match.start()])
        start = match.end()
        display = match["bracket"] if match["bracket"] is not None else match["block"]
        if display and display.strip():
            yield "".join(parts), display.strip()
            parts.clear()
        else:
            inline = match["inline"] or match["paren"]
            parts.append(readable(inline) if inline else match[0])
    parts.append(text[start:])
    if any(parts):
        yield "".join(parts), None


def original(data):
    from PIL import Image

    with Image.open(io.BytesIO(data)) as image:
        return image.info.get("LaTeX")


def render(source):
    """Create a bounded high-resolution PNG from the MathText subset of LaTeX."""
    if len(source) > 1200 or source.count("{") > 100 or "$" in source:
        return None
    expression = " ".join(source.split())
    expression = re.sub(r"(?<=\d),(?=\d)", "{,}", expression)
    expression = expression.replace(r"\displaystyle", "")
    with _RENDER_LOCK:
        import numpy as np
        from matplotlib.font_manager import FontProperties
        from matplotlib.mathtext import MathTextParser
        from PIL import Image, PngImagePlugin

        prop = FontProperties(size=20, math_fontfamily="stix")
        math = f"${expression}$"
        try:
            # Measure before allocating pixels, including for arbitrary spacing commands.
            vector = MathTextParser("path").parse(math, dpi=180, prop=prop)
            if not (0 < vector.width <= 3000 and 0 < vector.height <= 750):
                return None
            glyphs = MathTextParser("agg").parse(math, dpi=180, prop=prop)
        except (ValueError, TypeError, OverflowError, RuntimeError, IndexError, KeyError):
            return None
        mask = Image.fromarray(np.asarray(glyphs.image))
        canvas = Image.new("RGB", (mask.width + 88, mask.height + 64), "#23252d")
        canvas.paste("#f4f5fa", (44, 32, 44 + mask.width, 32 + mask.height), mask)
        with io.BytesIO() as output:
            metadata = PngImagePlugin.PngInfo()
            if len(source) > 512:
                metadata.add_itxt("LaTeX", source)
            canvas.save(output, format="PNG", pnginfo=metadata)
            return output.getvalue()
