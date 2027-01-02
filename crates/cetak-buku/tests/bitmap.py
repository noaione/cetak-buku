"""Makes `bitmap.ttf`, with one `sbix` glyph of four colors.

Run it with `uv run --with fonttools python bitmap.py`.
"""

import struct
import zlib

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import newTable
from fontTools.ttLib.tables.sbixGlyph import Glyph
from fontTools.ttLib.tables.sbixStrike import Strike


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def png(rows):
    raw = b"".join(b"\0" + b"".join(bytes(pixel) for pixel in row) for row in rows)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", len(rows[0]), len(rows), 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )


red, green, blue, yellow = (200, 30, 30, 255), (30, 170, 60, 255), (30, 60, 220, 255), (240, 200, 30, 255)
image = png(
    [[red] * 8 + [green] * 8 for _ in range(8)]
    + [[blue] * 8 + [yellow] * 8 for _ in range(8)]
)

pen = TTGlyphPen(None)
empty = pen.glyph()
font = FontBuilder(1000)
font.setupGlyphOrder([".notdef", "space", "A"])
font.setupCharacterMap({ord("A"): "A"})
font.setupGlyf({".notdef": pen.glyph(), "space": pen.glyph(), "A": empty})
font.setupHorizontalMetrics({".notdef": (1000, 0), "space": (1000, 0), "A": (1000, 0)})
font.setupHorizontalHeader(ascent=880, descent=-120)
font.setupNameTable({"familyName": "Bitmap Test", "styleName": "Regular", "psName": "BitmapTest-Regular"})
font.setupOS2(sTypoAscender=880, sTypoDescender=-120, usWinAscent=1000, usWinDescent=200, sxHeight=500)
font.setupPost(underlinePosition=-100, underlineThickness=100)

sbix = newTable("sbix")
sbix.version = 1
sbix.flags = 1
strike = Strike(ppem=16, resolution=72)
strike.glyphs["A"] = Glyph(glyphName="A", graphicType="png ", imageData=image)
sbix.strikes = {16: strike}
font.font["sbix"] = sbix

font.font["head"].created = font.font["head"].modified = 0
font.font.recalcTimestamp = False
font.save("bitmap.ttf")
