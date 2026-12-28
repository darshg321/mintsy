"""Pieces of pages that are made from data: transcripts, figures with their source, judgements, a timeline."""
import html
import json
import re
import textwrap
import tomllib

import charts
import signals
from marks import inline

SIGNS = {
    "matters": '<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M6 1 11.4 11H.6z" fill="var(--warning)"/></svg>',
    "fine": '<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M1.5 6.5 4.6 9.6 10.5 2.6" fill="none" stroke="var(--accent)" stroke-width="1.6"/></svg>',
    "not here": '<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M2 2 10 10M10 2 2 10" fill="none" stroke="var(--dim)" stroke-width="1.4"/></svg>',
}


def data(facts, name):
    return json.loads((facts["here"] / f"data/{name}.json").read_text())


def choices(facts):
    """The themes of the app as buttons that need no script."""
    files = sorted((facts["root"] / "crates/gui/themes").glob("*.toml"), key=lambda file: (not file.stem.startswith("boardsim"), file.stem))
    out = []
    for file in files:
        theme = tomllib.loads(file.read_text())
        table = theme["colours"]
        dots = "".join(f'<i style="background:{table[name]}"></i>' for name in ("panel", "ink", "accent", "warning", "error"))
        out.append(f'<label><input type="radio" name="theme" id="theme-{file.stem}"><span style="background:{table["ground"]};color:{table["ink"]}">'
                   f'{html.escape(theme["name"])}<b>{dots}</b></span></label>')
    return "".join(out)


def broken(line, wide=84):
    """A long line of a terminal in several, the later ones below the last column of the first."""
    if len(line) <= wide:
        return [line]
    columns = [found.end() for found in re.finditer(r"(?:^|\S) {2,}(?=\S)", line) if found.end() < wide * .7]
    return textwrap.wrap(line, wide, subsequent_indent=" " * (columns[-1] if columns else 0), drop_whitespace=True, break_on_hyphens=False)


def said(name):
    """What a terminal showed. Commands are bright, what they answered is quiet."""
    def make(facts):
        lines = []
        for step in data(facts, "said")[name]:
            lines.append(f'<i>$</i> <b>{html.escape(step["typed"])}</b>')
            lines += [html.escape(part) for line in step["answer"] for part in broken(line)]
        return f'<pre class="said" tabindex="0">{chr(10).join(lines)}</pre>'
    return make


def quote(facts):
    """One figure of one entry, as the library has it."""
    entry = next(entry for entry in facts["entries"] if entry["name"] == "TMP117")
    rule, sheet = entry["rules"]["active_ua"], entry["datasheet"][0]
    return (f'<div class="quote"><div><small>TMP117, supply current while it measures</small><p class="big">{rule["value"]} µA</p></div>'
            f'<div><small>{html.escape(sheet["title"])}, revision {html.escape(sheet["revision"])}, page {rule["page"]}, {html.escape(rule["source"])}</small>'
            f'<blockquote>{html.escape(rule["quote"])}</blockquote></div>'
            f'<div><small>Compared with the document by</small><p>somebody other than the author, {html.escape(entry["checked"].split(",")[0])}</p></div></div>')


def verdicts(facts):
    heads = {"matters": "matters here", "fine": "is fine", "not here": "often advised, does not matter here"}
    columns = []
    for kind, points in data(facts, "verdicts").items():
        rows = "".join(f'<dt>{html.escape(point["what"])}</dt><dd>{html.escape(point["why"])}</dd>' for point in points)
        columns.append(f'<div><p class="kind">{SIGNS[kind]}{heads[kind]}</p><dl>{rows}</dl></div>')
    return (f'<div class="rows verdicts">{"".join(columns)}</div>'
            '<p class="under">From the review of the demo board that comes with boardsim, in the words of the program.</p>')


