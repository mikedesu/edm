#!/usr/bin/env python3
"""Turn a terminal screen capture into a picture.

Reads the output of `tmux capture-pane -p -e` and paints what a terminal would show for it:
block glyphs (halves, quadrants, sextants) in their foreground and background colours. This
is a way to check what a program draws without looking at a real terminal.

Any other character is text, and is drawn with the glyphs of a console font: Terminus, as
Debian keeps it in /usr/share/consolefonts, which has a size of the very shape of a cell
here. TERMSHOT_FONT names another font to use, a PSF 2 file, gzipped or not. Where no font
is found, or the font does not know a character, the cell is painted as a short bar in its
foreground colour, so that text shows up as dashes. Bold and the like are not told apart,
wide characters are not handled, and octants are not decoded.

Three shapes are drawn as shapes and not from the font, which has a look-alike in their
place: the heavy line, which it draws light, the triangle that points right, which it draws
as an arrow, and the disc, which it draws small.

usage: termshot.py CAPTURE OUT.png [SCALE]

Each cell becomes 6x12 pixels times SCALE, the usual 1:2 cell shape. Without SCALE it is 1,
or what TERMSHOT_SCALE says: the tools that call this pass none.
"""

import gzip
import os
import re
import struct
import sys
import zlib
from collections import Counter

SUB_ROWS = 12  # sub-rows per cell: divisible by both 2 and 3
SUB_COL_PX = 3  # pixels per sub-column, which makes a cell 6x12
DEFAULT_FG = (229, 229, 229)
DEFAULT_BG = (0, 0, 0)

# Text and control sequences in a capture. Only SGR (ending in "m") matters here.
TOKEN = re.compile(r"\x1b\[([0-9;:]*)m|\x1b\[[0-9;?]*[A-Za-z]|\x1b[()][0-9A-Za-z]|[\x0e\x0f]|(.)")


