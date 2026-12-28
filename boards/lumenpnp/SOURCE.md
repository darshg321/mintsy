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
