#!/bin/bash
# Builds QMK for the Corne V4.1 into .ref/firmware/corne, without root and without anything outside of this folder. It wants make and git,
# the GNU compiler for Arm and python with venv, which are looked for in .tools/pico first.
set -euo pipefail
commit=6edd6171afbf32db7149817868f47aadf6259ebe
root=$(cd "$(dirname "$0")/.." && pwd)
tools=$root/.tools/qmk
export PATH=$tools/venv/bin:$root/.tools/pico/arm-gnu/bin:$PATH SKIP_GIT=yes
source=$tools/qmk_firmware target=$root/.ref/firmware/corne
mkdir -p "$tools" "$target"
if [ ! -d "$source/.git" ]; then
  git init --quiet "$source"
  git -C "$source" remote add origin https://github.com/qmk/qmk_firmware
fi
if [ "$(git -C "$source" rev-parse HEAD 2>/dev/null)" != "$commit" ]; then
  git -C "$source" fetch --quiet --depth 1 origin "$commit"
  git -C "$source" checkout --quiet "$commit"
fi
git -C "$source" submodule --quiet update --init --depth 1 lib/chibios lib/chibios-contrib lib/pico-sdk lib/printf lib/lufa
if [ ! -x "$tools/venv/bin/qmk" ]; then
  python3 -m venv "$tools/venv"
  "$tools/venv/bin/pip" --quiet install qmk -r "$source/requirements.txt"
fi
nice make -C "$source" -j3 crkbd/rev4_1/standard:default COLOR=false
cp "$source/crkbd_rev4_1_standard_default.uf2" "$target/"
echo "the firmware is $target/crkbd_rev4_1_standard_default.uf2"
