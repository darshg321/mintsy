#!/usr/bin/env python3
"""Puts the site together: `site/build.py [FOLDER]`, normally into target/site. Needs Python 3.11 or later and nothing else.

What it takes: pages/ and docs/ (words), data/ (what the program itself said, from tools/record.py), media/ (pictures and clips of the app,
from tools/media.py), the colours from the themes of the app, the packages in target/package and the online version in target/online, if
they are there. The result is plain files with relative links: any server will do, from any folder.
"""
import html
import json
import re
import shutil
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE / "tools"))
import facts  # noqa: E402
import marks  # noqa: E402
import parts  # noqa: E402
import signals  # noqa: E402

MENU = [("how.html", "How it works"), ("review.html", "Review"), ("library.html", "Library"), ("agents.html", "For agents"),
        ("docs/index.html", "Documentation")]
FOOT = [
    ("The program", [("how.html", "How it works"), ("physics.html", "Physics of the copper"), ("review.html", "Review of a layout"),
                     ("library.html", "Library of parts"), ("agents.html", "For AI agents")]),
    ("Use it", [("download.html", "Download"), ("try", "Try it online"), ("docs/index.html", "Documentation"),
                ("boards.html", "Boards that run")]),
    ("Know it", [("limits.html", "What it does not simulate"), ("changelog.html", "Changes"), ("licences.html", "Licences")]),
]


def rgb(colour):
    return [int(colour[at:at + 2], 16) for at in (1, 3, 5)]


def mix(one, other, share):
    """`share` of the first colour, the rest of the second."""
    return "#" + "".join(f"{round(a * share + b * (1 - share)):02x}" for a, b in zip(rgb(one), rgb(other)))


def colours(theme):
    table = theme["colours"] | theme["board"]
    dark = theme["dark"]
    table["on-accent"] = table["ground"] if dark else "#ffffff"
    table["rim"] = mix(table["ink"], table["ground"], .15)
    table["node"] = mix(table["ink"], table["ground"], .3)
    table["dots"] = mix(table["ink"], table["ground"], .13)
    table["trace"] = mix(table["ink"], table["ground"], .42)
    return "".join(f"--{name}:{value};" for name, value in table.items()) + f"color-scheme:{'dark' if dark else 'light'}"


def themes():
    files = sorted((ROOT / "crates/gui/themes").glob("*.toml"))
    return {file.stem: tomllib.loads(file.read_text()) for file in files}


def own():
    """The two themes of the page itself: those of the app, with the calmer grounds and lines of site.toml."""
    every, mine = themes(), tomllib.loads((HERE / "site.toml").read_text())
    return {kind: every[f"mintsy-{kind}"] | {"colours": every[f"mintsy-{kind}"]["colours"] | mine[kind]} for kind in ("dark", "light")}


def style():
    every, page = themes(), own()
    # Dark first. The light one follows the computer, and the choice of a theme on the front page beats both.
    out = [f":root{{{colours(page['dark'])}}}", f"@media (prefers-color-scheme:light){{:root{{{colours(page['light'])}}}}}"]
    out += [f":root:has(#theme-{name}:checked){{{colours(theme)}}}" for name, theme in every.items()]
    sheet = (HERE / "style.css").read_text()
    # A theme that is chosen would win over a measure of the same name.
    if both := set(re.findall(r"(--[\w-]+):", colours(page["dark"]))) & set(re.findall(r"(?:^|[{;])\s*(--[\w-]+):", sheet, re.M)):
        raise SystemExit(f"style.css sets what is a colour of the themes: {', '.join(sorted(both))}")
    return "\n".join(out) + "\n" + sheet


class Page:
    def __init__(self, file, words, about, body, up):
        self.file, self.title, self.about, self.body, self.up = file, words, about, body, up


