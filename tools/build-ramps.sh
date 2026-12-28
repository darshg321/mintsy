#!/bin/bash
# Builds Marlin as its makers publish it, with the configuration that it comes with (RAMPS 1.4 on an Arduino Mega 2560, five A4988, thermistors
# of type 1), into .ref/firmware/ramps, without root and without anything outside of this folder. It wants arduino-cli with Arduino's AVR
# core 1.8.8, which is looked for in .tools/arduino first.
set -euo pipefail
version=2.1.2.5
root=$(cd "$(dirname "$0")/.." && pwd)
tools=$root/.tools/arduino source=$root/.tools/marlin-$version target=$root/.ref/firmware/ramps
if [ -d "$tools" ]; then
  export ARDUINO_DIRECTORIES_DATA=$tools/data ARDUINO_DIRECTORIES_USER=$tools/user ARDUINO_DIRECTORIES_DOWNLOADS=$tools/dl PATH=$tools:$PATH
fi
[ -d "$source/.git" ] || git clone --quiet --depth 1 --branch "$version" https://github.com/MarlinFirmware/Marlin "$source"
mkdir -p "$target"
nice arduino-cli compile --fqbn arduino:avr:mega --output-dir "$source/out" "$source/Marlin"
cp "$source/out/Marlin.ino.hex" "$target/marlin-$version.hex"
echo "the firmware is $target/marlin-$version.hex"
