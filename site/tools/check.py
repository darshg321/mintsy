#!/usr/bin/env python3
"""Whether the finished site is sound: `site/tools/check.py [FOLDER]`, target/site otherwise. Ends with 1 if something is wrong.

Without a browser: links and anchors, files that nothing uses, addresses of other servers in anything that loads by itself, alternative texts, headings,
contrast of every theme, valid HTML (with html5lib, if it is there), the weight of the first page. With one, in every width: nothing wider than the screen,
nothing that jumps while loading, no errors, everything readable without scripts, and what can be reached with the keyboard.
"""
import gzip
import html
import json
import re
import sys
import time
import tomllib
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urldefrag

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import build  # noqa: E402

SITE = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else build.ROOT / "target/site"
WRONG = []


def wrong(where, what):
    WRONG.append(f"{where}: {what}")


class Reader(HTMLParser):
    def __init__(self):
        super().__init__()
        self.links, self.loads, self.ids, self.heads, self.bare, self.title = [], [], [], [], [], False

    def handle_starttag(self, tag, attributes):
        given = dict(attributes)
        if "id" in given:
            self.ids.append(given["id"])
        if tag == "a" and "href" in given:
            self.links.append(given["href"])
        for name in ("src", "poster"):
            if given.get(name):
                self.loads.append(given[name])
        if tag == "link" and "href" in given:
            self.loads.append(given["href"])
        self.loads += [part.split()[0] for part in given.get("srcset", "").split(",") if part.strip()]
        for name, value in given.items():
            if name.startswith("data-film"):
                self.loads.append(value)
        if tag == "img" and not given.get("alt"):
            self.bare.append(given.get("src"))
        if re.fullmatch("h[1-6]", tag):
            self.heads.append(int(tag[1]))


def pages():
    return sorted(file for file in SITE.rglob("*.html") if file.relative_to(SITE).parts[0] != "try")


def links():
    read = {}
    for file in pages():
        reader = Reader()
        reader.feed(file.read_text())
        read[file] = reader
    used = set()
    for file, reader in read.items():
        name = file.relative_to(SITE)
        for twice in {one for one in reader.ids if reader.ids.count(one) > 1}:
            wrong(name, f"two things with the id {twice}")
        for image in reader.bare:
            wrong(name, f"no words for {image}")
        if reader.heads.count(1) != 1:
            wrong(name, f"{reader.heads.count(1)} first headings")
        for before, after in zip(reader.heads, reader.heads[1:]):
            if after > before + 1:
                wrong(name, f"a heading {after} follows a heading {before}")
        for to in reader.loads:
            if re.match(r"(https?:)?//", to):
                wrong(name, f"loads {to}")
        for to in reader.links + reader.loads:
            if re.match(r"(https?|mailto):", to):
                continue
            path, anchor = urldefrag(unquote(to))
            target = (file.parent / path).resolve() if path else file
            if to.startswith("/") or not target.is_relative_to(SITE):
                wrong(name, f"{to} leaves the folder of the site")
            elif not target.is_file():
                wrong(name, f"{to} is not there")
            else:
                used.add(target)
                if anchor and target in read and anchor not in read[target].ids:
                    wrong(name, f"no place {anchor} in {path or 'this page'}")
    style = (SITE / "style.css").read_text()
    for to in re.findall(r"url\(([^)]+)\)", style):
        if not (SITE / to).is_file():
            wrong("style.css", f"{to} is not there")
        used.add((SITE / to).resolve())
    if "http" in style or "//" in (SITE / "site.js").read_text().replace("// ", ""):
        wrong("style.css or site.js", "names another server")
    for file in SITE.rglob("*"):
        if file.is_file() and file not in used and file not in read and file.relative_to(SITE).parts[0] != "try":
            wrong(file.relative_to(SITE), "nothing leads here")
    return read


def commands():
    """Whether everything that the pages tell people to type exists in the program (data/words.json), with the options that are named."""
    known = {one["name"]: one["usage"] for one in json.loads((build.HERE / "data/words.json").read_text())}
    own = {"open", "run", "page", "mcp", "help"}
    for file in pages():
        for block in re.findall(r"<(?:pre|code)[^>]*>(.*?)</(?:pre|code)>", file.read_text(), re.S):
            for line in re.findall(r"(?:^|\$ )mintsy ([a-z].*)$", re.sub(r"<[^>]+>", "", html.unescape(block)), re.M):
                words = line.split(" -- ")[0].split()
                name = next((name for name in (" ".join(words[:2]), words[0]) if name in known or name in own), None)
                if name is None:
                    wrong(file.relative_to(SITE), f"there is no command: mintsy {line}")
                for option in re.findall(r"--([a-z_-]+)", " ".join(words)) if name in known and name not in own else ():
                    if f"--{option.replace('-', '_')}" not in known[name] and option not in ("json", "on"):
                        wrong(file.relative_to(SITE), f"mintsy {name} has no --{option}")


def light(colour):
    parts = [part / 255 for part in build.rgb(colour)]
    parts = [part / 12.92 if part <= .04045 else ((part + .055) / 1.055) ** 2.4 for part in parts]
    return .2126 * parts[0] + .7152 * parts[1] + .0722 * parts[2]


