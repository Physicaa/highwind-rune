#!/usr/bin/env python3
"""Rebuild tests/data/scanner-symbols.ttf (requires fontTools).

The glyphs are drawn here, with no source fonts, under Rex Rune's MIT license.
The family name "Noto Sans Symbols 2" matches Rune's Linux symbol fallback list
so private fontconfig can make this face arrive asynchronously. The 1000-unit
em uses advances of 600 for .notdef, 900 for U+25A0 (■), and 300 for U+2B1D (⬝).
The space, M and the Arabic beh forms use 600 for the covered monospaced run.
"""

from pathlib import Path

from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen


def square(left, bottom, side):
    pen = TTGlyphPen(None)
    pen.moveTo((left, bottom))
    pen.lineTo((left, bottom + side))
    pen.lineTo((left + side, bottom + side))
    pen.lineTo((left + side, bottom))
    pen.closePath()
    return pen.glyph()


def main():
    glyphs = {
        ".notdef": TTGlyphPen(None).glyph(),
        "blackSquare": square(150, 100, 600),
        "whiteSmallSquare": square(50, 250, 200),
        "space": TTGlyphPen(None).glyph(),
        "M": square(100, 100, 400),
        "beh": square(100, 100, 400),
        "beh.init": square(200, 100, 400),
        "beh.medi": square(0, 100, 600),
        "beh.fina": square(0, 100, 400),
    }
    font = FontBuilder(1000, isTTF=True)
    font.setupGlyphOrder(list(glyphs))
    font.setupCharacterMap({
        0x0020: "space",
        0x004D: "M",
        0x0628: "beh",
        0x25A0: "blackSquare",
        0x2B1D: "whiteSmallSquare",
    })
    font.setupGlyf(glyphs)
    advances = {"blackSquare": 900, "whiteSmallSquare": 300}
    font.setupHorizontalMetrics(
        {
            name: (advances.get(name, 600), getattr(glyph, "xMin", 0))
            for name, glyph in glyphs.items()
        }
    )
    font.setupHorizontalHeader(ascent=800, descent=-200)
    font.setupNameTable({
        "familyName": "Noto Sans Symbols 2",
        "styleName": "Regular",
        "uniqueFontIdentifier": "Rex Rune scanner test symbols",
        "fullName": "Noto Sans Symbols 2 Regular",
        "psName": "RexRuneScannerSymbols-Regular",
        "licenseDescription": "MIT, see the Rex Rune repository LICENSE.",
    })
    font.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
    font.setupPost()
    addOpenTypeFeaturesFromString(font.font, """
        languagesystem DFLT dflt;
        languagesystem arab dflt;
        feature init { sub beh by beh.init; } init;
        feature medi { sub beh by beh.medi; } medi;
        feature fina { sub beh by beh.fina; } fina;
    """)
    font.font["head"].created = font.font["head"].modified = 3800000000
    font.save(Path(__file__).resolve().parents[1] / "tests/data/scanner-symbols.ttf")


if __name__ == "__main__":
    main()
