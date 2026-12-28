# Corne Cherry V4.1

A keyboard in two halves of 21 keys and two extra ones, each with an RP2040, 23 lit keys and a USB socket, joined by a cable with one
wire for data. By foostan.

- Repository: https://github.com/foostan/crkbd
- Commit: 1747b2623b018a7b5acc6d1f7e316debad96a727
- Folder: crkbd
- Files: /pcbs /README.md /LICENSE
- Licence: MIT (LICENSE_MIT) and CC BY 4.0 (LICENSE_CC); the repository does not say which is for what

`tools/fetch-board.sh corne` fetches it into `.ref/boards`; nothing of it is kept in this repository. The firmware is QMK
(https://github.com/qmk/qmk_firmware, GPL), unchanged; `tools/build-corne.sh` builds it.
