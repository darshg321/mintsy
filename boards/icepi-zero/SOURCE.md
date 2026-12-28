# Icepi Zero v1.3

A small FPGA board in the shape of a Raspberry Pi Zero: ECP5 LFE5U-25F, 32 MB of SDRAM, 16 MB of flash, mini HDMI, microSD, three USB-C sockets,
an FT231X for JTAG and serial port. By Cheng Yao.

- Repository: https://github.com/cheyao/icepi-zero
- Commit: c40cd7db8f5d5fe89fabb62617a3a542e867a83c
- Folder: icepi-zero
- Files: /hardware/v1.3 /gateware /documentation /firmware /LICENSE /README.md
- Licence: Solderpad Hardware License v2.1

`tools/fetch-board.sh icepi-zero` fetches it into `.ref/boards`; nothing of it is kept in this repository. `tools/build-icepi-zero.sh` builds
the bitstreams of its examples into `.ref/firmware/icepi-zero`; it needs Yosys, nextpnr-ecp5 and ecppack.
