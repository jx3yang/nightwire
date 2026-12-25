"""Render local health history without importing a plotting runtime in the worker."""

import asyncio
import io
import logging
import time
from collections import defaultdict
from importlib.util import find_spec
from pathlib import Path

import discord

log = logging.getLogger(__name__)
MINT, BLUE, GOLD = "#56ead0", "#89abff", "#ffc56e"
PANELS = (
    ("Resident memory", "MiB", (("nw_rss", "Nightwire", MINT), ("child_rss", "Children", BLUE))),
    ("CPU", "%", (("nw_cpu", "Nightwire", MINT), ("child_cpu", "Children", BLUE))),
    ("GPU", "%", (("gpu", "Busiest engine", GOLD),)),
    ("Latency", "ms", (("ack", "Slash ACK", GOLD), ("intake", "Message intake", BLUE),
                       ("loop", "Loop lag", MINT))),
)


def render(rows, end):
    from PIL import Image, ImageDraw, ImageFont

    # Use the bundled fonts, including on headless systems.
    fonts = Path(find_spec("matplotlib").origin).parent / "mpl-data/fonts/ttf"
    regular = ImageFont.truetype(str(fonts / "DejaVuSans.ttf"), 20)
    bold = ImageFont.truetype(str(fonts / "DejaVuSans-Bold.ttf"), 23)
    title = ImageFont.truetype(str(fonts / "DejaVuSans-Bold.ttf"), 32)
    image = Image.new("RGB", (1080, 880), "#101721")
    draw = ImageDraw.Draw(image)
    white, muted = "#eff5ff", "#adbed3"
    series = defaultdict(list)
    for stamp, name, value in rows:
        series[name].append((stamp, value))
    start = min(rows[0][0], end - 60)
    left, right = 110, 1030
    draw.text((32, 24), "Nightwire   /   System health", font=title, fill=white)
    draw.text((1046, 45), "Host local time", font=regular, fill=muted, anchor="rm")
    for index, (label, unit, keys) in enumerate(PANELS):
        top = 85 + index * 186
        base = top + 150
        draw.rounded_rectangle((20, top, 1060, top + 172), 16, "#192433")
        draw.text((43, top + 15), f"{label}  Â·  {unit}", font=bold, fill=white)
        factor = 1000 if unit == "ms" else 1
        peak = max((v * factor for k, _, _ in keys for _, v in series[k]), default=None)
        if peak is None:
            draw.text((540, top + 101), "No samples", font=regular, fill=muted, anchor="mm")
            continue
        ceiling = max(1, peak)
        x = right
        for key, legend, color in reversed(keys):
            if series[key]:
                draw.text((x, top + 31), legend, font=regular, fill=color, anchor="rm")
                x -= draw.textlength(legend, font=regular) + 34
        for frac in (0, .5, 1):
            y = base - 85 * frac
            draw.line((left, y, right, y), fill="#344359", width=1)
            if frac != .5:
                draw.text((left - 14, y), f"{ceiling * frac:.3g}" if ceiling < 1000 else f"{ceiling * frac:,.0f}", font=regular, fill=muted, anchor="rm")
        for key, _, color in keys:
            last = None
            for stamp, value in series[key]:
                point = (left + (right - left) * (stamp - start) / (end - start),
                         base - 85 * value * factor / ceiling)
                # Don't imply continuity between individual requests or over downtime.
                if last and stamp - last[0] < 75 and key not in ("ack", "intake"):
                    draw.line((last[1], point), fill=color, width=4)
                radius = 5 if key in ("ack", "intake") or len(series[key]) < 15 else 2
                px, py = point
                draw.ellipse((px-radius, py-radius, px+radius, py+radius), fill=color)
                last = stamp, point
    for i in range(5):
        stamp = start + (end - start) * i / 4
        fmt = "%H:%M:%S" if end - start < 600 else "%H:%M"
        draw.text((left + (right-left)*i/4, 847), time.strftime(fmt, time.localtime(stamp)),
                  font=regular, fill=muted, anchor="mm")
    buf = io.BytesIO()
    image.save(buf, "PNG")
    return buf.getvalue()


async def chart(manager, hours=1):
    try:
        end = time.time()
        keys = [k for _, _, group in PANELS for k, _, _ in group]
        rows = manager.db.execute(
            "SELECT stamp,name,value FROM metrics WHERE stamp BETWEEN ? AND ? "
            "AND name IN (" + ",".join("?" for _ in keys) + ") ORDER BY stamp",
            (end - hours * 3600, end, *keys),
        ).fetchall()
        if rows:
            png = await asyncio.to_thread(render, rows, end)
            return discord.File(io.BytesIO(png), filename="nightwire-health.png",
                                description="Resident memory, CPU, GPU and latency history")
    except Exception as exc:
        log.warning("Health chart unavailable (%s)", type(exc).__name__)
    return None
