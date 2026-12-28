#!/bin/bash
# Builds two of the makers' example designs for the iCEBreaker into .ref/firmware/icebreaker. Needs yosys, nextpnr-ice40 and icepack.
# Only their Verilog and pin file are read; none of their scripts is run.
#
#     tools/build-icebreaker.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source="$root/.ref/boards/icebreaker-examples" target="$root/.ref/firmware/icebreaker"
commit=8d0892bf62dd5d8ae59c48c882d9ebebd1cab9c2 # the last one on GitHub before the project moved to Codeberg
export GIT_TERMINAL_PROMPT=0
mkdir -p "$target" "$(dirname "$source")"
[ -d "$source/.git" ] ||
  git clone --quiet --filter=blob:none --no-checkout https://github.com/icebreaker-fpga/icebreaker-verilog-examples "$source"
git -C "$source" sparse-checkout set --no-cone /icebreaker/icebreaker.pcf '/icebreaker/blink_count_shift/*' '/icebreaker/pll_uart/*'
git -C "$source" -c core.hooksPath=/dev/null checkout --quiet --force "$commit"
build() {
  local name=$1
  shift
  yosys -q -p "read_verilog $*; synth_ice40 -top top -json $target/$name.json"
  nextpnr-ice40 -q --up5k --package sg48 --json "$target/$name.json" --pcf icebreaker.pcf --asc "$target/$name.asc"
  icepack "$target/$name.asc" "$target/$name.bin"
  rm "$target/$name.json" "$target/$name.asc"
  echo "$target/$name.bin"
}
cd "$source/icebreaker"
build blink_count_shift blink_count_shift/blink_count_shift.v
build pll_uart_mirror pll_uart/pll_uart_mirror.v pll_uart/uart_baud_tick_gen.v pll_uart/uart_rx.v pll_uart/uart_tx.v
