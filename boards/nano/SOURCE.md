# Arduino Nano V3.3

The Nano with an ATmega328P and an FT232RL, redrawn in KiCad from the original by botbotty.

- Repository: https://github.com/botbotty/Nano_KiCAD
- Commit: 8c71b07b0fde1aa5bcd5b8d47316694553819bca
- Folder: nano
- Files: /*.kicad_sch /*.kicad_pcb /*.kicad_pro /LICENSE.md /README.md
- Licence: CC BY-SA 4.0, as LICENSE.md in the repository says

`tools/fetch-board.sh nano` fetches it into `.ref/boards`; nothing of it is kept in this repository.

In its flash is Optiboot, the boot loader of the Arduino Uno and of newer Nanos: `optiboot_atmega328.hex` of the Arduino AVR core 1.8.8.
