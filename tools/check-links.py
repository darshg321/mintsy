#!/usr/bin/env python3
"""tools/check-links.py [ENTRY...]: asks every link to a datasheet in the library whether the document is still there.

It asks for the first kilobyte only, one link after the other, and the same maker once in three seconds at most, so all of the library takes
some ten minutes. Nothing is changed. What to do with a dead link: look for the same document at the maker or a distributor and write its
address and hash down, or, where there is none, say when it was found missing: `gone = "2026-12-28"` in its [[datasheet]]. Then
the program says so and takes the saved copy, or that of the Internet Archive. Links that are marked like that are asked again only with --gone.
Ends with 1 if a link is dead that is not marked.
"""
import http.client, pathlib, sys, time, tomllib, urllib.error, urllib.parse, urllib.request

LIBRARY = pathlib.Path(__file__).resolve().parent.parent / "library"
# a common name: what is asked for is nobody's business
CLIENT = {"User-Agent": "Mozilla/5.0 (compatible; link check)", "Accept": "application/pdf,*/*;q=0.5", "Range": "bytes=0-1023"}
PAUSE, PATIENCE = 3.0, 40.0
MOVED_IN = ("text/html", "text/plain")


def links(names, with_gone):
    """Address -> entries and titles that name it."""
    found = {}
    for file in sorted(LIBRARY.glob("*/**/part.toml")):
        if file.is_relative_to(LIBRARY / "models") or names and file.parent.name not in names:
            continue
        with open(file, "rb") as text:
            entry = tomllib.load(text)
        for sheet in entry.get("datasheet", []):
            if sheet["url"].startswith("http") and (with_gone or not sheet.get("gone")):
                found.setdefault(sheet["url"], []).append(f"{file.parent.name} ({sheet['title']})")
    return found


def ask(address):
    """What is there: "" for a document, else ("dead" or "open", why)."""
    try:
        # some have spaces and the like in them
        address = urllib.parse.quote(address, safe="%/:=&?~#+!$,;'@()*[]")
        with urllib.request.urlopen(urllib.request.Request(address, headers=CLIENT), timeout=PATIENCE) as answer:
            start, kind = answer.read(1024), answer.headers.get_content_type()
        if b"%PDF" in start:
            return ""
        if kind in MOVED_IN:
            return "open", f"gives a page and no document ({urllib.parse.urlsplit(answer.geturl()).netloc})"
        return "open", f"gives {kind}, which is no PDF"
    except urllib.error.HTTPError as error:
        return "dead" if error.code in (404, 410) else "open", f"HTTP {error.code}"
    except urllib.error.URLError as error:
        why = str(error.reason)
        return "dead" if "Name or service not known" in why else "open", why
    except (OSError, http.client.HTTPException, ValueError) as error:
        return "open", f"{type(error).__name__} {error}".strip()


def main():
    names = [word for word in sys.argv[1:] if not word.startswith("-")]
    waiting, ready, results = links(names, "--gone" in sys.argv), {}, {"dead": [], "open": []}
    asked_twice = set()
    host = lambda address: urllib.parse.urlsplit(address).netloc
    # names that are not found and servers that have no time are asked a second time at the end: that passes
    total, order, again = len(waiting), list(waiting), []
    if not total:
        sys.exit("no such entry, or it has no datasheet")
    while order:
        # the maker who has rested longest comes next
        address = min(order, key=lambda address: ready.get(host(address), 0.0))
        time.sleep(max(0.0, ready.get(host(address), 0.0) - time.monotonic()))
        order.remove(address)
        answer = ask(address)
        ready[host(address)] = time.monotonic() + PAUSE
        if answer and address not in again:
            again.append(address)
        elif answer:
            results[answer[0]].append((address, answer[1]))
        print(f"progress: {total - len(order)}/{total} {'' if not answer else answer[0] + ': ' + answer[1] + ' ' + address}", flush=True)
        if not order:
            order = [address for address in again if address not in asked_twice]
            asked_twice.update(order)
            total += len(order)
    for sort, says in (("dead", "The document is gone"), ("open", "Not to be told from here: look with a browser")):
        if results[sort]:
            print(f"\n{says}:")
        for address, why in sorted(results[sort]):
            print(f"  {why}: {address}\n    {', '.join(waiting[address])}")
    there = len(waiting) - len(results["dead"]) - len(results["open"])
    print(f"\n{there} of {len(waiting)} links give their document, {len(results['dead'])} are dead, {len(results['open'])} are open")
    sys.exit(1 if results["dead"] else 0)


if __name__ == "__main__":
    main()
