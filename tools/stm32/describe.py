#!/usr/bin/env python3
"""Writes the description of an STM32 die for its entry in library/mcu from published tables.

    tools/stm32/describe.py [--into ENTRY/part.toml] SOURCES HEADER PART...

SOURCES is a folder with the chip files of https://github.com/embassy-rs/stm32-data-generated (data/chips/*.json, MIT or
Apache-2.0, made from ST's own files), HEADER the CMSIS header of the die (Apache-2.0), PART the part numbers without package
suffix that share it, the one with the most memory first: "STM32F407VG STM32F405RG". What the tables cannot know (limits, clocks)
stands above the line that this program writes, by hand, with its page in the datasheet.

With --into everything below that line of an entry is written anew; a pinout keeps the page and quote that somebody has given it.
"""
import json
import re
import sys
import tomllib
from collections import OrderedDict
from pathlib import Path

# KiB of address space of units that take more than one block of 1 KiB
LARGE = {"USB_OTG_FS": 256, "USB_OTG_HS": 256, "ETH": 5, "BKPSRAM": 4, "DMA2D": 3, "FMC": 4, "FSMC": 4, "QUADSPI": 5}
# not units of their own: parts of the core, areas that repeat what another entry says
SKIP = re.compile(r"^(NVIC|SCB|STK|SYSTICK|UID|VREFINTCAL|TS_CAL\d|FDCANRAM\d|DBGMCU|SCB_.*|OPAMP\d|COMP\d|ADC\d*_COMMON|AFIO_.*)$")
# start and KiB of the memory with ST's bootloader and the option bytes behind it, from the memory maps of the reference manuals
SYSTEM = {"STM32F1": (0x1FFFF000, 2, 0x1FFFF800), "STM32F0": (0x1FFFC800, 14, 0x1FFFF800), "STM32F4": (0x1FFF0000, 32, 0x1FFFC000),
          "STM32G0": (0x1FFF0000, 30, 0x1FFF7800), "STM32G4": (0x1FFF0000, 30, 0x1FFF7800), "STM32L4": (0x1FFF0000, 30, 0x1FFF7800)}
# where the chip says how much flash it has
SIZE_AT = {"STM32F1": 0x1FFFF7E0, "STM32F0": 0x1FFFF7CC, "STM32F4": 0x1FFF7A22, "STM32G0": 0x1FFF75E0, "STM32G4": 0x1FFF75E0,
           "STM32L4": 0x1FFF75E0}
# signals that neither the simulation nor its messages have a use for
QUIET = re.compile(r"^(I2S|SAI|FMC|FSMC|LTDC|DCMI|ETH|DSI|TSC|LCD|HRTIM|SPDIFRX|QUADSPI|EVENTOUT|SYS)")


def number(value):
    return f"0x{value:08X}"


def gate_bits(header):
    """RCC register and bit of every enable field, from the CMSIS header."""
    bits = {}
    for register, field, bit in re.findall(r"#define\s+RCC_(\w*?ENR\d?)_(\w+?)EN_Pos\s+\((\d+)U\)", header):
        bits[(register, field)] = int(bit)
    # old headers have masks only
    for register, field, mask in re.findall(r"#define\s+RCC_(\w*?ENR\d?)_(\w+?)EN\s+\(?\(?(?:uint32_t\))?(0x[0-9A-Fa-f]+)U?L?\)?", header):
        bits.setdefault((register, field), int(mask, 16).bit_length() - 1)
    return bits


def gate_of(unit, bits):
    enable = (unit.get("rcc") or {}).get("enable")
    if not enable or unit["name"] == "FLASH":  # the flash interface has a clock of its own only while the core sleeps
        return None
    register, field = enable["register"], enable["field"].removesuffix("EN")
    for name in (field, field.replace("USB_", ""), field.replace("USB_OTG_", "OTG"), field.replace("GPIO", "IOP"), field + "MAC", field + "1", field.replace("QUADSPI", "QSPI"), unit["name"]):
        if (register, name) in bits:
            return f"{register}.{bits[register, name]}"
    sys.exit(f"no bit for {register} {field} of {unit['name']}")


