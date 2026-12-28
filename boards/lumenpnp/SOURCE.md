# Opulo LumenPnP motherboard

The controller of an open pick-and-place machine, which runs the 3D printer firmware Marlin: STM32F407, six TMC2226 stepper drivers,
24 V supply, RS-485 for the feeders. By Opulo.

- Repository: https://github.com/opulo-inc/lumenpnp
- Commit: 64cf68d5b7980f095ef11913065e7f45a1e3e447
- Folder: lumenpnp
- Files: /src/PCB/mobo/* /LICENSE /README.md
- Licence: CERN-OHL-W v2 for the hardware, as LICENSE in the repository says

`tools/fetch-board.sh lumenpnp` fetches it into `.ref/boards`; nothing of it is kept in this repository. The firmware goes to
`.ref/firmware/lumenpnp/`; it is Marlin, GPL v3, as the makers built it:
`v4-lumenpnp-firmware-00.bin` of the release v4.1.0.

https://github.com/opulo-inc/lumenpnp/releases/download/v4.1.0/v4-lumenpnp-firmware-00.bin,
SHA-256 9413435912d5adb37c7f6086d1d48afadfb8ad9587c89ea8ae33fd3ea53d1e99

The Opulo logo is not free, and "Opulo" and "LumenPnP" are trademarks: LICENSE, points 4 and 5. Mind that before showing this board in public.

## What moves on it

`board.toml` hangs the motors of the machine on the board. Where their figures come from:

- Motors of X, Y and Z: LDO-42STH40-1704AC, 1.8 degrees, 1.7 A, 4.2 kg cm (0.41 N m), https://www.opulo.io/products/nema-17-stepper-motor-4-pack,
  which `bom.json` of the repository names as the source of the part `NEMA17-stepper`. Its resistance and inductance are not given there; they are those
  of the usual motor in our library.
- 40 mm for each turn: the firmware reports 320 steps per mm for X and Y (M92) with 64 microsteps (M122), and 40 for Z with 8. With 200 steps for a turn that is
  40 mm on all three, which is a GT2 pulley of 20 teeth, as in the kit that `bom.json` names.
- Lengths 433, 487 and 63 mm, homing towards the start: `X_BED_SIZE`, `Y_BED_SIZE`, `Z_MAX_POS`, `HOME_DIR` in
  https://github.com/MarlinFirmware/Configurations, `config/examples/Opulo/Lumen_REV4/Configuration.h` (branch bugfix-2.1.x).
- Which level of a switch means that it is pressed: what the firmware itself says to M119, "open" for X and Y and "TRIGGERED" for Z, while all three inputs are high.
- Which way round each motor is mounted: homing has to reach the switch, and the two motors of Y face each other.
- Estimates: what the axes weigh, where they stand at first, and all figures of the two small motors of the nozzles (`NEMA11-hollow-shaft-stepper`).
