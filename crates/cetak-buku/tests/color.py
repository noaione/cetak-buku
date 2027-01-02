"""Makes `color.ttf`, with COLR v0 and v1 glyphs, so that the tests know where each color is.

Run it with `uv run --with fonttools python color.py`.
"""

from fontTools.colorLib.builder import buildCOLR, buildCPAL
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

FULL = (0, 0, 1000, 1000)
INNER = (250, 250, 750, 750)
LEFT = (0, 0, 500, 1000)

glyphs = {
    ".notdef": (1000, None),
    "space": (1000, None),
    "sq": (1000, FULL),
    "inner": (1000, INNER),
    "left": (1000, LEFT),
    "right": (1000, (500, 0, 1000, 1000)),
    "top": (1000, (0, 500, 1000, 1000)),
    "bottom": (1000, (0, 0, 1000, 500)),
}
glyphs |= {name: (1000, None) for name in "ABCDEFGHIJ"}


def draw(box):
    pen = TTGlyphPen(None)
    if box:
        left, bottom, right, top = box
        corners = [(left, bottom), (left, top), (right, top), (right, bottom)]
        pen.moveTo(corners[0])
        for corner in corners[1:]:
            pen.lineTo(corner)
        pen.closePath()
    return pen.glyph()


font = FontBuilder(1000)
font.setupGlyphOrder(list(glyphs))
font.setupCharacterMap({**{ord(name): name for name in "ABCDEFGHIJ"}, ord(" "): "space"})
font.setupGlyf({name: draw(box) for name, (_, box) in glyphs.items()})
font.setupHorizontalMetrics({name: (width, box[0] if box else 0) for name, (width, box) in glyphs.items()})
font.setupHorizontalHeader(ascent=880, descent=-120)
font.setupNameTable({"familyName": "Color Test", "styleName": "Regular", "psName": "ColorTest-Regular"})
font.setupOS2(sTypoAscender=880, sTypoDescender=-120, usWinAscent=1000, usWinDescent=200, sxHeight=500)
font.setupPost(underlinePosition=-100, underlineThickness=100)

palette = [
    (200 / 255, 30 / 255, 30 / 255, 1),  # 0 red
    (30 / 255, 60 / 255, 220 / 255, 1),  # 1 blue
    (30 / 255, 170 / 255, 60 / 255, 1),  # 2 green
    (240 / 255, 200 / 255, 30 / 255, 1),  # 3 yellow
    (30 / 255, 160 / 255, 170 / 255, 1),  # 4 teal
    (200 / 255, 40 / 255, 180 / 255, 1),  # 5 magenta
]


def line(*stops, extend="pad"):
    return {
        "Extend": extend,
        "ColorStop": [
            {"StopOffset": offset, "PaletteIndex": index, "Alpha": 1.0}
            for offset, index in stops
        ],
    }


def solid(index):
    return {"Format": 2, "PaletteIndex": index}


def glyph(name, paint):
    return {"Format": 10, "Glyph": name, "Paint": paint}


def linear(x0, y0, x1, y1, color):
    return {"Format": 4, "ColorLine": color, "x0": x0, "y0": y0, "x1": x1, "y1": y1, "x2": x0, "y2": y0 + 100}


two = line((0.0, 0), (1.0, 5))
three = line((0.0, 0), (0.5, 3), (1.0, 5))
sweep = line((0.0, 0), (0.5, 3), (1.0, 5))

paints = {
    # COLR v0 layers: a red square with a blue square in it.
    "A": [("sq", 0), ("inner", 1)],
    # A clip box cuts the right half away.
    "B": glyph("sq", solid(2)),
    "C": glyph("sq", linear(0, 500, 1000, 500, two)),
    "D": glyph(
        "sq",
        {
            "Format": 6,
            "ColorLine": two,
            "x0": 500,
            "y0": 500,
            "r0": 0,
            "x1": 500,
            "y1": 500,
            "r1": 450,
        },
    ),
    "E": glyph(
        "sq",
        {
            "Format": 8,
            "ColorLine": sweep,
            "centerX": 500,
            "centerY": 500,
            "startAngle": 0,
            "endAngle": 270,
        },
    ),
    "F": glyph("sq", linear(0, 500, 1000, 500, three)),
    "G": {
        "Format": 12,
        "Paint": glyph("sq", solid(2)),
        "Transform": {"xx": 0.5, "yx": 0, "xy": 0, "yy": 0.5, "dx": 250, "dy": 250},
    },
    "H": {
        "Format": 32,
        "SourcePaint": glyph("inner", solid(1)),
        "CompositeMode": 3,
        "BackdropPaint": glyph("sq", solid(0)),
    },
    "I": glyph("sq", {"Format": 2, "PaletteIndex": 2, "Alpha": 0.5}),
    "J": {
        "Format": 32,
        "SourcePaint": glyph("left", solid(1)),
        "CompositeMode": 5,
        "BackdropPaint": glyph("sq", solid(2)),
    },
}

font.font["CPAL"] = buildCPAL(palettes=[palette])
font.font["COLR"] = buildCOLR(
    paints,
    glyphMap=font.font.getReverseGlyphMap(),
    clipBoxes={"B": (0, 0, 500, 1000)},
)
font.font["head"].created = font.font["head"].modified = 0
font.font.recalcTimestamp = False
font.save("color.ttf")