def trial(facts):
    """Every call of the agent at its time."""
    calls = data(facts, "trial")
    begin, end = calls[0][0], calls[-1][0] - calls[0][0]
    wide, line = 1240, 122

    def x(second):
        return 6 + second / 432 * (wide - 12)

    ticks = "".join(f'<path class="call" d="M{x(at - begin):.1f} {line - (20 if not wrong else 8)}V{line}"><title>{at - begin:.0f} s: {html.escape(name.replace("_", " "))}'
                    f'{", refused with the reason" if wrong else ""}</title></path>' for at, name, wrong in calls)
    minutes = "".join(f'<text x="{x(minute * 60):.0f}" y="{line + 22}"{" text-anchor=middle" if minute else ""}>{minute}:00</text>' for minute in range(8))
    # Later words stand higher, so that no line crosses them.
    words = [(0, 1, "loads the board: one part is unknown"), (18.5, 2, "makes an entry from its symbol"), (135, 2, "gets the datasheet and writes the model"),
             (335.5, 1, "the entry passes its checks"), (404.6, 0, "firmware reports 21.5 °C")]
    notes = "".join(f'<path class="axis" d="M{x(at):.0f} {10 + row * 27}V{line - 24}"/><text class="said" x="{x(at) + (8 if at < 360 else -8):.0f}" y="{21 + row * 27}"'
                    f'{"" if at < 360 else " text-anchor=end"}>{text}</text>' for at, row, text in words)
    return (f'<figure class="shot"><div class="trial" tabindex="0"><svg viewBox="0 0 {wide} {line + 28}" role="img" aria-label="Timeline of {len(calls)} calls in {end // 60:.0f} minutes and {end % 60:.0f} seconds">'
            f'{notes}{ticks}<path class="axis" d="M0 {line}.5H{wide}"/>{minutes}</svg></div>'
            f'<figcaption>{len(calls)} calls to boardsim, {end // 60:.0f} minutes and {end % 60:.0f} seconds from the first to the last. Each stroke is one. Between them the agent thinks, reads and writes. Short strokes were refused, with a sentence that says what to do instead.</figcaption></figure>')


def gaps(facts):
    points = data(facts, "gaps")
    return '<ul class="gaps">' + "".join(f"<li><b>{html.escape(what)}</b> <span>{html.escape(why.replace('FAMILIES', families(facts)))}</span></li>" for what, why in points) + "</ul>"


def entry(facts):
    """Some lines of an entry, as they stand in the library."""
    text = (facts["root"] / "library/sensors/tmp117/part.toml").read_text().splitlines()
    wanted = ("supply =", "signal_max", "power_up_us", "conversion_us =", "active_ua", "shutdown_ua")
    lines = ["[rules]"] + [line for line in text if line.startswith(wanted)]
    return f'<pre class="said wraps" tabindex="0"><b>{html.escape(chr(10).join(lines), quote=False)}</b></pre>'


def proofs(facts):
    rows = "".join(f"<tr><td>{html.escape(what)}</td><td>{html.escape(against)}</td><td>{html.escape(result)}</td></tr>" for what, against, result in data(facts, "proofs"))
    return ('<div class="table" tabindex="0"><table><thead><tr><th>What was checked</th><th>Against</th><th>Agrees within</th></tr></thead>'
            f"<tbody>{rows}</tbody></table></div>")


def fits(when, board):
    """Whether a limit is meant for this board. Conditions are "2", "1-2", ">=4" or a word."""
    for key, wanted in (when or {}).items():
        have, wanted = board[key], str(wanted)
        if isinstance(have, str):
            good = have == wanted
        elif found := re.match(r"(>=|<=|>|<)(.*)", wanted):
            good = {">=": have >= float(found[2]), "<=": have <= float(found[2]), ">": have > float(found[2]), "<": have < float(found[2])}[found[1]]
        elif "-" in wanted:
            low, high = map(float, wanted.split("-"))
            good = low <= have <= high
        else:
            good = have == float(wanted)
        if not good:
            return False
    return True


