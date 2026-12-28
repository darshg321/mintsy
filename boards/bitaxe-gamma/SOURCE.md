# Bitaxe Gamma 601

An open miner: ESP32-S3-WROOM-1, a BM1370, its buck converter TPS546D24, a power monitor, a fan with its controller EMC2101, a socket for a small OLED display
and a USB-C port at the chip's own USB. By bitaxeorg.

- Repository: https://github.com/bitaxeorg/bitaxeGamma
- Commit: f04c421e28d2c7b5b8db8a6ac4ae3801cae59384
- Folder: bitaxe-gamma
- Files: /*.kicad_sch /*.kicad_pcb /*.kicad_pro /*.kicad_sym /*.kicad_wks /bitaxe.pretty /fp-lib-table /sym-lib-table /LICENSE /readme.md
- Licence: CERN-OHL-S-2.0

Its program here is the maker's release for this board, ESP-Miner, GPL-3.0: https://github.com/bitaxeorg/ESP-Miner/releases

`tools/fetch-board.sh bitaxe-gamma` fetches the board into `.ref/boards`, `tools/fetch-bitaxe.sh` two releases of the program into `.ref/firmware`;
nothing of either is kept in this repository.
