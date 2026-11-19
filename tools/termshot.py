#!/usr/bin/env python3
"""Turn a terminal screen capture into a picture.

Reads the output of `tmux capture-pane -p -e` and paints what a terminal would show for it:
block glyphs (halves, quadrants, sextants) in their foreground and background colours. This
is a way to check what a program draws without looking at a real terminal.

A cell holding any other character is painted as a short bar in its foreground colour, so
text shows up as dashes. Wide characters are not handled, and octants are not decoded.

usage: termshot.py CAPTURE OUT.png [SCALE]

Each cell becomes 6x12 pixels times SCALE, the usual 1:2 cell shape.
"""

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
    """Rows of (pattern, fg, bg) cells, plus counts of what was found."""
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
            row.append((shape, *pen.colours()))
        rows.append(row)
    return rows, found, pen.kinds


def paint(rows, scale):
    """RGB bytes, width and height of the picture for `rows`."""
    cols = max((len(row) for row in rows), default=0)
    width, height = cols * 2 * SUB_COL_PX * scale, len(rows) * SUB_ROWS * scale
    run = SUB_COL_PX * scale
    blank = bytes(DEFAULT_BG) * (2 * run)
    lines = []
    for row in rows:
        for sub_row in range(SUB_ROWS):
            parts = []
            for shape, fg, bg in row:
                left, right = shape[sub_row]
                parts.append(bytes(fg if left else bg) * run + bytes(fg if right else bg) * run)
            parts.append(blank * (cols - len(row)))
            lines.extend([b"".join(parts)] * scale)
    return b"".join(lines), width, height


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
    scale = int(argv[3]) if len(argv) == 4 else 1
    with open(capture, encoding="utf-8", errors="replace") as source:
        rows, found, colour_kinds = read_cells(source.read())
    if not any(rows):
        sys.exit(f"{capture}: the capture is empty")
    rgb, width, height = paint(rows, scale)
    write_png(out, rgb, width, height)
    cols = max(len(row) for row in rows)
    glyphs = ", ".join(f"{kind} {count}" for kind, count in found.most_common())
    colours = ", ".join(f"{kind} {count}" for kind, count in colour_kinds.most_common()) or "none"
    print(f"{cols}x{len(rows)} cells -> {out} ({width}x{height})")
    print(f"glyphs: {glyphs}")
    print(f"colour codes: {colours}")


if __name__ == "__main__":
    main(sys.argv)
