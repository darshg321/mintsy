# PicoROM-28

A plug-in for the socket of a 28-pin ROM: an RP2040 watches the address lines and puts out the data within 100 ns, both cores and two PIO
blocks at work all the time. A computer writes the image and talks to the program in the socket over USB. By Martin Donlon.

- Repository: https://github.com/wickerwaka/PicoROM
- Commit: 198ebe79985c68c40d24d9f95ca7e021de42d85c
- Folder: picorom
- Files: /hardware /LICENSE /README.md
- Licence: MIT, Copyright (c) 2023 Martin Donlon

`tools/fetch-board.sh picorom` fetches it into `.ref/boards`; nothing of it is kept in this repository. `tools/get-picorom.sh` fetches release 2.1.0
of its maker, the firmware and the program `picorom` for the computer, both unchanged, and compares their hashes.
