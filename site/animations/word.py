# Prints the word "mono" of the card as one SVG path, in the card's own coordinates, for
# MONO_WORD in word.mjs. It is a path and not <text> so that it looks the same wherever the
# SVG is shown (GitHub, crates.io, any system), with no font to load. Run once by hand:
#
#     woff2_decompress assets/fonts/geologica/Geologica-wght400-600.woff2   # writes the .ttf next to it
#     python3 site/animations/word.py assets/fonts/geologica/Geologica-wght400-600.ttf
#
# Geologica 600 (SIL OFL 1.1, assets/fonts) at the card's size, place and letter spacing.
import sys
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen

WORD, X, Y, SIZE, SPACING, WEIGHT = 'mono', 37.9, 213.7, 82.1, -2.1, 600

font = instantiateVariableFont(TTFont(sys.argv[1]), {'wght': WEIGHT})
glyphs = font.getGlyphSet()
cmap = font.getBestCmap()
scale = SIZE / font['head'].unitsPerEm
pen = SVGPathPen(glyphs, ntos=lambda v: f'{round(v, 1):g}')
x = X
for ch in WORD:
    name = cmap[ord(ch)]
    glyphs[name].draw(TransformPen(pen, (scale, 0, 0, -scale, x, Y)))
    x += glyphs[name].width * scale + SPACING
print(pen.getCommands())