def pattern(bits, rows):
    """Which halves of each sub-row are lit, for a glyph made of a 2 x `rows` grid of blocks.

    Bit (row * 2 + column) of `bits` lights that block.
    """
    span = SUB_ROWS // rows
    return tuple(
        (bool(bits >> (sub_row // span * 2) & 1), bool(bits >> (sub_row // span * 2 + 1) & 1))
        for sub_row in range(SUB_ROWS)
    )


def glyph_table():
    table = {
        " ": ("space", pattern(0b0000, 2)),
        "█": ("full", pattern(0b1111, 2)),
        "▀": ("half", pattern(0b0011, 2)),
        "▄": ("half", pattern(0b1100, 2)),
        "▌": ("half-column", pattern(0b0101, 2)),
        "▐": ("half-column", pattern(0b1010, 2)),
    }
    # Bit 0 upper left, bit 1 upper right, bit 2 lower left, bit 3 lower right.
    quadrants = {
        "▘": 1, "▝": 2, "▖": 4, "▗": 8, "▚": 9,
        "▞": 6, "▙": 13, "▛": 7, "▜": 11, "▟": 14,
    }
    for char, bits in quadrants.items():
        table[char] = ("quadrant", pattern(bits, 2))
    # Sextants U+1FB00.. encode patterns 1 to 62 in order, skipping 21 and 42: those are the two
    # half columns, which Unicode already had.
    bits = 0
    for code in range(0x1FB00, 0x1FB3C):
        bits += 1
        if bits in (21, 42):
            bits += 1
        table[chr(code)] = ("sextant", pattern(bits, 3))
    return table


TEXT_BAR = tuple((5 <= sub_row <= 6, 5 <= sub_row <= 6) for sub_row in range(SUB_ROWS))

FONT_FOLDER = "/usr/share/consolefonts"
# The console fonts text is drawn with, by how many pixels wide their glyphs are. Both have
# glyphs twice as high as wide, as a cell is here. The wider one fits a scale that is even.
FONT_FILES = {12: "Uni2-Terminus24x12.psf.gz", 6: "Uni2-Terminus12x6.psf.gz"}


class Font:
    """A console font in PSF 2 form: one small bitmap for each character it knows."""

    def __init__(self, path):
        opener = gzip.open if path.endswith(".gz") else open
        with opener(path, "rb") as source:
            data = source.read()
        if data[:4] != b"\x72\xb5\x4a\x86":
            raise ValueError("it is not a PSF 2 font")
        header, flags, count, size, self.height, self.width = struct.unpack("<6I", data[8:32])
        if not flags & 1:
            raise ValueError("it does not say which characters its glyphs stand for")
        self.path = path
        self.stride = (self.width + 7) // 8
        self.glyphs = {}
        # After the bitmaps comes, for each glyph in turn, what it stands for: characters in
        # UTF-8, ended by 0xFF. Whatever follows a 0xFE before that is several characters
        # drawn as one, which nothing here has a use for.
        at = header + count * size
        for index in range(count):
            end = data.index(b"\xff", at)
            bitmap = data[header + index * size:header + (index + 1) * size]
            for char in data[at:end].split(b"\xfe")[0].decode("utf-8", errors="ignore"):
                self.glyphs.setdefault(char, bitmap)
            at = end + 1

    def rows(self, char, fg, bg, times):
        """The rows of pixels of a cell showing `char`, each dot of the font `times` pixels
        a side. `None` if the font does not know the character."""
        bitmap = self.glyphs.get(char)
        if bitmap is None:
            return None
        lit, dark = bytes(fg) * times, bytes(bg) * times
        rows = []
        for top in range(0, self.height * self.stride, self.stride):
            dots = bitmap[top:top + self.stride]
            row = b"".join(lit if dots[x // 8] & 0x80 >> x % 8 else dark for x in range(self.width))
            rows.extend([row] * times)
        return rows


def heavy_line(_x, y, _width, height):
    """U+2501: a line from side to side, three times as thick as the light one."""
    thick = max(2, height // 8)
    top = (height - thick) // 2
    return top <= y < top + thick


def triangle(x, y, width, height):
    """U+25B6: a filled triangle that points right."""
    left, right, half = 0.15 * width, 0.85 * width, 0.42 * width
    across, down = x + 0.5, y + 0.5
    reach = half * (right - across) / (right - left)
    return left <= across <= right and abs(down - height / 2) <= reach


def disc(x, y, width, height):
    """U+25CF: a filled circle."""
    return (x + 0.5 - width / 2) ** 2 + (y + 0.5 - height / 2) ** 2 <= (0.42 * width) ** 2


# Characters painted as shapes, each by a function that says of a pixel in a cell of a given
# size whether it is lit.
SHAPES = {"━": heavy_line, "▶": triangle, "●": disc}


def shape_rows(shape, fg, bg, width, height):
    """The rows of pixels of a cell that shows a shape."""
    lit, dark = bytes(fg), bytes(bg)
    return [
        b"".join(lit if shape(x, y, width, height) else dark for x in range(width))
        for y in range(height)
    ]


def find_font(scale):
    """The font to draw text with in cells of this scale, or `None` if there is none here."""
    cell_width, cell_height = 2 * SUB_COL_PX * scale, SUB_ROWS * scale
    named = os.environ.get("TERMSHOT_FONT")
    if named:
        try:
            font = Font(named)
        except (OSError, ValueError, struct.error) as error:
            sys.exit(f"TERMSHOT_FONT: {named}: {error}")
        if cell_width % font.width or cell_width // font.width * font.height != cell_height:
            sys.exit(
                f"TERMSHOT_FONT: {named}: glyphs of {font.width}x{font.height} do not fill "
                f"a cell of {cell_width}x{cell_height}"
            )
        return font
    for width in sorted(FONT_FILES, reverse=True):
        if cell_width % width == 0:
            try:
                return Font(os.path.join(FONT_FOLDER, FONT_FILES[width]))
            except (OSError, ValueError, struct.error):
                pass
    return None


def xterm_colour(index):
    """RGB of an entry in the xterm 256-colour palette."""
    if index < 16:
        basic = [
            (0, 0, 0), (205, 0, 0), (0, 205, 0), (205, 205, 0),
            (0, 0, 238), (205, 0, 205), (0, 205, 205), (229, 229, 229),
            (127, 127, 127), (255, 0, 0), (0, 255, 0), (255, 255, 0),
            (92, 92, 255), (255, 0, 255), (0, 255, 255), (255, 255, 255),
        ]
        return basic[index]
    if index >= 232:
        level = 8 + 10 * (index - 232)
        return (level, level, level)
    steps = [0, 95, 135, 175, 215, 255]
    index -= 16
    return (steps[index // 36], steps[index // 6 % 6], steps[index % 6])


class Pen:
    """Current drawing colours. tmux carries them across lines and emits only changes."""

    def __init__(self):
        self.fg, self.bg, self.reverse = DEFAULT_FG, DEFAULT_BG, False
        self.kinds = Counter()

    def apply(self, params):
        codes = [int(code) if code else 0 for code in re.split("[;:]", params)] if params else [0]
        i = 0
        while i < len(codes):
            code = codes[i]
            if code == 0:
                self.fg, self.bg, self.reverse = DEFAULT_FG, DEFAULT_BG, False
            elif code == 7:
                self.reverse = True
            elif code == 27:
                self.reverse = False
            elif code == 39:
                self.fg = DEFAULT_FG
            elif code == 49:
                self.bg = DEFAULT_BG
            elif code in (38, 48) and i + 1 < len(codes):
                if codes[i + 1] == 2:
                    colour, kind, i = tuple(codes[i + 2:i + 5]), "24-bit", i + 4
                else:
                    colour, kind, i = xterm_colour(codes[i + 2]), "256-colour", i + 2
                self.kinds[kind] += 1
                if code == 38:
                    self.fg = colour
                else:
                    self.bg = colour
            elif 30 <= code <= 37 or 90 <= code <= 97:
                self.fg = xterm_colour(code - 30 if code < 90 else code - 82)
                self.kinds["basic"] += 1
            elif 40 <= code <= 47 or 100 <= code <= 107:
                self.bg = xterm_colour(code - 40 if code < 100 else code - 92)
                self.kinds["basic"] += 1
            i += 1

    def colours(self):
        return (self.bg, self.fg) if self.reverse else (self.fg, self.bg)


def read_cells(text):
    """Rows of (pattern, character, fg, bg) cells, plus counts of what was found. The
    character is `None` in a cell that holds a block glyph, which its pattern says all of."""
    glyphs = glyph_table()
    pen = Pen()
    found = Counter()
    rows = []
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    for line in lines:
        row = []
        for token in TOKEN.finditer(line):
            if token.group(2) is None:
                if token.group(0).endswith("m"):
                    pen.apply(token.group(1))
                continue
            kind, shape = glyphs.get(token.group(2), ("text", TEXT_BAR))
            found[kind] += 1
            row.append((shape, token.group(2) if kind == "text" else None, *pen.colours()))
        rows.append(row)
    return rows, found, pen.kinds


def paint(rows, scale, font):
    """RGB bytes, width and height of the picture for `rows`, and a count of the characters
    of text that `font` has no glyph for. With no font, all text is left to its bars."""
    cols = max((len(row) for row in rows), default=0)
    width, height = cols * 2 * SUB_COL_PX * scale, len(rows) * SUB_ROWS * scale
    run = SUB_COL_PX * scale
    blank = bytes(DEFAULT_BG) * (2 * run)
    times = 2 * run // font.width if font else 0
    drawn, unknown = {}, Counter()
    lines = []
    for row in rows:
        cells = []
        for shape, char, fg, bg in row:
            letter = None
            if char in SHAPES:
                if (char, fg, bg) not in drawn:
                    size = (2 * run, SUB_ROWS * scale)
                    drawn[char, fg, bg] = shape_rows(SHAPES[char], fg, bg, *size)
                letter = drawn[char, fg, bg]
            elif char is not None and font:
                if (char, fg, bg) not in drawn:
                    drawn[char, fg, bg] = font.rows(char, fg, bg, times)
                letter = drawn[char, fg, bg]
                if letter is None:
                    unknown[char] += 1
            cells.append((shape, letter, fg, bg))
        for y in range(SUB_ROWS * scale):
            parts = []
            for shape, letter, fg, bg in cells:
                if letter is not None:
                    parts.append(letter[y])
                else:
                    left, right = shape[y // scale]
                    parts.append(bytes(fg if left else bg) * run + bytes(fg if right else bg) * run)
            parts.append(blank * (cols - len(row)))
            lines.append(b"".join(parts))
    return b"".join(lines), width, height, unknown


def write_png(path, rgb, width, height):
    def chunk(tag, data):
        body = tag + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    stride = width * 3
    scanlines = b"".join(b"\x00" + rgb[y * stride:(y + 1) * stride] for y in range(height))
    with open(path, "wb") as out:
        out.write(b"\x89PNG\r\n\x1a\n")
        out.write(chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)))
        out.write(chunk(b"IDAT", zlib.compress(scanlines, 6)))
        out.write(chunk(b"IEND", b""))


def main(argv):
    if len(argv) not in (3, 4):
        sys.exit((__doc__ or "").strip())
    capture, out = argv[1], argv[2]
    scale = argv[3] if len(argv) == 4 else os.environ.get("TERMSHOT_SCALE", "1")
    if not scale.isdecimal() or int(scale) < 1:
        sys.exit(f"the scale is a whole number, 1 or more, and not '{scale}'")
    scale = int(scale)
    with open(capture, encoding="utf-8", errors="replace") as source:
        rows, found, colour_kinds = read_cells(source.read())
    if not any(rows):
        sys.exit(f"{capture}: the capture is empty")
    font = find_font(scale)
    rgb, width, height, unknown = paint(rows, scale, font)
    write_png(out, rgb, width, height)
    cols = max(len(row) for row in rows)
    glyphs = ", ".join(f"{kind} {count}" for kind, count in found.most_common())
    colours = ", ".join(f"{kind} {count}" for kind, count in colour_kinds.most_common()) or "none"
    print(f"{cols}x{len(rows)} cells -> {out} ({width}x{height})")
    print(f"glyphs: {glyphs}")
    print(f"colour codes: {colours}")
    if font is None:
        print("text: shown as dashes, for want of a console font")
    elif found["text"]:
        print(f"text: drawn with {font.path}")
    if unknown:
        dashes = ", ".join(f"{char!r} {count}" for char, count in unknown.most_common())
        print(f"text the font has no glyph for, shown as dashes: {dashes}")


if __name__ == "__main__":
    main(sys.argv)
