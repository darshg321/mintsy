#!/usr/bin/env python3
"""What the site shows of signals and terminals, recorded on simulated boards: `site/tools/record.py PROGRAM [WHAT...]`, the `boardsim` to use, with
its models compiled (`boardsim parts build`).

It writes into data/: signals, what terminals said, all tools as `boardsim mcp` lists them, the help of every command, the guides for new parts. Settings and sessions of the user are not touched.
"""
import atexit
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
ROOT = HERE.parent
PROGRAM = str(Path(sys.argv[1]).resolve())
PLACE = tempfile.TemporaryDirectory(prefix="boardsim-site-")
for name in ("config", "run", "cache", "state"):
    (Path(PLACE.name) / name).mkdir(mode=0o700)
ENVIRONMENT = os.environ | {"XDG_CONFIG_HOME": f"{PLACE.name}/config", "XDG_RUNTIME_DIR": f"{PLACE.name}/run",
                            "XDG_CACHE_HOME": f"{PLACE.name}/cache", "XDG_STATE_HOME": f"{PLACE.name}/state"}
ICE = "boards/icebreaker"
EXAMPLES = ROOT / ".ref/firmware/icebreaker"


def boardsim(*words, full=False):
    # Only recordings know `--full`.
    command = [PROGRAM, *map(str, words), "--json"] + (["--full"] if full else [])
    done = subprocess.run(command, cwd=ROOT, env=ENVIRONMENT, capture_output=True, text=True, timeout=300)
    if done.returncode:
        raise SystemExit(f"{' '.join(command)}\n{done.stderr or done.stdout}")
    return json.loads(done.stdout) if done.stdout.strip() else {}


def plain(*words):
    done = subprocess.run([PROGRAM, *map(str, words)], cwd=ROOT, env=ENVIRONMENT, capture_output=True, text=True, timeout=300)
    return (done.stdout + done.stderr).replace("\r", "\n")


@atexit.register
def leave():
    """No board of ours goes on running, also after a mistake."""
    if sessions := re.findall(r"^\s*(site\S*|icebreaker\S*)\s", plain("sessions"), re.M):
        for name in sessions:
            plain("stop", name)
    PLACE.cleanup()


def load(program=None):
    answer = boardsim("load", ICE, "--name", "site", "--temporary")
    if "have not been compiled" in json.dumps(answer):
        raise SystemExit(f"first: {PROGRAM} parts build")
    if program:
        boardsim("program", "U6", EXAMPLES / program)
    boardsim("pause")


def edges(pin, seconds, before=()):
    for words in before:
        boardsim(*words)
    return boardsim("capture", pin, "--seconds", seconds, full=True)["nets"][0]


def cut(found, start, end):
    """The edges between two times, and the level before the first of them."""
    level = 1 if found["starts"] == "high" else 0
    kept = []
    for time, after in found["edge_list"]:
        if time < start:
            level = after
        elif time <= end:
            kept.append([time, after])
    return {"starts": level, "edges": kept, "from": start, "to": end}


