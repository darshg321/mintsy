#!/usr/bin/env python3
"""Draws the example board `long-clock`: an ESP32-S3 that reads the identification of a flash chip over a clock line of 33 cm.

R1 sits in the clock line right behind the processor. As drawn it is 0 ohms, and the unterminated line rings so much that the flash chip sees
two edges for one. With 100 ohms ("fault: value R1 100") the board works. Run it again after a change: python3 make.py > long-clock.kicad_pcb
"""
nets, items = ["", "GND"], []


def net(name):
    if name not in nets:
        nets.append(name)
    return f'(net {nets.index(name)} "{name}")'


def part(reference, value, footprint, at, pads, size):
    x, y = at
    drawn = "".join(
        f'(pad "{number}" smd rect (at {px} {py}) (size {w} {h}) (layers "F.Cu" "F.Mask" "F.Paste") {net(name) if name else ""})'
        for number, name, px, py, w, h in pads
    )
    w, h = size
    box = f'(fp_rect (start {-w / 2} {-h / 2}) (end {w / 2} {h / 2}) (stroke (width 0.12) (type solid)) (fill no) (layer "F.SilkS"))'
    items.append(
        f'(footprint "{footprint}" (layer "F.Cu") (at {x} {y}) (property "Reference" "{reference}" (at 0 {-h / 2 - 1} 0) (layer "F.SilkS")'
        f' (effects (font (size 1 1) (thickness 0.15)))) (property "Value" "{value}" (at 0 {h / 2 + 1} 0) (layer "F.Fab")'
        f" (effects (font (size 1 1) (thickness 0.15)))) (attr smd) {box}{drawn})"
    )
    for number, name, px, py, *_ in pads:
        if name == "GND":
            via(x + px, y + py)


def via(x, y):
    items.append(f'(via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))')


def track(name, points, width=0.2):
    index = net(name).split()[1]
    for (a, b), (c, d) in zip(points, points[1:]):
        items.append(f'(segment (start {a} {b}) (end {c} {d}) (width {width}) (layer "F.Cu") (net {index}))')


ROLES = {1: "GND", 2: "+3V3", 3: "EN", 13: "USB_DM", 14: "USB_DP", 18: "CLK_A", 19: "MOSI", 20: "MISO", 21: "CS", 40: "GND", 41: "GND"}
pads = []
for n in range(1, 41):
    if n <= 14:
        pads.append((n, ROLES.get(n), -8.75, -8.25 + 1.27 * (n - 1), 1.5, 0.9))
    elif n <= 26:
        pads.append((n, ROLES.get(n), -6.985 + 1.27 * (n - 15), 9.5, 0.9, 1.5))
    else:
        pads.append((n, ROLES.get(n), 8.75, 8.26 - 1.27 * (n - 27), 1.5, 0.9))
pads.append((41, "GND", -1.5, -1.0, 3.9, 3.9))
MODULE = (25.0, 24.0)
part("U1", "ESP32-S3-WROOM-1-N8", "RF_Module:ESP32-S3-WROOM-1", MODULE, pads, (18, 25.5))


def pin(n):
    return next((MODULE[0] + x, MODULE[1] + y) for number, _, x, y, *_ in pads if number == n)


flash = [(1, "CS"), (2, "MISO"), (3, "+3V3"), (4, "GND"), (5, "MOSI"), (6, "CLK"), (7, "+3V3"), (8, "+3V3")]
FLASH = (88.0, 52.0)
# turned round: pins 5 to 8 are on the left
place = {n: (2.7 if n <= 4 else -2.7, (1.905 - 1.27 * (n - 1)) if n <= 4 else (-1.905 + 1.27 * (n - 5))) for n in range(1, 9)}
part("U2", "W25Q128JVSIQ", "Package_SO:SOIC-8_5.3x5.3mm_P1.27mm", FLASH, [(n, name, *place[n], 1.6, 0.6) for n, name in flash], (6, 6))


def foot(n):
    return (FLASH[0] + place[n][0], FLASH[1] + place[n][1])


def two(reference, value, footprint, at, one, other):
    part(reference, value, footprint, at, [(1, one, -0.48, 0, 0.56, 0.62), (2, other, 0.48, 0, 0.56, 0.62)], (2, 1))


ck = pin(18)
two("R1", "0", "Resistor_SMD:R_0402_1005Metric", (ck[0] + 0.48, 38.0), "CLK_A", "CLK")
two("R2", "10k", "Resistor_SMD:R_0402_1005Metric", (12.0, 18.3), "+3V3", "EN")
two("C1", "1uF", "Capacitor_SMD:C_0402_1005Metric", (12.0, 20.0), "EN", "GND")
two("C2", "10uF", "Capacitor_SMD:C_0402_1005Metric", (12.0, 16.0), "+3V3", "GND")
two("C3", "100nF", "Capacitor_SMD:C_0402_1005Metric", (85.78, 57.0), "+3V3", "GND")
two("C4", "10uF", "Capacitor_SMD:C_0402_1005Metric", (12.0, 9.0), "+3V3", "GND")
two("C5", "10uF", "Capacitor_SMD:C_0402_1005Metric", (5.0, 13.5), "VBUS", "GND")
part("U3", "AMS1117-3.3", "Package_TO_SOT_SMD:SOT-223-3_TabPin2", (6.0, 5.5),
     [(1, "GND", -2.3, 3.15, 1.5, 2), (2, "+3V3", 0, 3.15, 1.5, 2), (3, "VBUS", 2.3, 3.15, 1.5, 2), (4, "+3V3", 0, -3.15, 3.8, 2)], (7, 4))
