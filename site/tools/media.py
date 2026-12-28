#!/usr/bin/env python3
"""Pictures and clips of the app for the site: `site/tools/media.py [FILM] [NAME ...]`. FILM is the program `film` (`cargo build -p gui --example film`),
target/debug/examples/film otherwise. Each one is made dark and light, and those with a form for phones in that as well.

Everything that the site shows of the app comes from the list SHOTS. After a change of the app: run this, look at the result, commit site/media.
"""
import json
import os
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
ROOT = HERE.parent
MEDIA = HERE / "media"
ICE = "boards/icebreaker"
DEMO = "boards/demo"
WIDE = "1240x775"

# board, size, steps of `film`; `then` are the steps of the clip, which begins with the picture. `phone` is another size with its own steps.
SHOTS = {
    # The demo board begins with a little game: the knob moves the bat, GO starts the ball. NEXT goes on to what the sensor measures.
    "hero": {
        "board": DEMO, "size": WIDE,
        "steps": ["wait:3", "go:180,640,0", "wait:0.2"],
        "then": ["wait:0.4", "go:Knob RV1,0.8", "down", "by:0,-60,0.8", "by:0,75,0.9", "by:0,-20,0.5", "up", "wait:0.2", "go:Button SW2,0.6", "click", "go:Knob RV1,0.4", "down",
                 "by:0,-36,0.5", "wait:0.4", "by:0,-26,0.4", "by:0,10,0.7", "up", "wait:0.2", "go:Button SW1,0.8", "wait:0.1", "click", "wait:1.6"],
        "phone": {"size": "520x560", "steps": ["wait:3", "go:Knob RV1,0", "wait:0.2"],
                  "then": ["wait:0.4", "down", "by:0,-60,0.8", "by:0,75,0.9", "by:0,-20,0.5", "up", "go:Button SW2,0.6", "click", "go:Knob RV1,0.4", "down", "by:0,-36,0.5",
                           "wait:0.4", "by:0,-26,0.4", "by:0,10,0.7", "up", "wait:0.4"]},
    },
    "hands": {
        "board": ICE, "size": "860x560",
        "steps": ["wait:2", "go:Button SW1,0", "wait:0.2"],
        "then": ["wait:0.4", "down:Shift", "wait:0.1", "up:Shift", "wait:0.9", "go:Button SW3,1.0", "down", "wait:1.2", "up", "wait:0.7", "go:Button SW1,1.0", "click", "wait:0.7"],
        "phone": {"size": "520x500", "steps": ["wait:2", "go:Button SW1,0", "zoom:2.6", "wait:0.3"], "then": ["wait:0.6", "down", "wait:1.2", "up", "wait:0.9"]},
    },
    "measure": {
        "board": ICE, "size": WIDE,
        "steps": ["wait:1", "do:pause", "bottom:330", "record:/iCE_SCK,/FLASH_CS,/FLASH_MOSI|IO0,/FLASH_MISO|IO1", "wait:0.3", "do:reset", "do:pause", "go:Record,0", "click",
                  "wait:2", "go:1131.5,600,0", "zoom:40", "wait:0.2", "zoom:12", "wait:0.5", "away", "wait:0.3"],
        "phone": {"size": "560x640", "steps": [
            "wait:1", "do:pause", "bottom:330", "record:/iCE_SCK,/FLASH_CS,/FLASH_MOSI|IO0,/FLASH_MISO|IO1", "wait:0.3", "do:reset", "do:pause", "go:Record,0", "click",
            "wait:2", "go:513.8,490,0", "zoom:40", "wait:0.2", "zoom:18", "wait:0.4", "away", "wait:0.3"]},
    },
    "both": {
        "board": DEMO, "size": "920x620",
        "steps": ["wait:3", "key:Ctrl+3", "wait:0.5", "key:Ctrl+F", "text:SCL", "key:Enter", "wait:0.6", "right:0", "wait:0.5", "go:826,276,0", "zoom:5", "wait:0.3",
                  "away", "wait:0.6"],
    },
    "review": {"board": DEMO, "size": WIDE, "steps": ["wait:2", "bottom:330", "tool:Review", "wait:3"]},
    # The clock line that is too long: what is wrong, the waveform, and the answer of the button that runs the board once more with ideal wires.
    "layout": {
        "board": "boards/long-clock", "size": WIDE,
        "steps": ["wait:4", "key:Ctrl+Shift+D", "wait:0.5", "go:Is it the layout?,0", "click", "until:comes from the layout", "away", "wait:0.5"],
    },
    "radiation": {
        "board": DEMO, "size": WIDE,
        "steps": ["wait:4", "key:Ctrl+Shift+A", "wait:0.5", "go:Listen,0", "click", "until:Listen again", "away", "wait:0.5"],
    },
    "demo": {"board": DEMO, "size": WIDE, "steps": ["wait:2.5"]},
}
# With a sketch: an Arduino that has only its boot loader runs into the empty flash, here as on a desk, and that is a finding.
SHOTS["board-nano"] = {"board": "boards/nano", "size": "860x560", "steps": ['do:program {"processor":"IC3","file":".tools/avr/e2e/uno/avr_serial.ino.hex"}', "wait:3"]}
# One portrait of every board in data/boards.json.
for board in json.loads((HERE / "data/boards.json").read_text()):
    SHOTS.setdefault(board["picture"], {"board": f"boards/{board['folder']}", "size": "860x560", "steps": ["wait:3"]})


