"""What the site says in figures: counted in the repository or taken from data/, never typed into a page."""
import gzip
import hashlib
import json
import os
import re
import shutil
import subprocess
import tomllib
from pathlib import Path


def read(file, otherwise):
    return json.loads(file.read_text()) if file.exists() else otherwise


def size(count):
    return f"{count / 1e6:.0f} MB" if count >= 1e7 else f"{count / 1e6:.1f} MB" if count >= 1e6 else f"{max(1, round(count / 1000))} kB"


def words(number):
    names = "no one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen".split()
    return names[number] if number < len(names) else str(number)


def slower(times):
    """How many times slower, no finer than it can be measured."""
    if times < 1.4:
        return "hardly slower" if times < 1.15 else "a little slower"
    step = 1 if times < 12 else 5 if times < 100 else 10 ** (len(str(int(times))) - 1)
    return f"about {words(round(times / step) * step)} times slower"


def all(root, here):
    settings = tomllib.loads((here / "site.toml").read_text())
    facts = dict(settings["words"]) | dict(settings["switches"])
    entries = [tomllib.loads(file.read_text()) for file in sorted((root / "library").glob("*/*/part.toml"))]
    facts["parts"] = len(entries)
    facts["with_sheet"] = sum(bool(entry.get("datasheet")) for entry in entries)
    compared = sum(bool(entry.get("datasheet") and entry.get("checked")) for entry in entries)
    whole = compared == facts["with_sheet"]
    facts["compared"] = f"All {compared} entries with a datasheet have been" if whole else f"{compared} of the {facts['with_sheet']} entries with a datasheet have been so far"
    facts["themes"] = words(len(list((root / "crates/gui/themes").glob("*.toml"))))
    version = re.search(r'^version = "(.*)"', (root / "Cargo.toml").read_text(), re.M).group(1)
    facts["version"] = version
    facts["entries"], facts["root"], facts["here"] = entries, root, here
    facts["commands"] = len(read(here / "data/table.json", []))
    # How fast boards ran on a quiet laptop, from tools/pace.py: as a figure, and for slow ones how many times slower than real.
    for name, pace in read(here / "data/pace.json", {}).items():
        name = name.replace("-", "_")
        facts[f"pace_{name}"] = f"{pace:.1f}" if pace < 10 else f"{pace:.0f}"
        facts[f"slower_{name}"] = slower(1 / pace)
    others = read(here / "data/others.json", {})
    facts["others"], facts["others_good"] = len(others), sum(others.values())
    # Packages and the online version are there only after somebody has built them.
    packages = {}
    folder = Path(os.environ.get("PACKAGES", root / ".tools/linux/out"))
    for kind, pattern in (("deb", f"boardsim_{version}_*.deb"), ("archive", f"boardsim-{version}-*.tar.xz")):
        found = sorted(folder.glob(pattern), key=os.path.getmtime)
        if found:
            data = found[-1].read_bytes()
            packages[kind] = {"file": found[-1], "size": size(len(data)), "sum": hashlib.sha256(data).hexdigest()}
    facts["packages"], facts["packed"] = packages, len(packages) == 2
    for kind, package in packages.items():
        facts[f"{kind}_name"], facts[f"{kind}_size"], facts[f"{kind}_sum"] = package["file"].name, package["size"], package["sum"]
    if "deb" in packages and shutil.which("dpkg-deb"):
        # in units of 1024 bytes, as Debian counts
        room = subprocess.run(["dpkg-deb", "-f", packages["deb"]["file"], "Installed-Size"], capture_output=True, text=True, check=True).stdout
        facts["installed"] = size(int(room) * 1024)
    facts["online"] = (root / "target/online/index.html").exists()
    facts["offline"] = not facts["online"]
    facts["live"] = "try/index.html#example=demo"
    if facts["online"]:
        files = [file for file in (root / "target/online").rglob("*") if file.is_file()]
        # Servers send these packed; what is packed already stays as it is.
        facts["online_size"] = size(sum(min(len(gzip.compress(file.read_bytes(), 6)), file.stat().st_size) for file in files))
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