class Site:
    def __init__(self, out):
        self.out = out
        self.facts = facts.all(ROOT, HERE)
        self.media = json.loads((HERE / "media/media.json").read_text()) if (HERE / "media/media.json").exists() else {}
        self.used = set()
        self.first = True

    # Pictures -------------------------------------------------------------------------------------------------------------------------

    def sources(self, name, up):
        """The `source` lines of a picture: its form for a phone first, then light and dark, each as AVIF."""
        lines = []
        for small in (True, False):
            for light in (True, False):
                key = f"{name}{'-phone' if small else ''}{'-light' if light else ''}"
                if key in self.media:
                    self.used.add(key + ".avif")
                    when = [part for part in ("(max-width: 620px)" if small else "", "(prefers-color-scheme: light)" if light else "") if part]
                    media = f' media="{" and ".join(when)}"' if when else ""
                    wide, tall = self.media[key]
                    lines.append(f'<source type="image/avif"{media} width="{wide}" height="{tall}" srcset="{up}media/{key}.avif">')
        return "".join(lines)

    def shot(self, up, name, alt, caption, inner=""):
        if name not in self.media:
            print(f"note: no picture {name}, its place stays empty; site/tools/media.py makes it")
            return ""
        wide, tall = self.media[name]
        self.used.add(name + ".webp")
        late = "" if self.first else ' loading="lazy"'
        soon = ' fetchpriority="high"' if self.first else ""
        self.first = False
        picture = (f'<picture>{self.sources(name, up)}<img src="{up}media/{name}.webp" width="{wide}" height="{tall}" '
                   f'alt="{html.escape(alt)}" decoding="async"{late}{soon}></picture>')
        below = f"<figcaption>{caption.strip()}</figcaption>" if caption.strip() else ""
        return f'<figure class="shot" style="--w:{wide};--h:{tall}"{inner}>{picture}{below}</figure>'

    def clip(self, up, name, alt, caption):
        """A picture that a script turns into a moving one. Without the script, or for who wants less motion, it stays a picture with a link."""
        films = {}
        for key in (name, f"{name}-light", f"{name}-phone", f"{name}-phone-light"):
            if (HERE / f"media/{key}.mp4").exists():
                films[key[len(name):]] = f"{up}media/{key}.mp4"
                self.used.add(f"{key}.mp4")
        if not films:
            return self.shot(up, name, alt, caption)
        data = "".join(f' data-film{key}="{file}"' for key, file in films.items())
        link = f' <a class="film" href="{up}media/{name}.mp4">Watch the clip</a>'
        return self.shot(up, name, alt, caption + link, data)

    # Words ----------------------------------------------------------------------------------------------------------------------------

    def fill(self, text, up):
        def tag(match):
            kind, attributes, inner = match.group(1), dict(re.findall(r'(\w+)="([^"]*)"', match.group(2))), match.group(3) or ""
            if kind == "shot":
                return self.shot(up, attributes["name"], attributes["alt"], inner)
            if kind == "clip":
                return self.clip(up, attributes["name"], attributes["alt"], inner)
            if kind == "signal":
                return signals.draw(HERE / "data/signals.json", attributes["name"])
            if kind == "part":
                return self.fill(parts.part(self.facts, attributes["name"]), up)
            raise SystemExit(f"what is <x-{kind}>?")

        def fact(match):
            name = match.group(1).strip()
            if name not in self.facts:
                raise SystemExit(f"nothing is known about {{{{{name}}}}}")
            return str(self.facts[name])

        # Parts that are switched off leave nothing behind, not even a comment.
        text = re.sub(r'<x-if (\w+)>(.*?)</x-if>', lambda m: m.group(2) if self.facts.get(m.group(1)) else "", text, flags=re.S)
        text = re.sub(r"<x-(\w+)((?:\s+\w+=\"[^\"]*\")*)\s*(?:/>|>(.*?)</x-\1>)", tag, text, flags=re.S)
        text = re.sub(r"\{\{(.*?)\}\}", fact, text)
        # Links in the pages are written from the top of the site.
        return re.sub(r'(href|src)="@/', rf'\1="{up}', text)

    def links(self, entries, page):
        out = []
        for to, name in entries:
            if to == "try":
                to = self.facts["try"]
            here = ' aria-current="page"' if to == page.file or (to == "docs/index.html" and page.file.startswith("docs/")) else ""
            out.append(f'<a href="{page.up}{to}"{here}>{name}</a>')
        return out

    def wrap(self, page):
        self.first = True
        body = self.fill(page.body, page.up)
        mark = (HERE / "mark.svg").read_text()
        menu = "".join(self.links(MENU, page))
        ends = f'<a href="{page.up}{self.facts["try"]}">Try it online</a>'
        get = f'<a class="button" href="{page.up}download.html" data-key="d">Download <kbd>D</kbd></a>'
        foot = "".join(
            f"<div><h2>{title}</h2><ul>{''.join(f'<li>{link}</li>' for link in self.links(entries, page))}</ul></div>" for title, entries in FOOT)
        title = "Mintsy" if page.file == "index.html" else f"{page.title} - Mintsy"
        return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)}</title>
