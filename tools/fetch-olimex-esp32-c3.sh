#!/bin/bash
# The release of MicroPython for the ESP32-C3, which boards/olimex-esp32-c3 runs, into .ref/firmware (ignored by git).
set -euo pipefail
target=$(cd "$(dirname "$0")/.." && pwd)/.ref/firmware/olimex-esp32-c3
file=ESP32_GENERIC_C3-20260824-v1.29.0.bin
mkdir -p "$target"
[ -f "$target/$file" ] || curl -fL -o "$target/$file" "https://micropython.org/resources/firmware/$file"
echo "bf72ed9eb88ad3a8f49d02c3d371f9ea34c90a8a303aeb9e324d8efd4a2a655a  $target/$file" | sha256sum --check