def makers(facts):
    """A few limits of every maker for the usual board: four layers, 1 oz of copper, 1.6 mm."""
    files = sorted((facts["root"] / "library/makers").glob("*.toml"))
    if not files:
        print("note: library/makers is not there, the review page goes without its table")
        return ""
    every = [tomllib.loads(file.read_text()) for file in files]
    board = {"layers": 4, "copper": 1, "thickness": 1.6, "side": "outer", "drill": 0.3}
    names = {"track": "Narrowest track", "gap": "Smallest gap", "drill": "Smallest drill", "ring_via": "Ring around a via", "ring_pad": "Ring around a pad",
             "mask_web": "Bridge of solder mask", "castellated_drill": "Hole of a castellation"}
    rows = []
    for of, name in names.items():
        cells = []
        for maker in every:
            limit = next((limit for limit in maker["limit"] if limit["of"] == of and fits(limit.get("when"), board)), None)
            if limit is None or "least" not in limit:
                cells.append("<td>not stated</td>")
                continue
            extra = f' <span class="quiet">extra below {limit["normal"]:.2g}</span>' if "normal" in limit and limit["normal"] > limit["least"] else ""
            cells.append(f'<td title="{html.escape(limit.get("quote", ""))}">{limit["least"]:.2g} mm{extra}</td>')
        rows.append(f"<tr><td>{name}</td>{''.join(cells)}</tr>")
    heads = "".join(f"<th>{html.escape(maker['name'])}</th>" for maker in every)
    pages = ", ".join(f'<a href="{html.escape(maker["page"][0]["url"])}">{html.escape(maker["name"])}</a>' for maker in every)
    read = min(page["read"] for maker in every for page in maker["page"]) if every else ""
    count = sum(len(maker["limit"]) for maker in every)
    return (f'<div class="table" tabindex="0"><table><thead><tr><th></th>{heads}</tr></thead><tbody>{"".join(rows)}</tbody></table></div>'
            f'<p class="under">Four layers, 1 oz of copper, 1.6 mm. {count} limits in all, read on {read} from the pages of {pages}. Ask them before you rely on it.</p>')


def folklore(facts):
    rows = "".join(f'<dt>{SIGNS["not here"]}{html.escape(what)}</dt><dd>{html.escape(when)} <span class="source">{html.escape(source)}</span></dd>'
                   for what, when, source in data(facts, "folklore"))
    return f'<dl class="lore">{rows}</dl>'


def shelf(facts):
    """Every entry of the library, by its folder."""
    names = {"mcu": "Processors and FPGAs", "usb": "USB", "leds": "LEDs"}
    groups = {}
    for file, one in zip(sorted((facts["root"] / "library").glob("*/*/part.toml")), facts["entries"]):
        groups.setdefault(file.parent.parent.name, []).append(one)
    order = ["mcu"] + [name for name in sorted(groups) if name != "mcu"]
    out = []
    for group in order:
        rows = []
        for one in sorted(groups[group], key=lambda one: one["name"].lower()):
            sheet = next(iter(one.get("datasheet", [])), {})
            name = html.escape(one["name"])
            name = f'<a href="{html.escape(sheet["url"])}">{name}</a>' if sheet.get("url") else name
            rows.append(f'<li><b>{name}</b> <span>{html.escape(one.get("description", ""))}</span> <small>{html.escape(one.get("status", ""))}</small></li>')
        title = names.get(group, group.capitalize())
        out.append(f'<details{" open" if group == "mcu" else ""}><summary><h3>{title}</h3><span>{len(rows)}</span></summary><ul>{"".join(rows)}</ul></details>')
    return "".join(out)


