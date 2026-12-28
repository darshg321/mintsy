#!/usr/bin/env python3
"""Pictures of the finished site: `site/tools/look.py FOLDER [page.html ...] [390 1280 ...] [dark|light] [still]`. A page `x.html#id` shows only that place."""
import re
import sys
from pathlib import Path

from browser import ROOT, Browser, served

SITE = ROOT / "target/site"


def main():
    folder, *words = sys.argv[1:]
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    widths = [int(word) for word in words if word.isdigit()] or [390, 1280, 1920, 2560]
    schemes = [word for word in words if word in ("dark", "light")] or ["dark", "light"]
    pages = [word for word in words if ".html" in word] or [str(file.relative_to(SITE)) for file in SITE.rglob("*.html") if "try" not in file.parts]
    with served(SITE) as address, Browser() as browser:
        for name in pages:
            file, _, part = name.partition("#")
            for width in widths:
                for scheme in schemes:
                    page = browser.page(width, 844 if width < 700 else width * 9 // 16, 2 if width < 700 else 1, scheme, motion="still" not in words)
                    page.open(f"{address}/{file}")
                    page.settle()
                    clip = None
                    if part:
                        box = page.run(f"(() => {{ const r = document.querySelector({part!r}).getBoundingClientRect(); return [0, r.y + scrollY - 60, innerWidth, r.height + 120]; }})()")
                        clip = box
                    to = folder / f"{re.sub('[^a-z0-9]+', '-', name.lower())}-{width}-{scheme}.png"
                    page.picture(to, clip=clip)
                    print(to, page.run("document.documentElement.scrollHeight"))
                    page.close()


main()
