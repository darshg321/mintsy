#!/usr/bin/env python3
"""How fast boards run on this computer: `site/tools/pace.py PROGRAM [NAME ...]`, into data/pace.json, simulated seconds for each real one.

Each board runs alone, with its copper, as fast as it can, three times, and the one in the middle counts. The computer should have nothing else to do. Boards of others have to be there
(tools/fetch-board.sh), with their programs. Settings and sessions of the user are not touched, and no board is plugged into this computer.
"""
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
ROOT = HERE.parent
PROGRAM = str(Path(sys.argv[1]).resolve())
# How long one run lasts on the board, and what is done before it. "picorom-read" in the file is not from here: it is what the test
# `it_answers_a_running_bus_in_time` of the PicoROM prints, 1.6 ms of the board and what they took.
CASES = {
    "nano": ("nano", 5, []),
    "icebreaker": ("icebreaker", 3, []),
    "icebreaker-lights": ("icebreaker-lights", 0.2, [("run", 1)]),
    "olimex-esp32-c3": ("olimex-esp32-c3", 5, []),
    "bitaxe-gamma": ("bitaxe-gamma", 5, [("run", 3)]),
    "ramps": ("ramps", 5, []),
    "corne": ("corne", 1, [("run", 2)]),
    "buspirate5": ("buspirate5", 1, [("run", 2)]),
    "picorom": ("picorom", 0.2, []),
    "lumenpnp": ("lumenpnp", 2, [("run", 2)]),
    # homed, and then to and fro over 300 mm with 150 mm/s
    "lumenpnp-moving": ("lumenpnp", 1, [("run", 3), ("serial", "write", "G28"), ("serial", "read", "--until", "Count", "--seconds", 30),
                                        *(("serial", "write", f"G1 X{place} Y{place} F9000") for place in (300, 20, 300, 20)), ("run", 0.3)]),
    "icey": ("icey", 0.5, []),
    "icepi-zero": ("icepi-zero", 0.1, [("run", 0.2)]),
}


def main():
    file = HERE / "data/pace.json"
    paces = json.loads(file.read_text()) if file.exists() else {}
    with tempfile.TemporaryDirectory(prefix="boardsim-pace-") as place:
        for name in ("config", "run", "cache", "state"):
            (Path(place) / name).mkdir(mode=0o700)
        environment = os.environ | {"XDG_CONFIG_HOME": f"{place}/config", "XDG_RUNTIME_DIR": f"{place}/run",
                                    "XDG_CACHE_HOME": f"{place}/cache", "XDG_STATE_HOME": f"{place}/state"}

        def boardsim(*words):
            done = subprocess.run([PROGRAM, *map(str, words)], cwd=ROOT, env=environment, capture_output=True, text=True, timeout=1200)
            if done.returncode:
                raise SystemExit(f"{words}: {done.stderr or done.stdout}")

        boardsim("config", "simulation.usb", "false")
        for name in sys.argv[2:] or CASES:
            board, seconds, before = CASES[name]
            boardsim("load", f"boards/{board}", "--name", "pace", "--temporary", "--no_usb", "--paused")
            boardsim("speed", "max")
            for words in before:
                boardsim(*words)
            took = []
            for _ in range(3):
                begin = time.monotonic()
                boardsim("run", seconds)
                took.append(time.monotonic() - begin)
            boardsim("stop", "pace")
            paces[name] = float(f"{seconds / sorted(took)[1]:.2g}")
            print(f"{name}: {paces[name]}, in {', '.join(f'{one:.2f}' for one in took)} s, load {os.getloadavg()[0]:.1f}", flush=True)
            file.write_text(json.dumps(dict(sorted(paces.items())), indent=1) + "\n")


if __name__ == "__main__":
    main()
