"""Make lapiSwitchIcons.ttf from FluentSystemIcons-Regular.ttf (fontTools).

    python subset_icons.py FluentSystemIcons-Regular.ttf

The icons get the code points that Segoe MDL2 Assets has for them, so that the
app names an icon the same way on every system.
"""

import pathlib
import sys

from fontTools import subset
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTFont

ICONS = {
    0xE70F: "edit",
    0xE711: "dismiss",
    0xE713: "settings",
    0xE721: "search",
    0xE72E: "lock_closed",
    0xE74E: "save",
    0xE76C: "chevron_right",
    0xE783: "error_circle",
    0xE785: "lock_open",
    0xE7BA: "warning",
    0xE81C: "history",
    0xE896: "arrow_download",
    0xE930: "checkmark_circle",
    0xE946: "info",
    0xE9CE: "question_circle",
    0xEA39: "dismiss_circle",
}
FAMILY = "lapiSwitch Icons"



def add_tiles(font):
    """Draw E80A, a grid of nine tiles, over the whole em square."""
    em = font["head"].unitsPerEm
    tile, step = em * 24 // 100, em * 38 // 100
    pen = TTGlyphPen(None)
    for x in range(0, 3 * step, step):
        for y in range(0, 3 * step, step):
            pen.moveTo((x, y))
            pen.lineTo((x, y + tile))
            pen.lineTo((x + tile, y + tile))
            pen.lineTo((x + tile, y))
            pen.closePath()
    font.setGlyphOrder(font.getGlyphOrder() + ["uniE80A"])
    font["glyf"]["uniE80A"] = pen.glyph()
    font["hmtx"]["uniE80A"] = (em, 0)
    for table in font["cmap"].tables:
        table.cmap[0xE80A] = "uniE80A"


font = TTFont(sys.argv[1], recalcTimestamp=False)
mapping = {code: f"ic_fluent_{name}_20_regular" for code, name in ICONS.items()}
for table in font["cmap"].tables:
    table.cmap = dict(mapping)
options = subset.Options()
options.layout_features = []
options.name_IDs = ["*"]
subsetter = subset.Subsetter(options)
subsetter.populate(unicodes=mapping)
subsetter.subset(font)

# An icon keeps a margin of 2 of its 20 units on each side, while Segoe MDL2
# Assets fills the em square. Cut the margin off to get the same size.
em = font["head"].unitsPerEm
margin = em // 10
for name in font.getGlyphOrder():
    glyph = font["glyf"][name]
    if glyph.numberOfContours > 0:
        glyph.coordinates.translate((-margin, -margin))
        glyph.recalcBounds(font["glyf"])
    font["hmtx"][name] = (em - 2 * margin, getattr(glyph, "xMin", 0))
em -= 2 * margin
font["head"].unitsPerEm = em
font["hhea"].ascent = font["OS/2"].sTypoAscender = font["OS/2"].usWinAscent = em
font["hhea"].descent = font["OS/2"].sTypoDescender = font["OS/2"].usWinDescent = 0

add_tiles(font)

for name_id, value in {
    0: "Copyright (c) 2020 Microsoft Corporation. MIT License.",
    1: FAMILY,
    3: FAMILY,
    4: FAMILY,
    6: "lapiSwitchIcons",
    10: "Subset of Fluent UI System Icons with changed code points.",
    11: "https://github.com/microsoft/fluentui-system-icons",
}.items():
    font["name"].setName(value, name_id, 3, 1, 0x409)
    font["name"].setName(value, name_id, 1, 0, 0)
font.save(pathlib.Path(__file__).with_name("lapiSwitchIcons.ttf"))
