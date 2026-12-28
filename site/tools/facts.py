"""What the site says in figures: counted in the repository or taken from data/, never typed into a page."""
import hashlib
import json
import os
import re
import shutil
import tomllib


def read(file, otherwise):
    return json.loads(file.read_text()) if file.exists() else otherwise


def size(count):
    return f"{count / 1e6:.0f} MB" if count >= 1e7 else f"{count / 1e6:.1f} MB" if count >= 1e6 else f"{max(1, round(count / 1000))} kB"


def all(root, here):
    settings = tomllib.loads((here / "site.toml").read_text())
    facts = dict(settings["words"]) | dict(settings["switches"])
    entries = [tomllib.loads(file.read_text()) for file in sorted((root / "library").glob("*/*/part.toml"))]
    facts["parts"] = len(entries)
    version = re.search(r'^version = "(.*)"', (root / "Cargo.toml").read_text(), re.M).group(1)
    facts["version"] = version
    facts["entries"], facts["root"], facts["here"] = entries, root, here
    facts["commands"] = len(read(here / "data/table.json", []))
    # Packages and the online version are there only after somebody has built them.
    packages = {}
    for kind, pattern in (("deb", "*.deb"), ("archive", "*.tar.*")):
        found = sorted((root / "target/package").glob(pattern), key=os.path.getmtime) if (root / "target/package").is_dir() else []
        if found:
            data = found[-1].read_bytes()
            packages[kind] = {"file": found[-1], "size": size(len(data)), "sum": hashlib.sha256(data).hexdigest()}
    facts["packages"], facts["packed"] = packages, len(packages) == 2
    for kind, package in packages.items():
        facts[f"{kind}_name"], facts[f"{kind}_size"], facts[f"{kind}_sum"] = package["file"].name, package["size"], package["sum"]
    facts["online"] = (root / "target/online/index.html").exists()
    facts["offline"] = not facts["online"]
    facts["try"] = "try/index.html" if facts["online"] else "download.html#try"
    return facts


def bring(facts, out):
    """The large files beside the pages."""
    for package in facts["packages"].values():
        (out / "files").mkdir(exist_ok=True)
        place = out / "files" / package["file"].name
        os.link(package["file"], place) if package["file"].stat().st_dev == out.stat().st_dev else shutil.copy(package["file"], place)
    if facts["online"]:
        shutil.copytree(facts["root"] / "target/online", out / "try")
