#!/usr/bin/env python3
"""Makes the description of a chip for this model from Microchip's own: from_atdf.py ATmega328P.atdf > atmega328p.json

The .atdf files are in the device packs on packs.download.microchip.com (Microchip.ATmega_DFP, ATtiny_DFP), Apache License 2.0.
Every register has its address, the mask of its bits that exist, and the masks of its fields; every pin the signals that can be on it.
"""
import json
import re
import sys
import xml.etree.ElementTree as ET

number = lambda text: int(text, 0)

# What the files have wrong or leave out, from the datasheets.
# Pins: DS40002061 figure 1-1 (PC6 is RESET); DS40002211 section 13.3.8 (PH7 is T4, the file says PBH7); Atmel-2586 section 10.2.1; doc7799
# figure 1-1.
# Brown-out: volts by the value of BODLEVEL, typical. DS40002061 table 29-12, DS40002211 table 31-6, Atmel-7766 table 8-1, Atmel-2586
# table 21-7, doc7799 table 26-4, DS40002070 section 28.5.
U2 = {
    "PC0": ["CPU.XTAL2"],
    "PC1": ["CPU.RESET"],
    "PD7": ["TC0.T", "EXINT.INT7", "USART1.CTS", "AC.AIN6", "BOOT_LOAD.HWB"],
}
CORRECTIONS = {
    **{name: {"bod": {6: 1.8, 5: 2.7, 4: 4.3}, "pins": {"PC6": ["EXINT.PCINT14", "CPU.RESET"]}} for name in ("ATmega168P", "ATmega328", "ATmega328P")},
    "ATmega1284P": {"bod": {6: 1.8, 5: 2.7, 4: 4.3}, "pins": {"PC6": ["EXINT.PCINT22", "TC2.TOSC1"], "PC7": ["EXINT.PCINT23", "TC2.TOSC2"]}},
    "ATmega2560": {"bod": {6: 1.8, 5: 2.7, 4: 4.3}, "pins": {"PH7": ["TC4.T"]}, "drop": ["PBH7"]},
    "ATmega32U4": {"bod": {6: 2.0, 5: 2.2, 4: 2.4, 3: 2.6, 2: 3.4, 1: 3.5, 0: 4.3}},
    "ATmega16U2": {"bod": {6: 2.7, 4: 3.0, 3: 3.5, 1: 4.0, 0: 4.3}, "pins": U2},
    "ATmega32U2": {"bod": {6: 2.7, 4: 3.0, 3: 3.5, 1: 4.0, 0: 4.3}, "pins": U2},
    "ATtiny85": {
        "bod": {6: 1.8, 5: 2.7, 4: 4.3},
        "pins": {
            "PB0": ["AC.AIN0", "ADC.AREF", "USI.SDA", "USI.DI", "EXINT.PCINT0", "TC0.OCA", "TC1._OCA"],
            "PB1": ["AC.AIN1", "USI.DO", "EXINT.PCINT1", "TC0.OCB", "TC1.OCA"],
            "PB2": ["ADC.ADC1", "USI.SCL", "USI.USCK", "EXINT.PCINT2", "EXINT.INT0", "TC0.T"],
            "PB3": ["ADC.ADC3", "EXINT.PCINT3", "TC1._OCB", "CPU.XTAL1"],
            "PB4": ["ADC.ADC2", "EXINT.PCINT4", "TC1.OCB", "CPU.XTAL2", "CPU.CLK0"],
            "PB5": ["ADC.ADC0", "EXINT.PCINT5", "CPU.RESET"],
        },
    },
}


def main(path):
    root = ET.parse(path).getroot()
    device = root.find("devices/device")
    segments = {s.get("name"): s for s in device.iter("memory-segment")}
    prog = device.find("address-spaces/address-space[@name='prog']")
    eeprom = device.find("address-spaces/address-space[@name='eeprom']/memory-segment")
    ram = next(s for s in device.iter("memory-segment") if s.get("type") == "ram" and s.get("external") != "true")
    chip = {
        "name": device.get("name"),
        "flash": number(prog.get("size")),
        "page": number(prog.find("memory-segment").get("pagesize")),
        "boot": sorted(number(s.get("size")) for name, s in segments.items() if name.startswith("BOOT_SECTION")),
        "ram": [number(ram.get("start")), number(ram.get("size"))],
        "eeprom": [number(eeprom.get("size")), number(eeprom.get("pagesize", "1"))],
        "signature": [number(p.get("value")) for p in sorted(device.findall(".//property-group[@name='SIGNATURES']/property"), key=lambda p: p.get("name")) if p.get("name").startswith("SIGNATURE")],
        "interrupts": {},
        "pins": {},
        "registers": {},
        "fuses": {},
    }
    for interrupt in device.iter("interrupt"):
        name = re.sub(r"[ ,].*", "", interrupt.get("name")).upper()
        if name != "RESET":
            chip["interrupts"][name] = number(interrupt.get("index"))
    for instance in device.iter("instance"):
        for signal in instance.iter("signal"):
            group, pad = signal.get("group"), signal.get("pad")
            if group == "P":
                chip["pins"].setdefault(pad, [])
                continue
            owner = instance.get("name")
            name = f"{owner}.{group}{signal.get('index') or ''}"
            pins = chip["pins"].setdefault(pad, [])
            if name not in pins:
                pins.append(name)
    chip["pins"] = dict(sorted(chip["pins"].items()))
    for group in root.findall("modules/module/register-group"):
        module = group.get("name")
        for register in group.findall("register"):
            name, size = register.get("name"), number(register.get("size", "1"))
            address, mask = number(register.get("offset")), number(register.get("mask", "0xFF"))
            fields = {}
            for field in register.findall("bitfield"):
                if field.get("name").startswith("Res"):
                    continue
                fields[field.get("name")] = number(field.get("mask"))
            if module == "FUSE":
                chip["fuses"][name] = {"at": address, "init": number(register.get("initval", "0xFF")), "bits": fields}
            elif module == "LOCKBIT":
                continue
            elif size == 2:
                chip["registers"].setdefault(name + "L", [address, mask & 0xFF, {}])
                chip["registers"].setdefault(name + "H", [address + 1, mask >> 8, {}])
            else:
                known = chip["registers"].setdefault(name, [address, mask, {}])
                known[1] |= mask
                known[2].update(fields)
    corrections = CORRECTIONS.get(chip["name"], {})
    for pad in corrections.get("drop", []):
        del chip["pins"][pad]
    chip["pins"].update(corrections.get("pins", {}))
    chip["bod"] = {str(level): volts for level, volts in corrections.get("bod", {}).items()}
    write(chip)


def write(chip):
    """One line per entry, so that differences can be read."""
    lines = []
    for key, value in chip.items():
        if isinstance(value, dict):
            inner = ",\n".join(f"  {json.dumps(k)}: {json.dumps(v)}" for k, v in value.items())
            lines.append(f"{json.dumps(key)}: {{\n{inner}\n}}")
        else:
            lines.append(f"{json.dumps(key)}: {json.dumps(value)}")
    print("{\n" + ",\n".join(lines) + "\n}")


main(sys.argv[1])
