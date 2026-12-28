#!/bin/sh
# Needs arm-none-eabi-gcc, in the PATH or as $CC. Writes demo.elf beside this file, or where the first argument says.
cd "$(dirname "$0")" && ${CC:-arm-none-eabi-gcc} -mcpu=cortex-m4 -mthumb -mfloat-abi=soft -Os -Wall -Wextra -ffreestanding -ffunction-sections -fno-tree-loop-distribute-patterns \
  -nostdlib -Wl,--gc-sections -T demo.ld main.c -lgcc -o "${1:-demo.elf}"
