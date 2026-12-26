#!/usr/bin/env python3
"""Draws the pictures of memory and time: memory.svg and processor.svg, beside this file.

Call it after a change here: python3 docs/pictures/draw.py
It needs nothing but Python. The site uses the finished files, so nobody has to run it.

The pictures have a light background of their own, so they can be read in every theme. The site
turns light and dark round in its dark themes (see pictures.css).
"""

from pathlib import Path

FOLDER = Path(__file__).parent
WIDTH = 750
TEXT = "#1c2733"
LINE = "#51606f"
BLUE = ("#cfe0f7", "#4a6fa5")
ORANGE = ("#fbdca8", "#a86a12")
GREEN = ("#cdeed3", "#3f7f4d")
GREY = ("#e4e7eb", "#8a95a1")
EMPTY = ("#ffffff", "#8a95a1")


class Picture:
    """Collects the parts of one picture."""

    def __init__(self, height, title):
        self.height = height
        self.parts = [
            f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" '
            f'width="{WIDTH}" height="{height}" role="img" '
            f'font-family="\'Open Sans\', \'DejaVu Sans\', sans-serif" font-size="14">',
            f"<title>{title}</title>",
            f'<rect width="{WIDTH}" height="{height}" fill="#fafbfc"/>',
        ]

    def text(self, x, y, text, anchor="start", weight="normal", size=14):
        self.parts.append(
            f'<text x="{x:g}" y="{y:g}" text-anchor="{anchor}" font-weight="{weight}" '
            f'font-size="{size}" fill="{TEXT}">{text}</text>'
        )

    def box(self, x, y, width, height, colours, dashed=False):
        fill, edge = colours
        dash = ' stroke-dasharray="4 3"' if dashed else ""
        self.parts.append(
            f'<rect x="{x:g}" y="{y:g}" width="{width:g}" height="{height:g}" '
            f'fill="{fill}" stroke="{edge}"{dash}/>'
        )

    def line(self, x1, y1, x2, y2, arrow=False):
        self.parts.append(
            f'<line x1="{x1:g}" y1="{y1:g}" x2="{x2:g}" y2="{y2:g}" stroke="{LINE}" '
            f'stroke-width="1.5"/>'
        )
        if arrow:
            self.parts.append(
                f'<path d="M{x2 - 5:g} {y2 - 9:g} L{x2:g} {y2:g} L{x2 + 5:g} {y2 - 9:g} Z" '
                f'fill="{LINE}"/>'
            )

    def save(self, name):
        (FOLDER / name).write_text("\n".join([*self.parts, "</svg>", ""]))


def memory():
    """16 Pages, right after `map` and after the first write."""
    picture = Picture(462, "From map to the first use of a Page")
    size, left = 33, 24
    # Blocks of RAM. Four in the middle belong to somebody else.
    blocks = 20
    others = range(8, 12)
    used = 3

    def state(top, title, is_used):
        picture.text(left, top, title, weight="bold", size=15)
        picture.text(left, top + 26, "Addresses of program 12, from 0x2000_0000_0000 on")
        row = top + 34
        for page in range(16):
            is_page = is_used and page == used
            picture.box(left + page * size, row, size, size, GREEN if is_page else EMPTY, not is_page)
            picture.text(left + (page + 0.5) * size, row + 22, page + 1, "middle", size=13)
        ram = row + size + 46
        for block in range(blocks):
            x = left + block * size
            if block in others:
                picture.box(x, ram, size, size, GREY)
            else:
                number = block if block < others.start else block - len(others)
                is_page = is_used and number == used
                picture.box(x, ram, size, size, GREEN if is_page else BLUE)
        picture.text(left + blocks * size + 6, ram + 22, "RAM", size=13)
        if is_used:
            x = left + (used + 0.5) * size
            picture.line(x, row + size, x, ram, arrow=True)
            picture.text(x + 14, row + size + 28, "address 0x2000_0000_3000 leads here")
        else:
            picture.text(left, row + size + 28, "no address leads to RAM yet")

    state(28, "1. After map", False)
    state(234, "2. After the first write to 0x2000_0000_3000", True)

    key = 440
    x = left
    for colours, label, width in [
        (BLUE, "set aside for program 12", 212),
        (GREEN, "a Page of program 12", 190),
        (GREY, "belongs to others", 150),
    ]:
        picture.box(x, key - 12, 14, 14, colours)
        picture.text(x + 20, key, label)
        x += width
    picture.save("memory.svg")


