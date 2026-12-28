# ESP32-C3-DevKit-Lipo

A development board with an ESP32-C3-MINI-1, a USB-C port at the chip's own USB, a charger and a place for a LiPo cell. By Olimex.

- Repository: https://github.com/OLIMEX/ESP32-C3-DevKit-Lipo
- Commit: 5d93e79d46cf3b05782d9fe0f95a8a2e1ca6abbe
- Folder: olimex-c3
- Files: /HARDWARE/ESP32-C3-DevKit-Lipo_Rev_D /LICENSE /README.md
- Licence: CERN-OHL-S-2.0, as README.md says

Its program here is the release of MicroPython for boards with this chip, by the MicroPython project, MIT licence:
https://micropython.org/download/ESP32_GENERIC_C3/

`tools/fetch-board.sh olimex-esp32-c3` fetches the board into `.ref/boards`, `tools/fetch-olimex-esp32-c3.sh` the program into
`.ref/firmware`; nothing of either is kept in this repository.