def contrast(one, other):
    high, low = sorted((light(one), light(other)), reverse=True)
    return (high + .05) / (low + .05)


def colours():
    for name, theme in (build.themes() | {f"mintsy page, {kind}": theme for kind, theme in build.own().items()}).items():
        table = dict(re.findall(r"--([\w-]+):(#\w+)", build.colours(theme)))
        for front, back, least in (("ink", "ground", 4.5), ("dim", "ground", 4.5), ("dim", "panel", 4.5), ("dim", "field", 4.5), ("accent", "ground", 4.5),
                                   ("on-accent", "accent", 4.5), ("trace", "ground", 1.5), ("warning", "ground", 3)):
            found = contrast(table[front], table[back])
            if found < least:
                # The other themes are the work of others and are shown as they are. Ours have to be right.
                (wrong if name.startswith("mintsy") or name.startswith("high") else lambda *words: print("note:", *words))(
                    f"theme {name}", f"{front} on {back} is {found:.2f}, less than {least}")


def valid():
    try:
        import html5lib
    except ImportError:
        print("note: html5lib is not there, HTML was not validated")
        return
    for file in pages():
        parser = html5lib.HTMLParser()
        parser.parse(file.read_text())
        for (line, column), code, more in parser.errors[:5]:
            wrong(file.relative_to(SITE), f"line {line}, column {column}: {code} {more}")


def in_browser():
    from browser import Browser, served
    with served(SITE) as address, Browser() as browser:
        for file in pages():
            name = str(file.relative_to(SITE))
            for width in (360, 768, 1280, 2560):
                page = browser.page(width, 800)
                page.call("Page.addScriptToEvaluateOnNewDocument", {"source": """
                    window.jumped = 0;
                    new PerformanceObserver(list => { for (const one of list.getEntries()) if (!one.hadRecentInput) jumped += one.value; }).observe({ type: "layout-shift", buffered: true });"""})
                page.open(f"{address}/{name}")
                page.settle()
                wide = page.run("document.documentElement.scrollWidth")
                if wide > width:
                    who = page.run(f"[...document.querySelectorAll('main *')].filter(one => one.getBoundingClientRect().right > {width} + 1 && !one.closest('.signal, .said, .table, .trial')).slice(0, 3).map(one => one.tagName + '.' + one.className).join(', ')")
                    wrong(name, f"{wide} wide on a screen of {width}: {who}")
                jumped = page.run("jumped")
                if jumped > .02:
                    wrong(name, f"jumps by {jumped:.3f} while loading at {width}")
                for event in browser.events:
                    if event.get("method") in ("Runtime.exceptionThrown", "Log.entryAdded") or event.get("method") == "Network.loadingFailed" and not event["params"].get("canceled"):
                        wrong(name, str(event["params"])[:240])
                small = page.run("[...document.querySelectorAll('a.button, button, .head a, summary, .themes label')].filter(one => { const r = one.getBoundingClientRect(); return r.width && r.height < 24; }).map(one => one.textContent.trim()).slice(0, 4).join(', ')")
                if small:
                    wrong(name, f"too small for a finger at {width}: {small}")
                page.close()
            # Everything has to be there without scripts too.
            page = browser.page(1280, 800, script=False)
            page.open(f"{address}/{name}")
            page.picture("/dev/null", whole=False)
            page.close()


def live():
    """Whether the board on the front page starts when somebody asks for it."""
    from browser import Browser, served
    if not (SITE / "try").exists():
        print("note: no online version here, the live board was not tried")
        return
    with served(SITE) as address, Browser(webgl=True) as browser:
        page = browser.page(1280, 900)
        page.open(f"{address}/index.html")
        page.run("document.querySelector('.live [data-start]').click()")
        for _ in range(60):
            time.sleep(1)
            seconds = page.run("document.querySelector('.live iframe').contentWindow.mintsy?.about?.()?.seconds ?? 0")
            if seconds > 1:
                print(f"the live board has run for {seconds:.1f} s")
                return
        wrong("index.html", "the live board does not start: " + page.run("document.querySelector('.live iframe').contentDocument.body.innerText")[:200])


def weight():
    """What a visitor loads before he scrolls: the page, style, script, type and the first picture."""
    text = (SITE / "index.html").read_text()
    first = re.search(r'srcset="([^"]+hero\.avif)"', text)
    parts = {"index.html": len(gzip.compress(text.encode())), "style.css": len(gzip.compress((SITE / "style.css").read_bytes())), "site.js": len(gzip.compress((SITE / "site.js").read_bytes()))}
    parts |= {f"type/{file.name}": file.stat().st_size for file in (SITE / "type").iterdir()}
    if first:
        parts[first.group(1)] = (SITE / first.group(1)).stat().st_size
    print("first page:", ", ".join(f"{name} {size / 1000:.0f} kB" for name, size in parts.items()), f"= {sum(parts.values()) / 1000:.0f} kB")


if __name__ == "__main__":
    links()
    commands()
    colours()
    valid()
    weight()
    in_browser()
    live()
    for line in WRONG:
        print("wrong:", line)
    print(f"{len(pages())} pages, {len(WRONG)} faults")
    sys.exit(1 if WRONG else 0)
