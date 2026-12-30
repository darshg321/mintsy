#!/usr/bin/env python3
"""The demo board as a drawing in thin lines, from its own KiCad file: `site/tools/drawing.py`. The result is kept in site/art/board.svg.

The style sheet uses it as a mask, so it takes the colour of the theme. Run it again when the board has changed.
"""
import math
import re
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
BOARD = HERE.parent / "boards/demo/hardware/Demo.kicad_pcb"


def read(text):
    """Lists of lists, as the file has them."""
    stack = [[]]
    for quoted, word, bracket in re.findall(r'"((?:[^"\\]|\\.)*)"|([^\s()"]+)|([()])', text):
        if bracket == "(":
            stack.append([])
        elif bracket == ")":
            done = stack.pop()
            stack[-1].append(done)
        else:
            stack[-1].append(word or quoted)
    return stack[0][0]


def every(node, name):
    return [one for one in node if isinstance(one, list) and one and one[0] == name]


def first(node, name):
    return next(iter(every(node, name)), None)


def spot(node, name):
    return [float(value) for value in first(node, name)[1:3]]


def turn(x, y, degrees):
    """KiCad turns against the clock, and its y goes down."""
    c, s = math.cos(math.radians(degrees)), math.sin(math.radians(degrees))
    return x * c + y * s, -x * s + y * c


def line(points, close=False):
    return "M" + "L".join(f"{x:.2f} {y:.2f}" for x, y in points) + ("Z" if close else "")


def round_through(start, middle, end):
    """An arc by three points."""
    (ax, ay), (bx, by), (cx, cy) = start, middle, end
    d = 2 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by))
    ux = ((ax * ax + ay * ay) * (by - cy) + (bx * bx + by * by) * (cy - ay) + (cx * cx + cy * cy) * (ay - by)) / d
    uy = ((ax * ax + ay * ay) * (cx - bx) + (bx * bx + by * by) * (ax - cx) + (cx * cx + cy * cy) * (bx - ax)) / d
    way = int((bx - ax) * (cy - ay) - (by - ay) * (cx - ax) > 0)
    return f"M{ax:.2f} {ay:.2f}A{math.dist(start, (ux, uy)):.2f} {math.dist(start, (ux, uy)):.2f} 0 0 {way} {cx:.2f} {cy:.2f}"


def circle(x, y, r):
    return f"M{x - r:.2f} {y:.2f}a{r:.2f} {r:.2f} 0 1 0 {2 * r:.2f} 0a{r:.2f} {r:.2f} 0 1 0 {-2 * r:.2f} 0"


def main():
    board = read(BOARD.read_text())
    edge, tracks, pads, print_ = [], [], [], []
    for one in every(board, "gr_line"):
        if first(one, "layer")[1] == "Edge.Cuts":
            edge.append(line([spot(one, "start"), spot(one, "end")]))
    for one in every(board, "gr_arc"):
        if first(one, "layer")[1] == "Edge.Cuts":
            edge.append(round_through(spot(one, "start"), spot(one, "mid"), spot(one, "end")))
    for one in every(board, "segment"):
        if first(one, "layer")[1] == "F.Cu":
            tracks.append(line([spot(one, "start"), spot(one, "end")]))
    for one in every(board, "via"):
        pads.append(circle(*spot(one, "at"), float(first(one, "size")[1]) / 2))
    for part in every(board, "footprint"):
        if first(part, "layer")[1] != "F.Cu":
            continue
        at = [float(value) for value in first(part, "at")[1:]]
        angle = at[2] if len(at) > 2 else 0

        def place(x, y):
            x, y = turn(x, y, angle)
            return at[0] + x, at[1] + y

        for pad in every(part, "pad"):
            layers = first(pad, "layers")[1:]
            if not any(name in ("F.Cu", "*.Cu") for name in layers):
                continue
            where = [float(value) for value in first(pad, "at")[1:]]
            x, y = place(*where[:2])
            wide, tall = spot(pad, "size")
            if pad[3] == "circle":
                pads.append(circle(x, y, wide / 2))
                continue
            own = where[2] if len(where) > 2 else 0
            corners = [turn(a * wide / 2, b * tall / 2, own) for a, b in ((-1, -1), (1, -1), (1, 1), (-1, 1))]
            pads.append(line([(x + dx, y + dy) for dx, dy in corners], True))
        for one in every(part, "fp_line"):
            if first(one, "layer")[1] == "F.SilkS":
                print_.append(line([place(*spot(one, "start")), place(*spot(one, "end"))]))
        for one in every(part, "fp_circle"):
            if first(one, "layer")[1] in ("F.SilkS", "F.Fab"):
                middle, rim = spot(one, "center"), spot(one, "end")
                print_.append(circle(*place(*middle), math.dist(middle, rim)))
    # The numbers of an arc between its ends are no places: take only what begins or ends a piece.
    ends = [(float(x), float(y)) for path in edge for x, y in (re.match(r"M(\S+?) (\S+?)[LA]", path).groups(), re.search(r"(\S+) (\S+)$", path.replace("L", " ")).groups())]
    left, top = min(x for x, _ in ends) - .3, min(y for _, y in ends) - .3
    wide, tall = max(x for x, _ in ends) + .3 - left, max(y for _, y in ends) + .3 - top

    def group(paths, width):
        return f'<path stroke-width="{width}" d="{"".join(paths)}"/>'

    out = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{left:.2f} {top:.2f} {wide:.2f} {tall:.2f}" fill="none" stroke="#000" stroke-linecap="round" stroke-linejoin="round">'
           f'{group(edge, .16)}{group(tracks, .1)}{group(pads, .1)}{group(print_, .07)}</svg>\n')
    to = HERE / "art/board.svg"
    to.parent.mkdir(exist_ok=True)
    to.write_text(out)
    print(f"{to}: {len(out) / 1000:.0f} kB, {wide:.1f} by {tall:.1f} mm, {len(tracks)} tracks, {len(pads)} pads and vias")


main()
