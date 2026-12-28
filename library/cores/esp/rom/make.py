#!/usr/bin/env python3
"""Turns the boot ROM of an ESP32-S3 or ESP32-C3, as published by Espressif as an ELF file, into the 384 KB the chip shows at
0x40000000.

    python3 make.py esp32s3_rev0_rom.elf esp32s3_rev0.bin

The ELF comes from https://github.com/espressif/esp-rom-elfs. It holds initialised data at the RAM addresses the ROM copies
it to; where the originals lie in the ROM is written in the table that the start-up code of the ROM works through.
"""
import struct
import sys

BASE, SIZE = 0x40000000, 0x60000
DATA_BUS = 0x3FF00000  # the last 128 KB once more
RAM = range(0x3FC80000, 0x3FD00000)


def sections(elf):
    table, = struct.unpack_from("<I", elf, 32)
    count, = struct.unpack_from("<H", elf, 48)
    for n in range(count):
        _, kind, _, address, offset, size = struct.unpack_from("<6I", elf, table + 40 * n)
        if kind == 1 and size and address:  # PROGBITS
            yield address, elf[offset:offset + size]


def main(source, target):
    elf = open(source, "rb").read()
    rom, ram = bytearray(SIZE), {}
    for address, data in sections(elf):
        if BASE <= address < BASE + SIZE:
            rom[address - BASE:address - BASE + len(data)] = data
        elif DATA_BUS <= address < DATA_BUS + 0x20000:
            at = address - DATA_BUS + SIZE - 0x20000
            rom[at:at + len(data)] = data
        elif address in RAM:
            ram[address] = data
    # entries of the table: first address, end, original in ROM, 0
    copies = {}
    for at in range(0, SIZE - 16, 4):
        first, end, origin, zero = struct.unpack_from("<4I", rom, at)
        if first in ram and end == first + len(ram[first]) and BASE <= origin < BASE + SIZE and zero == 0:
            copies[first] = origin
    # The Bluetooth library copies its own data, which the table leaves out: it lies in the gap between the others.
    for first in [a for a, data in ram.items() if a not in copies and any(data)]:
        used = sorted((origin, origin + len(ram[a])) for a, origin in copies.items())
        gaps = [low for (_, low), (high, _) in zip(used, used[1:]) if high - low == len(ram[first])]
        if len(gaps) != 1:
            sys.exit(f"no place in the ROM found for the data at {first:#x}")
        copies[first] = gaps[0]
    for first, origin in copies.items():
        rom[origin - BASE:origin - BASE + len(ram[first])] = ram[first]
    open(target, "wb").write(rom)


main(*sys.argv[1:])
