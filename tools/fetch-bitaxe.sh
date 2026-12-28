#!/bin/bash
# Two releases of ESP-Miner for the Bitaxe Gamma 601, which boards/bitaxe-gamma and its tests run, into .ref/firmware (ignored by git): one made with
# ESP-IDF 5, one with ESP-IDF 6.
set -euo pipefail
target=$(cd "$(dirname "$0")/.." && pwd)/.ref/firmware/bitaxe-gamma
mkdir -p "$target"
while read -r version sum; do
  file=esp-miner-factory-601-$version.bin
  [ -f "$target/$file" ] || curl -fL -o "$target/$file" "https://github.com/bitaxeorg/ESP-Miner/releases/download/$version/$file"
  echo "$sum  $target/$file" | sha256sum --check
done <<END
v2.14.2 45de6f0d5a4a453b28bf103313eaf318d44a0016ae327d77c54e7768560f7773
v2.15.4 d6307ce762d3fad529b705ad9c3b8fae96b66bd35125585b006f132c9de10184
END
