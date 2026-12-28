"""The documentation: Markdown, as much of it as these pages use. Headings, paragraphs, lists, code, tables, links, bold, notes."""
import html
import re


def inline(text):
    kept = []

    def keep(match):
        kept.append(f"<code>{html.escape(match.group(1), quote=False)}</code>")
        return f"\0{len(kept) - 1}\0"

    text = re.sub(r"`([^`]+)`", keep, text)
    text = html.escape(text, quote=False)
    text = re.sub(r"\*\*(.+?)\*\*", r"<b>\1</b>", text)
    text = re.sub(r"\[([^\]]+)\]\(([^)\s]+)\)", r'<a href="\2">\1</a>', text)
    return re.sub(r"\0(\d+)\0", lambda match: kept[int(match.group(1))], text)


def name(text):
    return re.sub(r"[^a-z0-9]+", "-", re.sub(r"<[^>]+>|`", "", text).lower()).strip("-")


def convert(text):
    """HTML and the list of its second headings."""
    out, heads, lines, at = [], [], text.split("\n"), 0
    while at < len(lines):
        line = lines[at]
        if not line.strip():
            at += 1
        elif line.startswith("```"):
            kind, block = line[3:].strip(), []
            at += 1
            while not lines[at].startswith("```"):
                block.append(lines[at])
                at += 1
            at += 1
            out.append(f'<pre class="said {kind}"><code>{html.escape(chr(10).join(block), quote=False)}</code></pre>')
        elif match := re.match(r"(#{1,4}) (.*)", line):
            level, words = len(match.group(1)), match.group(2)
            if level == 2:
                heads.append((name(words), inline(words)))
            out.append(f'<h{level} id="{name(words)}">{inline(words)}</h{level}>')
            at += 1
        elif line.startswith("|"):
            rows = []
            while at < len(lines) and lines[at].startswith("|"):
                rows.append([cell.strip().replace("\\|", "|") for cell in re.split(r"(?<!\\)\|", lines[at].strip().strip("|"))])
                at += 1
            head = "".join(f"<th>{inline(cell)}</th>" for cell in rows[0])
            body = "".join("<tr>" + "".join(f"<td>{inline(cell)}</td>" for cell in row) + "</tr>" for row in rows[2:])
            out.append(f'<div class="table" tabindex="0"><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>')
        elif re.match(r"(-|\d+\.) ", line):
            kind = "ul" if line.startswith("-") else "ol"
            items = []
            while at < len(lines) and lines[at].strip():
                if match := re.match(r"(?:-|\d+\.) (.*)", lines[at]):
                    items.append(match.group(1))
                else:
                    items[-1] += " " + lines[at].strip()
                at += 1
            out.append(f"<{kind}>" + "".join(f"<li>{inline(item)}</li>" for item in items) + f"</{kind}>")
        elif line.startswith("<"):
            block = []
            while at < len(lines) and lines[at].strip():
                block.append(lines[at])
                at += 1
            out.append("\n".join(block))
        else:
            words = []
            while at < len(lines) and lines[at].strip() and not re.match(r"(```|#{1,4} |\||- |<)", lines[at]):
                words.append(lines[at].strip())
                at += 1
            out.append(f"<p>{inline(' '.join(words))}</p>")
    return "\n".join(out), heads


def docs(folder, facts):
    """Every page of the documentation: file, title, about, body, way up."""
    files = sorted(folder.glob("*.md"))
    pages = []
    for file in files:
        head, text = file.read_text().split("\n---\n", 1)
        words = dict(line.split(": ", 1) for line in head.splitlines())
        pages.append((re.sub(r"^\d+-", "", file.stem), words, text))
    side = "".join(f'<li><a href="{stem}.html"@{stem}@>{html.escape(words["title"])}</a></li>' for stem, words, _ in pages)
    for stem, words, text in pages:
        body, heads = convert(text)
        here = re.sub(r"@[\w-]+@", "", side.replace(f"@{stem}@", ' aria-current="page"'))
        jumps = "".join(f'<li><a href="#{to}">{title}</a></li>' for to, title in heads)
        on = f'<nav class="jumps" aria-label="On this page"><h2>On this page</h2><ul>{jumps}</ul></nav>' if len(heads) > 1 else "<div></div>"
        whole = (f'<div class="wide book"><nav aria-label="Documentation"><ul>{here}</ul></nav>'
                 f'<article class="read"><h1>{html.escape(words["title"])}</h1>\n{body}</article>{on}</div>')
        yield f"docs/{stem}.html", words["title"], words["about"], whole, "../"