def signals():
    out = {}
    load()
    boardsim("reset")
    boardsim("pause")
    flash = edges("U5.2", 0.03)
    # The first bytes after the 256 of zeros or ones that every design of an iCE40 begins with are the word that wakes it up: 7E AA 99 7E.
    bytes_ = flash["byte_list"]
    wake = next(at for at in range(len(bytes_) - 3) if [bytes_[at + step][2] for step in range(4)] == ["7E", "AA", "99", "7E"])
    out["flash"] = cut(flash, bytes_[wake - 1][0], bytes_[wake + 21][1]) | {
        "says": "U5.2, the flash memory: " + " ".join(byte[2] for byte in bytes_[wake:wake + 8]) + " ...",
        "where": f"iCEBreaker, {bytes_[wake][0] / 1e6:.3f} ms after power-on: the FPGA reads its design", "width": 1440}

    boardsim("run", 1)
    boardsim("pause")
    boardsim("hold", "SW1", "--react", 0)
    both = boardsim("capture", "SW1.1", "D4.C", "--seconds", 0.012, full=True)["nets"]
    pressed = both[0]
    # The same press, followed to the light: the button at its net, and the pin of the LED that the FPGA pulls down.
    out["follow"] = {"to": 2_000_000, "rows": [cut(net, 0, 2_000_000) for net in both]}
    times = [time for time, _ in pressed["edge_list"]]
    out["bounce"] = cut(pressed, 0, 3_000_000) | {
        "says": f"A button of the iCEBreaker goes down and bounces {len(times) // 2} times in {times[-1] / 1e6:.2f} ms",
        "where": "3 ms from edge to edge", "width": 1240}
    boardsim("release", "SW1")

    # The first byte wakes the flash memory, then the FPGA waits, then it reads without a break.
    boardsim("reset")
    boardsim("pause")
    clock = edges("U5.6", 0.005)
    times = [time for time, _ in clock["edge_list"]]
    # before that the line only goes to its level at rest
    first = next(time for time, after in zip(times, times[1:]) if after - time < 1000)
    out["clock"] = cut(clock, first - 700, first + 14_300) | {
        "says": "U5.6, the clock of the flash memory: one byte to wake it, a pause, then the whole design",
        "where": "12 MHz, 15 µs from edge to edge", "width": 1240}
    boardsim("stop")

    # The makers' example that sends back what it hears: a word goes in over USB, and comes out of the FPGA again.
    load("pll_uart_mirror.bin")
    boardsim("run", 0.3)
    boardsim("pause")
    boardsim("serial", "write", "boardsim", "--port", "U4 channel B")
    answer = edges("U6.9", 0.004)
    times = [time for time, _ in answer["edge_list"]]
    out["serial"] = cut(answer, times[0] - 40_000, times[-1] + 40_000) | {
        "says": 'U6.9, the serial port of the FPGA: it answers "boardsim"', "where": "115200 baud, 8 bits, no parity", "width": 1240}
    boardsim("stop")
    return out


def said():
    # Lines that are only progress are left out, everything else stays as it was printed.
    keep = lambda text: [line for line in text.split("\n") if line.strip() and "addr 0x" not in line and "exec" not in line]
    boardsim("load", ICE, "--name", "site", "--temporary")
    found = keep(plain("exec", "--", "lsusb"))
    wrote = keep(plain("exec", "--", "iceprog", EXAMPLES / "blink_count_shift.bin"))
    # iceprog repeats the three bytes of the number for as long as it reads.
    wrote = [re.sub(r"^(flash ID:(?: 0x\w\w){3}).*", r"\1", line).strip() for line in wrote]
    if "VERIFY OK" not in wrote:
        raise SystemExit("\n".join(wrote))
    boardsim("stop")
    # Two lines of the flash memory crossed, as somebody might have drawn them.
    boardsim("load", ICE, "--name", "site", "--temporary", "--faults", "swap U5.2 U5.5")
    boardsim("run", 1)
    swapped = [line for line in plain("findings").split("\n") if line.strip()]
    first = next(at for at, line in enumerate(swapped) if line.strip().startswith("error"))
    ends = [at for at, line in enumerate(swapped) if re.match(r"\s+(error|warning|note) ", line)][2:3] or [len(swapped)]
    boardsim("stop")
    # What an agent gets as the first answer about a bare project, without anything that describes how the board is used.
    loaded = [re.sub(r"/\S*/", "", line.rstrip()) for line in plain("load", ICE, "--name", "icebreaker", "--temporary").split("\n") if line.strip() and not line.startswith("page")]
    plain("stop", "icebreaker")
    return {"swapped": [{"typed": 'boardsim load icebreaker --faults "swap U5.2 U5.5"', "answer": []}, {"typed": "boardsim findings", "answer": swapped[first:ends[0]]}],
            "loaded": [{"typed": "boardsim load icebreaker", "answer": loaded}],
            "iceprog": [{"typed": "lsusb", "answer": found}, {"typed": "iceprog blink_count_shift.bin", "answer": wrote}]}


