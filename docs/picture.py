#!/usr/bin/env python3
"""Draws the coloured output of a terminal as an SVG: picture.py < output.txt > picture.svg"""

import re
import sys
from html import escape

WIDTH, HEIGHT, MARGIN = 8.4, 20, 20
COLOURS = {"31": "#ff7b72", "32": "#7ee787"}

lines = [line.rstrip() for line in sys.stdin.read().replace("\r", "").strip("\n").split("\n")]
columns = max(len(re.sub(r"\x1b\[[0-9;]*m", "", line)) for line in lines)
width, height = round(columns * WIDTH + 2 * MARGIN), len(lines) * HEIGHT + 2 * MARGIN

print(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}">')
print(f'<rect width="{width}" height="{height}" rx="8" fill="#0d1117"/>')
print('<g font-family="ui-monospace,SFMono-Regular,Menlo,Consolas,monospace" font-size="14" fill="#e6edf3">')
style = set()
for number, line in enumerate(lines):
    column = 0
    for piece in re.split(r"(\x1b\[[0-9;]*m)", line):
        if code := re.fullmatch(r"\x1b\[([0-9;]*)m", piece):
            style = set() if code[1] in ("", "0") else style | set(code[1].split(";"))
            continue
        if text := piece.strip(" "):
            start = column + len(piece) - len(piece.lstrip(" "))
            look = ' font-weight="600"' if "1" in style else ""
            look += ' fill="#9198a1"' if "2" in style else ""
            look += "".join(f' fill="{COLOURS[code]}"' for code in style if code in COLOURS)
            x, y = MARGIN + start * WIDTH, MARGIN + (number + 0.72) * HEIGHT
            print(
                f'<text x="{x:.1f}" y="{y:.1f}" textLength="{len(text) * WIDTH:.1f}"{look} '
                f'xml:space="preserve">{escape(text)}</text>'
            )
        column += len(piece)
print("</g>\n</svg>")
