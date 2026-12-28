#!/bin/bash
# Builds the maker's example designs for the Icepi Zero into .ref/firmware/icepi-zero. Needs yosys, nextpnr-ecp5 and ecppack, for example those
# of the oss-cad-suite (https://github.com/YosysHQ/oss-cad-suite-build) in PATH or in .tools/oss-cad. Only their Verilog and pin file are read;
# none of their scripts is run. `tools/fetch-board.sh icepi-zero` has to come first.
#
#     tools/build-icepi-zero.sh [NAME...]
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source="$root/.ref/boards/icepi-zero/gateware" target="$root/.ref/firmware/icepi-zero"
PATH="$PATH:$root/.tools/oss-cad/oss-cad-suite/bin"
mkdir -p "$target"
cd "$source"
wanted=" $* "
build() {
  local name=$1
  shift
  [ "$wanted" = "  " ] || [[ "$wanted" = *" $name "* ]] || return 0
  yosys -q -p "read_verilog -sv $*; synth_ecp5 -top ${top:-top} -json $target/$name.json" > "$target/$name.log" 2>&1
  nextpnr-ecp5 -q --25k --package CABGA256 --lpf v1.3/icepi-zero-v1_3.lpf --lpf-allow-unconstrained --timing-allow-fail \
    --json "$target/$name.json" --textcfg "$target/$name.config" >> "$target/$name.log" 2>&1
  ecppack --compress --freq 38.8 "$target/$name.config" "$target/$name.bit"
  rm "$target/$name.json" "$target/$name.config"
  echo "$target/$name.bit"
}
build blinky blinky/blinky.sv
build counter counter/counter.sv
build uart uart/uart.sv uart/uart_rx.sv uart/uart_tx.sv
build dvi dvi/dvi_out.sv dvi/top/top.sv dvi/hdl/vga2tmds.sv dvi/hdl/pll.v dvi/hdl/tmds_encoder.sv dvi/hdl/vga.sv
build sdram sdram/memtest/memtest.sv sdram/memtest/ecp5pll.sv sdram/memtest/sdram.v
build sdram_uart sdram/uart_rw/uart.sv sdram/uart_rw/uart_rx.sv sdram/uart_rw/uart_tx.sv
build usbmouse usb/usbmouse/usbmouse.sv usb/usbmouse/vga2tmds.sv usb/usbmouse/pll.v usb/usbmouse/pll1.v usb/usbmouse/tmds_encoder.sv \
  usb/usbmouse/vga.sv usb/external/usb_hid_host.v usb/external/usb_hid_host_rom.v
# our own: asks the card who it is
build card "$root/boards/icepi-zero/designs/card.v"
top=top build memtest third-party/memtest/*.v third-party/memtest/ecp5pll.sv