def physics():
    """A flash memory at the end of a long clock line, three times: with ideal wires, with the copper as it is drawn, and with a resistor in the line."""
    long, runs, edge = "boards/long-clock", [], None
    for title, words in (("With ideal wires", ["physics", "ideal"]), ("With the copper as it is drawn", []), ("With 100 ohms in the line", ["fault", "value R1 100"])):
        boardsim("load", long, "--name", "site", "--temporary")
        if words:
            boardsim(*words)
        boardsim("run", 2)
        line = [line.strip() for line in plain("serial", "read").split("\n") if "flash:" in line][-1]
        found = re.findall(r"^\s+(?:error|warning)\s+(.*?)(?: \(since .*)?$", plain("findings"), re.M)
        runs.append({"title": title, "said": line, "finding": next(iter(found), None)})
        if not words:
            arrived = json.loads(plain("edge", "CLK", "--volts", "--json"))
            at = max(arrived["arrives"], key=lambda at: len(at["sees"]))
            end = round(60 / at["step_ns"])
            edge = {"high": arrived["volts"], "step_ns": at["step_ns"], "volts": [round(volts, 3) for volts in at["volts"][:end]], "pin": at["pin"], "from": arrived["from"],
                    "net": at["net"], "sees": at["sees"], "lowest": at["lowest"], "highest": at["highest"],
                    "says": f"One edge of the clock as it arrives at {at['pin']}: it swings between {at['lowest']} and {at['highest']} volts and is seen as {len(at['sees'])} changes."}
        boardsim("stop")

    # What our demo board radiates while its program runs.
    boardsim("load", "boards/demo", "--name", "site", "--temporary")
    boardsim("run", 1)
    spectrum = boardsim("spectrum", "--all")
    boardsim("stop")
    return {"runs": runs, "edge": edge,
            "spectrum": {"rows": spectrum["spectrum"], "worst": {key: spectrum[key] for key in ("mhz", "dbuv_per_m", "between", "limit", "verdict")}, "wire": spectrum["wires"][0]}}


# What the front page shows of the review of our own demo board: of each kind the first three of these rules that it has something to say about.
RULES = {
    "matters": ("via-in-pad", "return-gap", "crosstalk", "kicad-rules", "fiducials", "pad-ring"),
    "fine": ("supply-dip", "static-discharge", "pair-length", "drill", "track-width"),
    "not here": ("spare-capacitors", "crosstalk", "right-angles", "crystal-way", "20h", "teardrops"),
}


def verdicts():
    remarks = boardsim("review", "boards/demo", full=True)["remarks"]
    kinds = {"worth": "matters", "must": "matters", "minor": "matters", "fine": "fine", "not_here": "not here"}
    out = {}
    for kind, rules in RULES.items():
        have = {one["rule"]: one for one in remarks if kinds.get(one["verdict"], "matters") == kind}
        found = [have[rule] for rule in rules if rule in have][:3]
        # The first sentences of the program, whole, until there is enough to read.
        out[kind] = []
        for one in found:
            sentences = re.split(r"(?<=[a-z\d)]\.) (?=[A-Z])", one["reason"])
            why = sentences.pop(0)
            while sentences and len(why) + len(sentences[0]) < 190:
                why += " " + sentences.pop(0)
            out[kind].append({"what": one["title"], "why": why})
    return out