def limits(facts):
    out = []
    for title, points in data(facts, "limits").items():
        items = "".join(f"<li><b>{html.escape(what)}</b> {html.escape(why)}</li>" for what, why in points)
        out.append(f"<section><h2>{html.escape(title)}</h2><div><ul class=\"points\">{items}</ul></div></section>")
    # What is missing in each processor stands in its entry, and is copied from there.
    chips = [one for file, one in zip(sorted((facts["root"] / "library").glob("*/*/part.toml")), facts["entries"])
             if file.parent.parent.name == "mcu" and one.get("leaves_out") and one.get("model")]
    alike = {}
    for model in dict.fromkeys(one["model"] for one in chips):
        # What a whole family lacks is said once.
        mine = [(one["name"], one["leaves_out"].split(", ")) for one in chips if one["model"] == model]
        common = [point for point in mine[0][1] if all(point in points for _, points in mine)]
        if len(mine) > 3 and len(common) > 3:
            alike[", ".join(common)] = [f"All {'AVR' if model == 'AVR8' else model}"]
            mine = [(name, [point for point in points if point not in common]) for name, points in mine]
        for name, points in mine:
            if points:
                alike.setdefault(", ".join(points), []).append(name)
    items = "".join(f'<li><b>{html.escape(", ".join(names))}</b> {html.escape(left)}</li>' for left, names in alike.items())
    out.append(f'<section><h2>Processor by processor</h2><div><p>As it stands in the library, not simulated in:</p><ul class="points">{items}</ul></div></section>')
    return "".join(out)


GROUPS = {
    "Boards and projects": ("load", "sessions", "use", "stop", "projects", "project", "runs", "recordings", "recording", "check", "test", "exec"),
    "What is there and how it does": ("board", "state", "findings", "part", "nets", "net", "measure", "consumption"),
    "Time and power": ("run", "pause", "step", "speed", "reset", "power"),
    "Hands on the board": ("settings", "set", "controls", "press", "hold", "release", "switch", "plug", "unplug", "plugs", "value"),
    "Faults": ("fault", "faults", "repair"),
    "Programs and other programs": ("program", "memory", "usb", "setup", "serial"),
    "Recording": ("capture", "scope", "screen", "sound"),
    "The layout and its copper": ("review", "makers", "physics", "edge", "spectrum", "strike", "field", "compare"),
    "The library": ("parts",),
}


def commands(facts):
    left = {one["name"]: one for one in data(facts, "words")}
    out = []
    for title, first in (GROUPS | {"The program itself": ()}).items():
        mine = [one for one in left.values() if one["name"].split()[0] in first or not first]
        rows = []
        for one in mine:
            del left[one["name"]]
            given = "".join(f"<dt>{html.escape(name)}</dt><dd>{inline(about)}</dd>" for name, about in one["arguments"])
            usage = html.escape(one["usage"].removeprefix("boardsim "))
            rows.append(f'<div class="command" id="{one["name"].replace(" ", "-")}"><h3><code>{usage}</code></h3><p>{inline(one["about"])}</p>'
                        f'{f"<dl>{given}</dl>" if given else ""}</div>')
        if rows:
            out.append(f'<h2 id="group-{title.lower().replace(" ", "-")}">{title}</h2>{"".join(rows)}')
    return "".join(out)


def tools(facts):
    rows = "".join(f'<tr><td><a href="commands.html#{one["name"].replace("_", "-")}"><code>{html.escape(one["name"])}</code></a></td><td>{inline(one["description"])}</td></tr>'
                   for one in data(facts, "table"))
    return f'<div class="table" tabindex="0"><table><thead><tr><th>Tool</th><th>What it does</th></tr></thead><tbody>{rows}</tbody></table></div>'


def guide(name):
    return lambda facts: f'<pre class="said" tabindex="0">{html.escape(data(facts, "guide")[name], quote=False).strip()}</pre>'


