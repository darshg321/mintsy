#!/bin/bash
# Builds the firmware of the Bus Pirate 5 REV10 from the sources of its makers into .ref/firmware/buspirate5, without root and without
# anything outside of this folder. It wants cmake, ninja, the GNU compiler for Arm and the Pico SDK 2.1.1 (PICO_SDK_PATH), which are looked
# for in .tools/pico first.
set -euo pipefail
commit=2deb6a4c33b797372f892e9486844082c49746dc
root=$(cd "$(dirname "$0")/.." && pwd)
tools=$root/.tools/pico
export PATH=$tools/venv/bin:$tools/arm-gnu/bin:$PATH PICO_SDK_PATH=${PICO_SDK_PATH:-$tools/pico-sdk}
source=$tools/BusPirate5-firmware build=$tools/bp5 target=$root/.ref/firmware/buspirate5
[ -d "$source/.git" ] || git clone --quiet https://github.com/DangerousPrototypes/BusPirate5-firmware "$source"
[ "$(git -C "$source" rev-parse HEAD)" = "$commit" ] || git -C "$source" checkout --quiet "$commit"
mkdir -p "$build" "$target"
[ -f "$build/build.ninja" ] || cmake -S "$source" -B "$build" -G Ninja > "$build/cmake.log"
nice ninja -C "$build" -j 3 bus_pirate5_rev10
cp "$build/src/bus_pirate5_rev10.uf2" "$target/"
echo "the firmware is $target/bus_pirate5_rev10.uf2"