part("J1", "USB", "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical", (3.0, 40.0),
     [(n, name, 0, 2.54 * (n - 1), 1.7, 1.7) for n, name in enumerate(["VBUS", "USB_DM", "USB_DP", "GND"], 1)], (2.5, 11))

# the clock wanders over the board before it gets to the flash chip
way = [(ck[0] + 0.96, 38.0), (ck[0] + 0.96, 40.0)]
for lane in range(5):
    y = 40.0 + 2.5 * lane
    way += [(14.0 if lane % 2 else 78.0, y)]
    way += [(way[-1][0], y + 2.5)] if lane < 4 else [(80.0, y), (80.0, foot(6)[1]), foot(6)]
track("CLK", way)
track("CLK_A", [ck, (ck[0], 38.0)])
length = sum(((a - c) ** 2 + (b - d) ** 2) ** 0.5 for (a, b), (c, d) in zip(way, way[1:]))

for name, number, lane, column, top, side, end in [
    ("CS", 21, 34.6, 38.0, 3.0, 97.0, 1), ("MISO", 20, 35.3, 40.0, 6.0, 95.0, 2), ("MOSI", 19, 36.0, 42.0, 10.0, 83.5, 5)
]:
    a, b = pin(number), foot(end)
    track(name, [a, (a[0], lane), (column, lane), (column, top), (side, top), (side, b[1]), b])
track("USB_DM", [pin(13), (8.0, pin(13)[1]), (8.0, 42.54), (3.0, 42.54)])
track("USB_DP", [pin(14), (10.0, pin(14)[1]), (10.0, 45.08), (3.0, 45.08)])
track("+3V3", [(6.0, 8.65), (6.0, 2.35), (11.52, 2.35), (11.52, 18.3)], 0.5)
track("+3V3", [(11.52, 15.0), (14.0, 15.0), (14.0, pin(2)[1]), pin(2)], 0.5)
track("+3V3", [(6.0, 2.35), (1.0, 2.35), (1.0, 60.0), (foot(8)[0], 60.0), foot(8), foot(7)], 0.5)
track("+3V3", [foot(8), (88.0, foot(8)[1]), (88.0, foot(3)[1]), foot(3)], 0.3)
track("EN", [(12.48, 18.3), pin(3)])
track("EN", [(12.48, 18.3), (11.52, 20.0)])
track("VBUS", [(8.3, 8.65), (8.3, 12.0), (4.52, 12.0), (4.52, 13.5), (3.0, 13.5), (3.0, 40.0)], 0.5)

W, H = 100.0, 64.0
corners = f"(xy 0.7 0.7) (xy {W - 0.7} 0.7) (xy {W - 0.7} {H - 0.7}) (xy 0.7 {H - 0.7})"
items.append(
    f'(zone (net 1) (net_name "GND") (layer "B.Cu") (hatch edge 0.5) (connect_pads yes (clearance 0.2)) (min_thickness 0.25)'
    f" (fill yes (thermal_gap 0.5) (thermal_bridge_width 0.5)) (polygon (pts {corners}))"
    f' (filled_polygon (layer "B.Cu") (pts {corners})))'
)
items.append(f'(gr_rect (start 0 0) (end {W} {H}) (stroke (width 0.1) (type solid)) (fill no) (layer "Edge.Cuts"))')
layers = '(0 "F.Cu" signal) (2 "B.Cu" signal) (5 "F.SilkS" user) (7 "B.SilkS" user) (1 "F.Mask" user) (3 "B.Mask" user) (13 "F.Paste" user) (15 "B.Paste" user) (25 "Edge.Cuts" user) (35 "F.Fab" user)'
stackup = (
    '(stackup (layer "F.Mask" (type "Top Solder Mask") (thickness 0.01)) (layer "F.Cu" (type "copper") (thickness 0.035))'
    ' (layer "dielectric 1" (type "core") (thickness 1.51) (material "FR4") (epsilon_r 4.5) (loss_tangent 0.02))'
    ' (layer "B.Cu" (type "copper") (thickness 0.035)) (layer "B.Mask" (type "Bottom Solder Mask") (thickness 0.01)))'
)
names = "".join(f'(net {n} "{name}")\n' for n, name in enumerate(nets))
print(f'(kicad_pcb (version 20241229) (generator "make.py") (general (thickness 1.6)) (paper "A4")\n(layers {layers})\n(setup {stackup} (pad_to_mask_clearance 0))\n{names}' + "\n".join(items) + "\n)")
import sys
print(f"clock line {length:.0f} mm", file=sys.stderr)