def sizes(facts):
    """The packages with their size and sum, or what is to be said while there are none."""
    if not facts["packed"]:
        return '<p class="notice">This copy of the site was built without the packages. <code>tools/release.sh</code> makes them in <code>.tools/linux/out</code>, and the site takes them from there.</p>'
    out = []
    kinds = {"deb": ("Pop!_OS, Ubuntu, Mint, Debian", "Open it, or type", "sudo apt install ./{}"),
             "archive": ("Every other distribution", "Unpack it and run its install script. It needs no administrator.", "tar -xf {}\n./{}/install.sh")}
    for kind, (title, how, command) in kinds.items():
        one = facts["packages"][kind]
        file = one["file"].name
        typed = command.format(file, re.sub(r"\.tar\..*", "", file))
        out.append(f'<div><h2>{title}</h2><p><a class="button" href="files/{file}" download>Download the {"package" if kind == "deb" else "archive"}, {one["size"]}</a></p>'
                   f'<p class="small quiet">{how}</p><pre class="said" tabindex="0"><b>{html.escape(typed)}</b></pre>'
                   f'<p class="sum"><span>SHA-256</span> {one["sum"]}</p></div>')
    return f'<div class="rows packages" style="--n:2">{"".join(out)}</div>'


def shown(facts):
    """Those that are switched on in site.toml, and are there."""
    return [board for board in data(facts, "boards")
            if facts.get(board.get("when", "always"), True) and (facts["root"] / f"boards/{board['folder']}/board.toml").exists()]


def source(facts, board):
    """Links to where a board is from and to its licence; nothing for boards that are not public."""
    file = facts["root"] / f"boards/{board['folder']}/SOURCE.md"
    if not file.exists():
        return ""
    address = re.search(r"^- Repository: (\S+)", file.read_text(), re.M).group(1)
    return f' <a href="{address}">Source</a>, <a href="{board["licence_url"]}">{html.escape(board["licence"])}</a>.'


def lacks(facts, board):
    """What is missing on a board, and whether it keeps real time."""
    pace = facts.get(f"pace_{board.get('pace', '').replace('-', '_')}")
    slow = "" if pace is None else " It keeps real time." if float(pace) >= 1.1 else f" It runs {facts['slower_' + board['pace'].replace('-', '_')]} than the real one."
    return f'<p class="quiet">{html.escape(board["lacks"])}{slow}</p>' if "lacks" in board else ""


def boards(facts, ours=False):
    out, head = [], "h3" if ours else "h2"
    for board in shown(facts):
        if board.get("ours", False) != ours:
            continue
        out.append(f'<section><x-shot name="{board["picture"]}" alt="{html.escape(board["alt"])}"></x-shot><div><{head}>{html.escape(board["name"])}</{head}>'
                   f'<p>{html.escape(board["about"])} {html.escape(board["runs"])}</p>{lacks(facts, board)}{"" if ours else f"""<p class="small quiet">Designed by {html.escape(board["by"])}.{source(facts, board)}</p>"""}</div></section>')
    return "".join(out)


def credits(facts):
    rows = "".join(f'<li><b>{html.escape(board["name"])}</b> by {html.escape(board["by"])}.{source(facts, board)}</li>' for board in shown(facts) if not board.get("ours"))
    return (f'<ul class="points">{rows}</ul><p>The pictures show these designs as boardsim draws them: its own colours, its labels and marks, no parts in three dimensions. '
            "The design itself was not changed. Where the licence of a board asks for it (CC BY-SA, CERN-OHL-S, GPL), the pictures and clips of it are under the same one.</p>")


def theme_credits(facts):
    lines = {}
    for file in sorted((facts["root"] / "crates/gui/themes").glob("*.toml")):
        for line in file.read_text().splitlines():
            if line.startswith("# Colours after"):
                lines[line[len("# Colours after "):]] = None
    items = "".join(f"<li>{html.escape(line)}</li>" for line in lines)
    return f'<p>Some themes of the app, which this site can wear, follow well-known ones:</p><ul class="points">{items}</ul>'


