"""Writes the blank font of src/live.ts (BLANK) as base64: one glyph, empty and without width, for
every character and every emoji variation sequence. Run: python3 scripts/blank-font.py (fontTools)."""
import base64
import io
import struct

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables.DefaultTable import DefaultTable

fb = FontBuilder(1000, isTTF=True)
fb.setupGlyphOrder([".notdef", "b"])
fb.setupCharacterMap({0x20: "b"})
empty = TTGlyphPen(None).glyph()
fb.setupGlyf({".notdef": empty, "b": empty})
fb.setupHorizontalMetrics({".notdef": (0, 0), "b": (0, 0)})
fb.setupHorizontalHeader(ascent=0, descent=0)
fb.setupOS2(usFirstCharIndex=0x20, usLastCharIndex=0xFFFF)
fb.setupPost(keepGlyphNames=False)
fb.setupNameTable({"familyName": "b", "styleName": "R"})
font = fb.font

# Format 14: the variation selectors for text and emoji, in the blocks that have such sequences.
ranges = [(0x20, 0xE0)] + [(x, 256) for x in [*range(0x2000, 0x3300, 256), *range(0x1F000, 0x1FB00, 256)]]
uvs = struct.pack(">I", len(ranges)) + b"".join(x.to_bytes(3, "big") + bytes([n - 1]) for x, n in ranges)
head = 10 + 2 * 11
f14 = struct.pack(">HII", 14, head + len(uvs), 2) + b"".join(v.to_bytes(3, "big") + struct.pack(">II", head, 0) for v in (0xFE0E, 0xFE0F)) + uvs
# Format 13: one glyph for all characters.
f13 = struct.pack(">HHIII", 13, 0, 28, 0, 1) + struct.pack(">III", 0x20, 0x10FFFF, 1)
cmap = DefaultTable("cmap")
cmap.data = struct.pack(">HH", 0, 2) + struct.pack(">HHI", 0, 5, 20) + struct.pack(">HHI", 3, 10, 20 + len(f14)) + f14 + f13
os2 = font["OS/2"]
os2.recalcAvgCharWidth = os2.updateFirstAndLastCharIndex = lambda *_: 0  # they read the cmap
font.tables["cmap"] = cmap
font["head"].created = font["head"].modified = 0
font.recalcTimestamp = False
out = io.BytesIO()
font.save(out)
print(base64.b64encode(out.getvalue()).decode())
