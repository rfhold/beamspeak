#!/usr/bin/env python3
"""Makes the font of the tower's signs, with letters of 5 by 7 dots.

Needs fontTools. Usage: scripts/dot-font.py crates/spatial/fonts/Dots.ttf
"""

import math
import sys

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

PITCH = 100
RADIUS = 46

# From space to "~": five columns each, with the top dot in the lowest bit.
COLUMNS = bytes.fromhex("""
0000000000 00005F0000 0007000700 147F147F14 242A7F2A12 2313086462 3649562050 0008070300
001C224100 0041221C00 2A1C7F1C2A 08083E0808 0080703000 0808080808 0000606000 2010080402
3E5149453E 00427F4000 7249494946 2141494D33 1814127F10 2745454539 3C4A494931 4121110907
3649494936 464949291E 0000140000 0040340000 0008142241 1414141414 0041221408 0201590906
3E415D594E 7C1211127C 7F49494936 3E41414122 7F4141413E 7F49494941 7F09090901 3E41415173
7F0808087F 00417F4100 2040413F01 7F08142241 7F40404040 7F021C027F 7F0408107F 3E4141413E
7F09090906 3E4151215E 7F09192946 2649494932 03017F0103 3F4040403F 1F2040201F 3F4038403F
6314081463 0304780403 6159494D43 007F414141 0204081020 004141417F 0402010204 4040404040
0003070800 2054547840 7F28444438 3844444428 384444287F 3854545418 00087E0902 18A4A49C78
7F08040478 00447D4000 2040403D00 7F10284400 00417F4000 7C04780478 7C08040478 3844444438
FC18242418 18242418FC 7C08040408 4854545424 04043F4424 3C4040207C 1C2040201C 3C4030403C
4428102844 4C9090907C 4464544C44 0008364100 0000770000 0041360800 0201020402
""")


def letter(columns):
    pen = TTGlyphPen(None)
    # A quadratic curve around this octagon is almost a circle.
    corner = RADIUS / math.cos(math.pi / 8)
    for x, column in enumerate(columns):
        for y in range(8):
            if column >> y & 1:
                middle = ((x + 0.5) * PITCH, (6.5 - y) * PITCH)
                turns = [-(step + 0.5) * math.pi / 4 for step in range(8)]
                points = [
                    (round(middle[0] + corner * math.cos(turn)), round(middle[1] + corner * math.sin(turn)))
                    for turn in turns
                ]
                pen.qCurveTo(*points, None)
                pen.closePath()
    return pen.glyph()


assert len(COLUMNS) == 5 * 95
glyphs = {".notdef": letter(b"\x7f\x41\x41\x41\x7f")}
characters = {}
for index in range(95):
    name = f"uni{32 + index:04X}"
    characters[32 + index] = name
    glyphs[name] = letter(COLUMNS[5 * index : 5 * index + 5])

font = FontBuilder(10 * PITCH, isTTF=True)
font.setupGlyphOrder(list(glyphs))
font.setupCharacterMap(characters)
font.setupGlyf(glyphs)
font.setupHorizontalMetrics({name: (6 * PITCH, 0) for name in glyphs})
font.setupHorizontalHeader(ascent=8 * PITCH, descent=-2 * PITCH)
font.setupNameTable({"familyName": "BeamSpeak Dots", "styleName": "Regular"})
font.setupOS2(sTypoAscender=8 * PITCH, sTypoDescender=-2 * PITCH, usWinAscent=8 * PITCH, usWinDescent=2 * PITCH)
font.setupPost()
font.save(sys.argv[1])
