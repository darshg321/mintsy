#!/bin/bash
# Fetches release 2.1.0 of PicoROM from its maker into .ref/firmware/picorom: the firmware for the 28-pin board, and the program for the
# computer that finds the board over USB. See boards/picorom/SOURCE.md.
set -euo pipefail
target=$(cd "$(dirname "$0")/.." && pwd)/.ref/firmware/picorom
mkdir -p "$target" && cd "$target" || exit 1
get() {
  [ -f "$1" ] || curl -sfL -o "$1" "https://github.com/wickerwaka/PicoROM/releases/download/v2.1.0/$1"
  echo "$2  $1" | sha256sum -c --quiet || { rm "$1"; exit 1; }
}
get PicoROM-P28_27C512_100ns-2_1.uf2 f0fc91c9a669b9adc1f5cdd670837ce7b379b3cfba259d1265b6cdd5323327b2
get picorom-x86_64-unknown-linux-musl c9b848135358453f41580ab66039613ad8b2482b70a4a37f616e1b85b37868aa
chmod +x picorom-x86_64-unknown-linux-musl
echo "PicoROM 2.1.0 is in $target"