def processor():
    """The shares, and one period with two busy terminals."""
    picture = Picture(400, "How 100 ms of the processor are divided")
    left, scale = 25, 7  # 7 pixels for each ms

    def ruler(y, marks):
        for mark in marks:
            x = left + mark * scale
            picture.line(x, y, x, y + 6)
            anchor = "middle"
            picture.text(x, y + 21, f"{mark:g}", anchor, size=13)
        picture.text(left + 100 * scale, y + 38, "ms", "middle", size=13)

    picture.text(left, 28, "What each one can count on, in every period", weight="bold", size=15)
    # Name, thousandths of the time, colour.
    shares = [
        ("shell/1", 125, BLUE),
        ("shell/2", 125, ORANGE),
        ("shell/3", 125, EMPTY),
        ("shell/4", 125, EMPTY),
        ("terminals", 100, EMPTY),
        ("files", 70, EMPTY),
        ("disk", 60, EMPTY),
        ("screen", 60, EMPTY),
        ("root", 50, EMPTY),
        ("7 others", 150, EMPTY),
        ("", 10, GREY),
    ]
    assert sum(amount for _, amount, _ in shares) == 1000
    place = 0
    for name, amount, colours in shares:
        x, width = left + place * scale / 10, amount * scale / 10
        picture.box(x, 42, width, 46, colours)
        size = 12 if amount < 100 else 13
        picture.text(x + width / 2, 62, name, "middle", size=size)
        if name:
            label = "4 × 2.5" if name == "terminals" else f"{amount / 10:g}"
            picture.text(x + width / 2, 80, label, "middle", size=size)
        place += amount
    ruler(88, range(0, 101, 10))

    picture.text(
        left, 172, "One period, while 3 programs compute in terminal 1 and 1 in terminal 2",
        weight="bold", size=15,
    )
    # Who runs, from when, until when. A turn is 10 ms. See the rules in docs/spec/processor-time.md:
    # at 22.5 ms, program b is displaced and keeps the rest of its turn, which comes at 32.5 ms.
    # Program d goes on after 25 ms, because its turn is not over and nobody better waits.
    runs = [
        ("d", 0, 10), ("a", 10, 20), ("b", 20, 22.5), ("d", 22.5, 32.5), ("b", 32.5, 40),
        ("c", 40, 50), ("a", 50, 60), ("d", 60, 70), ("b", 70, 80), ("c", 80, 90), ("a", 90, 100),
    ]
    top = 206
    end_of_shares = 25
    for name, start, end in runs:
        colours = ORANGE if name == "d" else BLUE
        picture.box(left + start * scale, top, (end - start) * scale, 46, colours)
        picture.text(left + (start + end) / 2 * scale, top + 28, name, "middle")
    edge = left + end_of_shares * scale
    picture.line(edge, top - 24, edge, top + 52)
    picture.text(edge - 8, top - 10, "paid by the shares", "end", size=13)
    picture.text(edge + 8, top - 10, "spare time, which is free", size=13)
    ruler(top + 46, [0, 10, 20, 32.5, 40, 50, 60, 70, 80, 90, 100])

    y = 318
    for colours, label in [
        (BLUE, "a, b and c: terminal 1. They use 10 + 2.5 = 12.5 ms of the share of shell/1"),
        (ORANGE, "d: terminal 2. It uses 10 + 2.5 = 12.5 ms of the share of shell/2"),
        (GREY, "for the kernel itself, 1 ms"),
    ]:
        picture.box(left, y - 12, 14, 14, colours)
        picture.text(left + 22, y, label)
        y += 26
    picture.save("processor.svg")


if __name__ == "__main__":
    memory()
    processor()
