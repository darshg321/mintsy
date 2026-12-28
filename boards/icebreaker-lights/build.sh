#!/bin/sh
# Makes boards/icebreaker-lights/build/lights.bin. Needs yosys, nextpnr-ice40 and icepack.
cd "$(dirname "$0")" && mkdir -p build && work=$(mktemp -d) || exit 1
yosys -q -p "synth_ice40 -top lights -json $work/lights.json" lights.v &&
  nextpnr-ice40 -q --up5k --package sg48 --freq 12 --json "$work/lights.json" --pcf lights.pcf --asc "$work/lights.asc" &&
  icepack "$work/lights.asc" build/lights.bin
result=$?
rm -r "$work"
exit $result
