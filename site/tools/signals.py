"""The lines between the sections of the site: real signals, recorded on a board in the simulator (data/signals.json, from record.py)."""
import html
import json

WIDTH, HIGH, LOW = 4400, 6, 34


def draw(file, name):
    signal = json.loads(file.read_text())[name]
    kind = signal.get("kind", "levels")
    start, end = signal["from"], signal["to"]
    # The recorded time begins at the left, where every screen shows it; the line goes on to both sides.
    left, right = 1500, 1500 + signal.get("width", 1240)

    def x(time):
        return left + (time - start) / (end - start) * (right - left)

    if kind == "levels":
        level = signal["starts"]
        path = [f"M0 {HIGH + .5 if level else LOW + .5}"]
        for time, after in signal["edges"]:
            if after == level or not start <= time <= end:
                continue
            path.append(f"H{round(x(time)) + .5}V{HIGH + .5 if after else LOW + .5}")
            level = after
        path.append(f"H{WIDTH}")
        soft = ""
    else:
        values = signal["values"]
        low, high = min(values), max(values)

        def y(value):
            return LOW - (value - low) / ((high - low) or 1) * (LOW - HIGH)

        step = (end - start) / (len(values) - 1)
        path = [f"M0 {y(values[0]):.1f}"] + [f"L{x(start + at * step):.1f} {y(value):.1f}" for at, value in enumerate(values)] + [f"H{WIDTH}"]
        soft = ' class="soft"'
    return (f'<div class="signal wide" title="{html.escape(signal["says"])} ({html.escape(signal["where"])})"><svg style="--from:{left:.0f}px" viewBox="0 0 {WIDTH} 40" width="{WIDTH}" height="40" '
            f'preserveAspectRatio="none" aria-hidden="true"><path{soft} d="{"".join(path)}"/></svg></div>')


def follow(file):
    """One press of a button, from the contact to the light."""
    found = json.loads(file.read_text()).get("follow")
    if not found:
        return ""
    names = [("The button, SW1", "goes down and bounces"), ("The light, D4", "on while its pin is low")]
    wide, left, high, room = 760, 214, 34, 74
    drawn = []

    def x(time):
        return left + time / found["to"] * (wide - left)

    for at, (row, (name, about)) in enumerate(zip(found["rows"], names)):
        top = 14 + at * room
        level = row["starts"]
        path = [f"M{left} {top if level else top + high}"]
        for time, after in row["edges"]:
            path.append(f"H{x(time):.1f}V{top if after else top + high}")
        drawn.append(f'<text class="said" x="0" y="{top + 14}">{name}</text><text x="0" y="{top + 33}">{about}</text><path class="line" d="{"".join(path)}H{wide}"/>')
    below = 14 + 2 * room - 14
    marks = "".join(f'<text x="{min(x(ms * 1e6), wide):.0f}" y="{below + 24}" text-anchor="{"start" if ms == 0 else "end" if ms == 2 else "middle"}">{ms:g} ms</text>' for ms in (0, .5, 1, 1.5, 2))
    return (f'<figure class="figure"><div class="chart" tabindex="0"><svg viewBox="0 0 {wide} {below + 32}" role="img" aria-label="Two recorded lines: the button and the light. Every bounce of the button is a flicker of the light.">'
            f'{"".join(drawn)}<path class="grid" d="M{left} {below + 4}H{wide}"/>{marks}</svg></div>'
            "<figcaption>Recorded on the iCEBreaker. Nobody told the light to flicker: the contact bounces, and the design in the FPGA passes every bounce on.</figcaption></figure>")