def families(facts):
    """The processors that run programs, each family once: "STM32F4, RP2040, ... and ECP5"."""
    kinds = ((r"stm32([a-z]\d)", lambda found: f"STM32{found[1].upper()}"), (r"at(mega|tiny)", lambda found: "AVR"), (r"ice40", lambda found: "iCE40"),
             (r"esp32(-\w+)?", lambda found: found[0].upper()), (r"(rp2|ecp5)\w*", lambda found: found[0].upper()))
    names = {}
    for file, one in zip(sorted((facts["root"] / "library").glob("*/*/part.toml")), facts["entries"]):
        for pattern, name in kinds:
            if file.parent.parent.name == "mcu" and one.get("model") and (found := re.match(pattern, file.parent.name)):
                names[re.sub(r"-(MINI|WROOM).*", "", name(found))] = None
    names = list(names)
    return ", ".join(names[:-1]) + " and " + names[-1]


def processors(facts):
    names = [one["name"] for file, one in zip(sorted((facts["root"] / "library").glob("*/*/part.toml")), facts["entries"])
             if file.parent.parent.name == "mcu" and one.get("model") and file.parent.name not in ("fpga", "unsupported")]
    return html.escape(", ".join(names))


def clock(facts):
    """The same board three times: what its program says each time."""
    if not (facts["here"] / "data/physics.json").exists():
        return ""
    columns = "".join(f'<div><h3>{html.escape(run["title"])}</h3><p class="heard">{html.escape(run["said"])}</p>'
                      f'<p>{html.escape(run["finding"] or "No findings.")}</p></div>' for run in data(facts, "physics")["runs"])
    return (f'<div class="rows">{columns}</div><p class="under">What the firmware wrote to the serial port, and what boardsim found. A flash memory hangs on 33&nbsp;cm of clock line. '
            "Computed from the copper as it is drawn, with usual values for what the datasheets leave out.</p>")


def edge(facts):
    if not (facts["here"] / "data/physics.json").exists():
        return ""
    found = data(facts, "physics")["edge"]
    return (f'<figure class="figure">{charts.edge(found)}<figcaption>One edge of that clock as it arrives at the flash memory, computed from the copper. '
            f"The chip takes it for {len(found['sees'])} changes. One would be right.</figcaption></figure>")


# CISPR 32 class B, quasi-peak at 3 m: 10 dB above the limits at 10 m.
LIMIT = [(30, 40), (230, 40), (230, 47), (1000, 47)]


def spectrum(facts):
    if not (facts["here"] / "data/physics.json").exists():
        return ""
    found = data(facts, "physics")["spectrum"]
    worst, wire = found["worst"], found["wire"]
    says = (f"The demo board while its program runs. It is nearest to a limit at {worst['mhz']:g} MHz: {worst['dbuv_per_m']:g} dBµV/m, between {worst['between'][0]:g} and "
            f"{worst['between'][1]:g}, where {worst['limit']:g} are allowed. Most of it comes from the net {wire['net']}.")
    drawn = charts.spectrum({"rows": found["rows"], "limit": LIMIT, "limit_name": "limit for homes, CISPR 32 class B", "says": says})
    return f'<figure class="figure">{drawn}<figcaption>{html.escape(says)}</figcaption></figure>'


PARTS = {"ours": lambda facts: boards(facts, True), "clock": clock, "follow": lambda facts: signals.follow(facts["here"] / "data/signals.json"), "edge": edge, "spectrum": spectrum, "boards": boards, "credits": credits, "theme_credits": theme_credits, "processors": processors, "commands": commands, "tools": tools, "guide_entry": guide("entry"), "guide_model": guide("model"), "guide_test": guide("test"), "sizes": sizes,
         "themes": choices, "iceprog": said("iceprog"), "swapped": said("swapped"), "loaded": said("loaded"), "quote": quote, "verdicts": verdicts, "trial": trial,
         "gaps": gaps, "entry": entry, "proofs": proofs, "makers": makers, "folklore": folklore, "shelf": shelf, "limits": limits}


def part(facts, name):
    if name not in PARTS:
        raise SystemExit(f"no part {name} in tools/parts.py")
    return PARTS[name](facts)