<meta name="description" content="{html.escape(page.about)}">
<meta name="color-scheme" content="dark light">
<link rel="icon" href="{page.up}mark.svg" type="image/svg+xml">
<link rel="preload" href="{page.up}type/{"serif-italic" if page.file == "index.html" else "serif"}.woff2" as="font" type="font/woff2" crossorigin>
<link rel="preload" href="{page.up}type/plex.woff2" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="{page.up}style.css">
<script src="{page.up}site.js" defer></script>
</head>
<body>
<a class="skip" href="#main">To the content</a>
<header class="head"><div class="wide">
<a class="name" href="{page.up}index.html">{mark}Mintsy</a>
<nav aria-label="Main">{menu}<span class="gap"></span>{ends}{get}</nav>
<details><summary>Menu</summary><div>{menu}{ends}<a href="{page.up}download.html">Download</a></div></details>
</div></header>
<main id="main">
{body}
</main>
<footer class="foot"><div class="wide">
<div><a class="name" href="{page.up}index.html">{mark}Mintsy</a><p>{self.facts['about']}</p></div>
{foot}
</div></footer>
</body>
</html>
"""

    def pages(self):
        for file in sorted((HERE / "pages").glob("*.html")):
            head, body = file.read_text().split("\n---\n", 1)
            words = dict(line.split(": ", 1) for line in head.splitlines())
            yield Page(file.name, words["title"], words["about"], body, "")
        for page in marks.docs(HERE / "docs", self.facts):
            yield Page(*page)

    def build(self):
        self.out.mkdir(parents=True, exist_ok=True)
        for old in self.out.iterdir():
            shutil.rmtree(old) if old.is_dir() else old.unlink()
        for page in self.pages():
            file = self.out / page.file
            file.parent.mkdir(exist_ok=True)
            file.write_text(self.wrap(page))
        (self.out / "style.css").write_text(re.sub(r"/\*.*?\*/|\n\s*", "", style(), flags=re.S))
        shutil.copy(HERE / "site.js", self.out)
        shutil.copy(HERE / "mark.svg", self.out)
        shutil.copytree(HERE / "type", self.out / "type")
        shutil.copytree(HERE / "art", self.out / "art")
        (self.out / "media").mkdir()
        for name in sorted(self.used):
            shutil.copy(HERE / "media" / name, self.out / "media")
        facts.bring(self.facts, self.out)


if __name__ == "__main__":
    place = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/site"
    if place != ROOT / "target/site" and place.exists() and any(place.iterdir()) and not (place / "style.css").exists():
        raise SystemExit(f"{place} holds something else; an empty folder, please")
    Site(place).build()
    files = [file for file in place.rglob("*") if file.is_file()]
    print(f"{len(files)} files, {sum(file.stat().st_size for file in files) / 1e6:.1f} MB in {place}")