def remap_of(afio, header):
    """Register, lowest bit and number of bits of a remap field: "MAPR.8.2"."""
    register, field = afio["register"], afio["field"].replace("CAN1_", "CAN_")
    at = re.search(rf"#define\s+AFIO_{register}_{field}_Pos\s+\((\d+)U\)", header)
    mask = re.search(rf"#define\s+AFIO_{register}_{field}_Msk\s+\((0x[0-9A-Fa-f]+)UL", header)
    if not at or not mask:
        return None  # only another line of the family can move it
    return f"{register}.{at[1]}.{int(mask[1], 16).bit_length()}"


def kind_of(unit):
    registers = unit.get("registers") or {}
    if registers.get("kind") == "timer":
        return registers["block"].lower()
    if not registers:
        return "none"
    return f"{registers['kind']}_{registers['version']}"


def inline(items):
    return "{ " + ", ".join(f"{key} = {value}" for key, value in items) + " }"


LINE = "# --- written by tools/stm32/describe.py ---\n"


def written_into(entry, text):
    """The entry with this description. What people have said about a pinout stays."""
    old = entry.read_text()
    if LINE not in old:
        sys.exit(f"{entry} lacks the line '{LINE.strip()}'")
    for package in tomllib.loads(old).get("package", []):
        said = [f"{key} = {json.dumps(package[key], ensure_ascii=False)}\n" for key in ("page", "source", "quote") if key in package]
        footprint = f"footprint = {json.dumps(package['footprint'])}\n"
        text = text.replace(footprint, footprint + "".join(said))
    return old.partition(LINE)[0] + LINE + "\n" + text + "\n"