# Designs of other people, each in its newest version: what tools/fetch-board.sh and the tests of the reader of KiCad files have brought into .ref/boards.
OTHERS = (
    "bitaxe-gamma/bitaxeGamma.kicad_pro", "buddy-mini/rev.1.0.0/BUDDY_v1.0.0.kicad_pcb", "buspirate5/bus_pirate_pcb/5-REV10A/REV10a.kicad_pro", "cheetah/PCB/board.kicad_pro",
    "crkbd/pcbs/corne-cherry/hotswap/corne-cherry.kicad_pro", "cynthion/cynthion.kicad_pro", "glasgow/hardware/boards/glasgow/revD1/glasgow.kicad_pro",
    "icebreaker/hardware/v1.0e/icebreaker.kicad_pro", "icebreaker/hardware/bitsy-v1.1c/icebreaker-bitsy.kicad_pro", "icepi-zero/hardware/v1.4/icepi-zero.kicad_pro",
    "lumen-feeder/src/PCB/feeder-mobo-ott/feeder-mobo-ott.kicad_pro", "lumenpnp/src/PCB/mobo/mobo.kicad_pro", "mch2022/mch2022.kicad_pro", "nano/NanoV3.3.kicad_pro",
    "olimex-c3/HARDWARE/ESP32-C3-DevKit-Lipo_Rev_D/ESP32-C3-DevKit-Lipo_Rev_D.kicad_pro", "olimex-s3/HARDWARE/ESP32-S3-DevKit-LiPo_Rev_B/ESP32-S3-DevKit-LiPo_Rev_B.kicad_pro",
    "orangecrab/hardware/orangecrab_r0.2.1/OrangeCrab.kicad_pcb", "pico-ice/Board/Rev3/pico-ice.kicad_pro", "picorom/hardware/PicoROM-28/PicoROM-28.kicad_pro",
    "picorom/hardware/PicoROM-32/PicoROM-32.kicad_pro", "ramps/RAMPS_1-41.kicad_pcb", "sprig/hardware/mainboard_PCB/kicad/sprig_console.kicad_pro",
    "stormduino/stormduino Rev2.kicad_pcb", "tildagon/tildagon-base/tildagon-base.kicad_pro", "ulx3s/ulx3s.kicad_pcb", "upduino/Board/v3.01/UPduino_v3.01.kicad_pro",
)


def others():
    """Which of them come out without an error, as they are drawn and without a program."""
    found = {}
    for file in OTHERS:
        done = subprocess.run([PROGRAM, "check", str(ROOT / ".ref/boards" / file), "--json"], cwd=ROOT, env=ENVIRONMENT, capture_output=True, text=True, timeout=300)
        found[file] = json.loads(done.stdout)["good"]
    return found


def words():
    """The help of every command, taken apart: what it is, how it is written, its arguments."""
    names = re.findall(r"^  (\w+(?: \w+)?)  +\S", plain("help").split("Commands\n", 1)[1], re.M)
    out = []
    for name in names:
        text = plain("help", *name.split()).split("\n\n")
        given = re.findall(r"^  (\w+)  +(.*)$", "\n".join(text[2:]), re.M)
        out.append({"name": name, "about": text[0].strip(), "usage": " ".join(text[1].split()), "arguments": given})
    return out


def guide():
    return {about: re.sub(r"^guide\n", "", plain("parts", "guide", about)) for about in ("entry", "model", "test")}


def table():
    lines = [{"jsonrpc": "2.0", "id": 1, "method": "initialize",
              "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "site", "version": "1"}}},
             {"jsonrpc": "2.0", "id": 2, "method": "tools/list"}]
    done = subprocess.run([PROGRAM, "mcp"], input="".join(json.dumps(line) + "\n" for line in lines), env=ENVIRONMENT, capture_output=True, text=True, timeout=30)
    return json.loads(done.stdout.strip().split("\n")[-1])["result"]["tools"]


if __name__ == "__main__":
    # What runs here is nobody else's business: no board of it is plugged into this computer.
    if "simulation.usb" in plain("config"):
        plain("config", "simulation.usb", "false")
    wanted = sys.argv[2:] or ["signals", "said", "table", "words", "guide", "verdicts", "physics", "others"]
    for name in wanted:
        found = {"signals": signals, "said": said, "table": table, "words": words, "guide": guide, "verdicts": verdicts, "physics": physics, "others": others}[name]()
        (HERE / f"data/{name}.json").write_text(json.dumps(found, indent=1) + "\n")
        print(name, len(found), flush=True)
