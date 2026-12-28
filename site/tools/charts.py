"""Two charts of the physics page, drawn from what the program computed for the demo board (data/physics.json, from record.py)."""
import html
import math

WIDE, TALL = 1200, 380
LEFT, RIGHT, TOP, BOTTOM = 64, 24, 26, 44


def frame(x_marks, y_marks, x, y, x_name, y_name, inner, says):
    """Axes that stay in the background, and what is drawn on them."""
    lines = "".join(f'<path class="grid" d="M{LEFT} {y(at):.1f}H{WIDE - RIGHT}"/><text x="{LEFT - 10}" y="{y(at) + 4:.1f}" text-anchor="end">{text}</text>' for at, text in y_marks)
    below = "".join(f'<text x="{x(at):.1f}" y="{TALL - BOTTOM + 22}" text-anchor="middle">{text}</text>' for at, text in x_marks)
    names = (f'<text x="{WIDE - RIGHT}" y="{TALL - 4}" text-anchor="end">{x_name}</text><text x="{LEFT}" y="{TOP - 12}">{y_name}</text>')
    return (f'<div class="chart" tabindex="0"><svg viewBox="0 0 {WIDE} {TALL}" role="img" aria-label="{html.escape(says)}">{lines}{below}{names}{inner}</svg></div>')


def path(points):
    return "M" + "L".join(f"{x:.1f} {y:.1f}" for x, y in points)


def edge(data):
    """How an edge arrives at a pin, beside what it would be with ideal wires."""
    volts, step = data["volts"], data["step_ns"]
    end = step * (len(volts) - 1)
    high, low = max(max(volts), data["high"]) * 1.06, min(min(volts), 0) * 1.1 - .05

    def x(ns):
        return LEFT + ns / end * (WIDE - LEFT - RIGHT)

    def y(value):
        return TALL - BOTTOM - (value - low) / (high - low) * (TALL - BOTTOM - TOP)

    ideal = f'<path class="other" d="M{x(0):.1f} {y(0):.1f}V{y(data["high"]):.1f}H{x(end):.1f}"/>'
    real = f'<path class="line" d="{path([(x(at * step), y(value)) for at, value in enumerate(volts)])}"/>'
    top = max(range(len(volts)), key=lambda at: volts[at])
    words = (f'<text class="said" x="{x(end) - 8:.0f}" y="{y(data["high"]) + 46:.0f}" text-anchor="end">grey: with an ideal wire</text>'
             f'<circle class="dot" cx="{x(top * step):.1f}" cy="{y(volts[top]):.1f}" r="4"/>'
             f'<text class="said" x="{x(top * step) + 12:.0f}" y="{y(volts[top]) + 5:.0f}">as it arrives at {html.escape(data["pin"])}: up to {volts[top]:.1f} V</text>')
    marks_x = [(at, f"{at:g}") for at in ticks(0, end, 6)]
    marks_y = [(at, f"{at:g}") for at in ticks(low, high, 4)]
    return frame(marks_x, marks_y, x, y, "nanoseconds", "volts", ideal + real + words, data["says"])


def ticks(low, high, count):
    rough = (high - low) / count
    power = 10 ** math.floor(math.log10(rough))
    step = next(step * power for step in (1, 2, 5, 10) if step * power >= rough)
    first = math.ceil(low / step)
    return [round(at * step, 9) for at in range(first, math.floor(high / step) + 1)]


def spectrum(data):
    """The estimated field at 3 m with its range, and the limit for homes."""
    # Where nothing is radiated the program says -100.
    rows = [row for row in data["rows"] if 30 <= row[0] <= 1000 and row[3] > -90]
    top, bottom = max(60, max(row[3] for row in rows) + 4), -20

    def x(mhz):
        return LEFT + math.log(mhz / 30) / math.log(1000 / 30) * (WIDE - LEFT - RIGHT)

    def y(level):
        return TALL - BOTTOM - (max(level, bottom) - bottom) / (top - bottom) * (TALL - BOTTOM - TOP)

    band = path([(x(mhz), y(high)) for mhz, _, _, high in rows]) + "L" + path([(x(mhz), y(low)) for mhz, low, _, _ in reversed(rows)])[1:] + "Z"
    line = path([(x(mhz), y(level)) for mhz, _, level, _ in rows])
    limit = "M" + "L".join(f"{x(mhz):.1f} {y(level):.1f}" for mhz, level in data["limit"])
    level = data["limit"][-1][1]
    words = (f'<text class="said" x="{WIDE - RIGHT - 6}" y="{y(level) - 9:.0f}" text-anchor="end">{html.escape(data["limit_name"])}</text>')
    marks_x = [(at, f"{at}") for at in (30, 50, 100, 200, 300, 500, 1000)]
    marks_y = [(at, f"{at:g}") for at in ticks(bottom, top, 4)]
    return frame(marks_x, marks_y, x, y, "MHz", "dBµV/m at 3 m", f'<path class="range" d="{band}"/><path class="line" d="{line}"/><path class="limit" d="{limit}"/>{words}', data["says"])