def main():
    arguments = sys.argv[1:]
    entry = Path(arguments.pop(1)) if arguments[:1] == ["--into"] else None
    source, header, *parts = arguments if entry is None else arguments[1:]
    header = Path(header).read_text(errors="replace")
    bits = gate_bits(header)
    chips = [json.loads((Path(source) / f"{part}.json").read_text()) for part in parts]
    core = chips[0]["cores"][0]
    remaps = any(unit["name"] == "AFIO" for unit in core["peripherals"])

    units, pins, packages = OrderedDict(), {}, OrderedDict()
    for chip in chips:
        names = {entry["name"]: entry["number"] for entry in chip["cores"][0]["interrupts"]}
        for unit in chip["cores"][0]["peripherals"]:
            name = unit["name"]
            if SKIP.match(name) or "address" not in unit:
                continue
            for pin in unit.get("pins", []):
                signal = f"{name}_{pin['signal']}"
                if QUIET.match(signal) or "I2S" in pin["signal"]:
                    continue
                row = pins.setdefault(pin["pin"], {})
                if remaps and not re.match(r"ADC\d|DAC|SYS", name):
                    # the F1 has no function numbers: these are the values of the remap field that bring the signal here
                    ways = (unit.get("afio") or {}).get("values", [{"value": 0, "pins": [pin["pin"]]}])
                    row[signal] = "/".join(str(way["value"]) for way in ways if pin["pin"] in way["pins"])
                else:
                    row[signal] = pin.get("af", "")
            if name in units:
                continue
            if name == "PWR" and "PVD" in names:
                unit["interrupts"] = [{"signal": "PVD", "interrupt": "PVD"}]
            row = [("kind", f'"{kind_of(unit)}"'), ("at", number(unit["address"]))]
            if name in LARGE:
                row.append(("kib", LARGE[name]))
            gate = gate_of(unit, bits)
            if gate:
                row.append(("gate", f'"{gate}"'))
            remap = remap_of(unit["afio"], header) if unit.get("afio") else None
            if remap:
                row.append(("remap", f'"{remap}"'))
            lines = OrderedDict()
            for line in unit.get("interrupts", []):
                lines[line["signal"]] = names[line["interrupt"]]
            if lines:
                same = len(set(lines.values())) == 1
                row.append(("irq", next(iter(lines.values())) if same else inline(lines.items())))
            requests = OrderedDict()
            for way in unit.get("dma_channels", []):
                if "channel" in way:
                    place = re.fullmatch(r"DMA(\d)_CH(\d+)", way["channel"])
                    text = f"{place[1]}.{place[2]}" + (f".{way['request']}" if "request" in way else "")
                else:
                    text = f"mux.{way['request']}"
                requests.setdefault(way["signal"], []).append(text)
            if requests:
                row.append(("dma", inline((signal, '"' + " ".join(dict.fromkeys(way)) + '"') for signal, way in requests.items())))
            units[name] = (unit["address"], row)
        for package in chip["packages"]:
            packages.setdefault(package["package"], package["pins"])

    if "RCC_AHB1ENR_BKPSRAMEN_Pos" in header:
        at = int(re.search(r"BKPSRAM_BASE\s+\(?(0x[0-9A-F]+)", header)[1], 16)
        gate = f'"AHB1ENR.{bits["AHB1ENR", "BKPSRAM"]}"'
        units["BKPSRAM"] = (at, [("kind", '"sram"'), ("at", number(at)), ("kib", 4), ("gate", gate)])

    out = ["[params.chip]", f'core = "{core["name"]}"', f"interrupts = {max(e['number'] for e in core['interrupts']) + 1}",
           f"priority_bits = {core['nvic_priority_bits']}", f"id = 0x{chips[0]['device_id']:03X}"]
    memory = chips[0]["memory"][0]
    flash = [m for m in memory if m["kind"] == "flash" and m["name"].startswith("BANK")]
    out.append(f"flash = {inline([('at', number(flash[0]['address'])), ('kib', sum(m['size'] for m in flash) // 1024)])}")
    sectors = [f'"{m["size"] // m["settings"]["erase_size"]}x{m["settings"]["erase_size"] // 1024}"' for m in flash]
    out.append(f"sectors = [{', '.join(sectors)}]  # KiB")
    reach = next((u.get("dma_memory_regions", []) for u in core["peripherals"] if u["name"] == "DMA1"), [])
    ram = []
    for region in sorted((m for m in memory if m["kind"] == "ram"), key=lambda m: m["address"]):
        shared = region["name"] in reach if reach else "CCM" not in region["name"]
        if region["name"].startswith("BKP"):
            continue
        if ram and ram[-1][0] + ram[-1][1] == region["address"] and ram[-1][2] == shared:
            ram[-1][1] += region["size"]
        else:
            ram.append([region["address"], region["size"], shared])
    out.append("ram = [" + ", ".join(inline([("at", number(at)), ("kib", size // 1024)] + ([] if shared else [("dma", "false")]))
                                     for at, size, shared in ram) + "]")
    family = chips[0]["family"]
    places = {unit["name"]: number(unit["address"]) for unit in core["peripherals"] if unit["name"] in ("UID", "VREFINTCAL", "TS_CAL1", "TS_CAL2")}
    words = {"UID": "uid", "VREFINTCAL": "vrefint", "TS_CAL1": "cold", "TS_CAL2": "hot"}
    at, kib, option = SYSTEM[family]
    row = [("at", number(at)), ("kib", kib), ("option", number(option)), ("flash_kib", number(SIZE_AT[family]))]
    out.append(f"system = {inline(row + [(words[name], place) for name, place in places.items()])}")
    out += ["", "[params.chip.units]"]
    out += [f"{name} = {inline(row)}" for name, (_, row) in sorted(units.items(), key=lambda item: item[1][0])]
    out += ["", "# signal:function number; ADC channels have none", "[params.chip.pins]"]

    def order(name):
        return name[:2], int(re.sub(r"\D", "", name[2:]) or 0)

    for name in sorted(pins, key=order):
        row = sorted(pins[name].items(), key=lambda item: (str(item[1]).zfill(2), item[0]))
        out.append(f'{name} = "' + " ".join(f"{s}:{f}" if f != "" else s for s, f in row) + '"')
    for package, pads in packages.items():
        letters, digits = re.match(r"([A-Z]+)(\d+)", package).groups()
        out += ["", "[[package]]", f'footprint = ["*{letters}-{digits}*", "*{letters}{digits}*"]', "[package.pads]"]
        for pad in pads:
            role = pad["signals"][0] if pad["signals"] else "NC"
            role = re.sub(r"^VCAP(\d)$", r"VCAP_\1", role.removesuffix("/VREF-"))
            position = pad["position"] if pad["position"].isalnum() else f'"{pad["position"]}"'
            out.append(f'{position} = "{role}"')
    if entry:
        entry.write_text(written_into(entry, "\n".join(out)))
    else:
        print("\n".join(out))


main()
