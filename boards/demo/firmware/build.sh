#!/bin/sh
# Makes boards/demo/build/demo.elf. Needs arm-none-eabi-gcc: $CC, the one in .tools, or the one in the PATH.
cd "$(dirname "$0")" && mkdir -p ../build || exit 1
own=../../../.tools/pico/arm-gnu/bin/arm-none-eabi-gcc
[ -n "$CC" ] || { [ -x $own ] && CC=$own || CC=arm-none-eabi-gcc; }
"$CC" -mcpu=cortex-m4 -mthumb -mfloat-abi=soft -Os -Wall -Wextra -ffreestanding -ffunction-sections -fno-tree-loop-distribute-patterns \
  -nostdlib -Wl,--gc-sections -T demo.ld main.c -lgcc -o ../build/demo.elf