# A real graphics chip, if there is one: the tests of the app like the slow one of the processor better.
DRIVERS = [str(file) for file in Path("/usr/share/vulkan/icd.d").glob("*.json") if "lvp" not in file.name]
ENVIRONMENT = ({"VK_DRIVER_FILES": ":".join(sorted(DRIVERS))} if DRIVERS else {}) | os.environ


def run(*words):
    subprocess.run([str(word) for word in words], check=True, cwd=ROOT, env=ENVIRONMENT)


def measure(file):
    out = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=width,height", "-of", "csv=p=0", file], capture_output=True, text=True, check=True)
    return [int(number) for number in out.stdout.strip().split(",")]


def still(png, name, sizes):
    wide, tall = measure(png)
    sizes[name] = [wide // 2, tall // 2]
    run("ffmpeg", "-y", "-loglevel", "error", "-i", png, "-c:v", "libaom-av1", "-still-picture", "1", "-crf", "30", "-cpu-used", "4", "-pix_fmt", "yuv444p", MEDIA / f"{name}.avif")
    # For the few browsers without AVIF: half as fine.
    if "-phone" not in name and "-light" not in name:
        run("ffmpeg", "-y", "-loglevel", "error", "-i", png, "-vf", "scale=iw/2:-1:flags=lanczos", "-quality", "82", MEDIA / f"{name}.webp")


def clip(film, name):
    # The same colours as the picture that it takes the place of: said to be sRGB, and turned into the numbers of BT.709.
    fine = "fps=30,scale='trunc(iw*3/8)*2':-2:flags=lanczos:out_color_matrix=bt709:out_range=tv,format=yuv420p"
    said = ["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "iec61966-2-1", "-an"]
    # H.264 is played everywhere, and for these flat pictures AV1 came out larger.
    run("ffmpeg", "-y", "-loglevel", "error", "-i", film, "-vf", fine, "-c:v", "libx264", "-crf", "25", "-preset", "veryslow", "-g", "600", *said, "-movflags", "+faststart", MEDIA / f"{name}.mp4")


def strips(film, work, sizes):
    """One picture of the app, cut into upright strips, each in another theme."""
    themes = [tomllib.loads(file.read_text()) for file in sorted((ROOT / "crates/gui/themes").glob("*.toml"))]
    # Dark and light by turns, ours in front.
    themes.sort(key=lambda theme: not theme["name"].startswith("Boardsim"))
    dark, light = ([theme for theme in themes if theme["dark"] == is_dark] for is_dark in (True, False))
    chosen = [theme for pair in zip(dark, light) for theme in pair][:8]
    files = []
    for at, theme in enumerate(chosen):
        files.append(Path(work) / f"theme-{at}.png")
        kind = [] if theme["dark"] else ["light"]
        run(film, ICE, "1240x640@2", *kind, f"theme={theme['name']}", "wait:1.5", f"save:{files[-1]}")
    wide = 2480 // len(files)
    cut = ";".join(f"[{at}]crop={wide}:ih:{at * wide}:0[s{at}]" for at in range(len(files)))
    whole = Path(work) / "themes.png"
    run("ffmpeg", "-y", "-loglevel", "error", *(word for file in files for word in ("-i", file)), "-filter_complex",
        f"{cut};{''.join(f'[s{at}]' for at in range(len(files)))}hstack={len(files)}[all]", "-map", "[all]", whole)
    still(whole, "themes", sizes)


def main():
    MEDIA.mkdir(exist_ok=True)
    words = sys.argv[1:]
    film = Path(words.pop(0)).resolve() if words and Path(words[0]).is_file() else ROOT / "target/debug/examples/film"
    sizes = json.loads((MEDIA / "media.json").read_text()) if (MEDIA / "media.json").exists() else {}
    switches = tomllib.loads((HERE / "site.toml").read_text())["switches"]
    off = {board["picture"] for board in json.loads((HERE / "data/boards.json").read_text()) if not switches.get(board.get("when", ""), True)}
    wanted = words or [*(name for name in SHOTS if name not in off), "themes"]
    with tempfile.TemporaryDirectory(prefix="boardsim-site-") as work:
        for name in wanted:
            if name == "themes":
                strips(film, work, sizes)
                (MEDIA / "media.json").write_text(json.dumps(dict(sorted(sizes.items())), indent=1) + "\n")
                continue
            shot = SHOTS[name]
            forms = [("", shot)] + ([("-phone", shot | {"then": None} | shot["phone"])] if "phone" in shot else [])
            for form, given in forms:
                for theme in ("", "-light"):
                    key = f"{name}{form}{theme}"
                    png, moving = Path(work) / f"{key}.png", Path(work) / f"{key}.mkv"
                    steps = [*given["steps"], f"save:{png}"]
                    if given.get("then"):
                        steps += [f"film:{moving}", *given["then"], "cut"]
                    run(film, given["board"], given["size"] + "@2", *(["light"] if theme else []), *given.get("also", []), *steps)
                    still(png, key, sizes)
                    if given.get("then"):
                        clip(moving, key)
                    made = sorted(MEDIA.glob(f"{key}.*"))
                    print(key, ", ".join(f"{file.suffix[1:]} {file.stat().st_size // 1000} kB" for file in made), flush=True)
                    (MEDIA / "media.json").write_text(json.dumps(dict(sorted(sizes.items())), indent=1) + "\n")


if __name__ == "__main__":
    main()
