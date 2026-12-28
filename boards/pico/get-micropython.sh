#!/bin/sh
# Fetches MicroPython for the Raspberry Pi Pico from its makers into boards/pico/build. See SOURCE.md.
cd "$(dirname "$0")" && mkdir -p build || exit 1
name=RPI_PICO-20251209-v1.27.0.uf2
sum=7942ec963839ecd827887393020e73e6355647a79bc8737bbed7a1ed77145ce9
[ -f build/micropython.uf2 ] || curl -sfL -o build/micropython.uf2 "https://micropython.org/resources/firmware/$name" || exit 1
echo "$sum  build/micropython.uf2" | sha256sum -c --quiet || { rm build/micropython.uf2; exit 1; }
