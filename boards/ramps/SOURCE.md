# RAMPS 1.4

The shield for the Arduino Mega 2560 that most 3D printers of the RepRap project ran on: sockets for five stepper drivers, three outputs for heaters and fan,
three thermistors, six end switches. Redrawn in KiCad from the original by Matthieu Masson.

- Repository: https://github.com/matt3u/RAMPS-1.4_KiCad
- Commit: ea33bdf253b7a8aa695ff820b05b6ff0bcea4b7c
- Folder: ramps
- Files: /RAMPS_1-41.kicad_pcb /RAMPS_1-41.sch /RAMPS_1-41.pro /README.md
- Upgrade: RAMPS_1-41.kicad_pcb
- Licence: GPL 3 or later, as the manual of RAMPS says that lies in the repository, and https://reprap.org/wiki/RAMPS_1.4. For the drawing in KiCad the repository names none of its own

`tools/fetch-board.sh ramps` fetches it into `.ref/boards`; nothing of it is kept in this repository. The files are of KiCad 5, so the script has `kicad-cli`
bring the board to the present format. Only the board is used: there are no pins with functions, the pads are called after them.

## What is on it

- An Arduino Mega 2560 below, five carriers with an A4988 above: modules of the library.
- All three jumpers under the drivers of X, Y, Z and the extruder: 1/16 step.
- The program: Marlin 2.1.2.5 (GPL v3) with the configuration that it comes with, which is for this board, built by `tools/build-ramps.sh`.
- 40 mm for each turn of X and Y, 8 mm for Z: `DEFAULT_AXIS_STEPS_PER_UNIT { 80, 80, 400, 500 }` in that configuration, with 3200 microsteps for a turn.
  200 mm long, switches at the start that open when they are pressed: `X_BED_SIZE`, `X_MIN_ENDSTOP_HIT_STATE HIGH`.
- Hot end at D10, fan at D9, bed at D8, thermistors at T0 and T1: `pins_RAMPS.h`. Its thermistors are of type 1 there, "100kΩ EPCOS", like those of our
  library.
- Estimates: what the axes weigh, where they stand at first, the heat of hot end and bed.
