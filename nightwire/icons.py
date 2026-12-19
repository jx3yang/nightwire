"""Small, self-contained Discord avatar presets for the staged worker."""

import struct
import zlib
from functools import lru_cache

AGENTS = {"codex": "🔷 Codex", "claude": "🔶 Claude", "koji": "🟣 Koji"}


# Background gradient, foreground and a four-point star. Coordinates use a 128px canvas.
STYLES = {
    "nightwire": ((59, 34, 151), (10, 13, 47), (126, 252, 255), (255, 201, 89)),
    "aurora": ((8, 118, 121), (8, 26, 62), (189, 255, 208), (255, 236, 155)),
    "sunset": ((211, 53, 96), (62, 16, 76), (255, 231, 172), (255, 255, 255)),
}


def _chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


@lru_cache(maxsize=len(STYLES))
def avatar(style):
    """Render a rounded N waveform with a star inside Discord's circular crop."""
    start, end, ink, star = STYLES[style]
    size = 256
    pixels = bytearray()
    for row in range(size):
        pixels.append(0)
        y = (row + 0.5) / 2
        for col in range(size):
            x = (col + 0.5) / 2
            t = (x + y * 2) / 384
            color = [round(a + (b - a) * t) for a, b in zip(start, end)]
            # Signed distance to the strokes of a continuous signal.
            u = min(1, max(0, ((x - 39) * 49 + (y - 35) * 58) / (49**2 + 58**2)))
            d = (
                min(
                    (x - 39) ** 2 + max(35 - y, 0, y - 86) ** 2,
                    (x - 88) ** 2 + max(53 - y, 0, y - 93) ** 2,
                    (x - 39 - 49 * u) ** 2 + (y - 35 - 58 * u) ** 2,
                    (y - 86) ** 2 + max(24 - x, 0, x - 39) ** 2,
                    (y - 53) ** 2 + max(88 - x, 0, x - 103) ** 2,
                )
                ** 0.5
            )
            opacity = min(1, max(0, (7.25 - d) * 2))
            sparkle = (abs(x - 88) ** 0.65 + abs(y - 30) ** 0.65) ** (1 / 0.65)
            if sparkle < 13:
                opacity = min(1, (13 - sparkle) * 2)
                fill = star
            else:
                fill = ink
            pixels.extend(round(a + (b - a) * opacity) for a, b in zip(color, fill))
    header = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _chunk(b"IHDR", header)
        + _chunk(b"IDAT", zlib.compress(pixels))
        + _chunk(b"IEND", b"")
    )
