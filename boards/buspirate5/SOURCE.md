# Bus Pirate 5 REV10A

An interface between a computer and chips: RP2040, 16 MB of flash, 128 MB of NAND flash as a disk, a display, 18 LEDs, eight buffered
pins with voltages and pull-ups, a supply that can be set. By Ian Lesnet, Where Labs LLC (Dangerous Prototypes).

- Repository: https://github.com/DangerousPrototypes/BusPirate5-hardware
- Commit: acb9cd667ce608e7eb560a663938787343b424c4
- Folder: buspirate5
- Files: /bus_pirate_pcb/5-REV10A /LICENSE.TXT
- Licence: MIT, Copyright (c) 2023 Ian Lesnet, Where Labs LLC

`tools/fetch-board.sh buspirate5` fetches it into `.ref/boards`; nothing of it is kept in this repository. The firmware is
https://github.com/DangerousPrototypes/BusPirate5-firmware (MIT), unchanged; `tools/build-buspirate.sh` builds it.
