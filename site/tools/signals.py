"""The lines between the sections of the site: real signals, recorded on a board in the simulator (data/signals.json, from record.py)."""
import json

WIDTH, HIGH, LOW = 3000, 6, 34


def draw(file, name):
    signal = json.loads(file.read_text())[name]
    kind = signal.get("kind", "levels")
    start, end = signal["from"], signal["to"]
    # The recorded time fills the middle, where every screen shows it; the line goes on to both sides.
    left, right = WIDTH / 2 - signal.get("width", 1240) / 2, WIDTH / 2 + signal.get("width", 1240) / 2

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
    return (f'<div class="signal"><svg viewBox="0 0 {WIDTH} 40" width="{WIDTH}" height="40" aria-hidden="true"><path{soft} d="{"".join(path)}"/></svg>'
            f'<p><span>{signal["says"]}</span><span>{signal["where"]}</span></p></div>')
