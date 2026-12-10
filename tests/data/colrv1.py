# Makes colrv1.ttf, the COLRv1 font src/x/font.rs tests with (#30):
# python3 colrv1.py colrv1.ttf, with fontTools installed.
# '0' is a plain outline and 'A' a COLRv1 paint: Xft fails on either.
import sys
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.colorLib.builder import buildCOLR, buildCPAL
from fontTools.ttLib.tables import otTables as ot

def box():
    p = TTGlyphPen(None)
    p.moveTo((100, 0)); p.lineTo((100, 700)); p.lineTo((500, 700)); p.lineTo((500, 0)); p.closePath()
    return p.glyph()

names = [".notdef", "zero", "A", "A.layer"]
fb = FontBuilder(1000, isTTF=True)
fb.setupGlyphOrder(names)
fb.setupCharacterMap({ord("0"): "zero", ord("A"): "A"})
empty = TTGlyphPen(None).glyph()
fb.setupGlyf({".notdef": empty, "zero": box(), "A": empty, "A.layer": box()})
fb.setupHorizontalMetrics({n: (600, 0) for n in names})
fb.setupHorizontalHeader(ascent=800, descent=-200)
fb.setupNameTable({"familyName": "rsterm COLRv1 test", "styleName": "Regular"})
fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
fb.setupPost()
fb.font["CPAL"] = buildCPAL([[(1.0, 0.0, 0.0, 1.0)]])
fb.font["COLR"] = buildCOLR({"A": {
    "Format": ot.PaintFormat.PaintGlyph,
    "Paint": {"Format": ot.PaintFormat.PaintSolid, "PaletteIndex": 0, "Alpha": 1.0},
    "Glyph": "A.layer",
}})
fb.save(sys.argv[1])
