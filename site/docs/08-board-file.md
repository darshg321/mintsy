title: The board file
about: The file board.toml says which KiCad project a board comes from, which programs run on it, what is plugged in and what is different from the drawing.
---
A bare KiCad project is enough to switch a board on. `board.toml` says the rest: programs, plugs, and what differs from the drawing. boardsim writes it into the project; you may edit it.

```
[board]
schematic = "~/kicad/my-board/my-board.kicad_sch"

[program.U1]
file = "~/firmware/build/firmware.bin"

[plugs.USB]
model = "UsbHost"
value = "USB cable to a computer"
wires = { VBUS = "J1.1", DM = "J1.2", DP = "J1.3", GND = "J1.5" }

[parts.X3]
params = { hz = 8e6 }

[set.U11]
temperature_c = 31.5
```

## The board

`schematic` or `pcb` is the file of KiCad. A design variant of KiCad 10 is chosen with `variant = "Cheap"`. `extends = "other/board.toml"` starts from another board file.

`faults = ["cut U2.1"]` switches the board on with a fault. `plugged = { USB1 = false }` leaves a plug out at first.

## Programs

`[program.U1]` is the program of the processor `U1`. `into = "U5"` puts it into a memory chip, from which the processor loads it. `build = "make"` is the command that makes the file. If the file is missing, a finding names this command.

## Plugs

A plug is something that is not on the board: a cable, a battery, a card, a motor, a display on wires. `model` says what it is, `wires` where its ends go: a pad like `J1.1`, or the name of a net.

With a board file, only what it names is plugged in.

## Parts and settings

`[parts.X3]` corrects what the library assumes about one part; the command `value` writes it. `[set.U11]` is what the command `set` does, right after the board was switched on: the temperature at a sensor, the position of a switch.
