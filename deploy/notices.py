#!/usr/bin/env python3
"""Writes THIRD-PARTY-NOTICES.txt: the licences of the crates the programs are built from.

    python deploy/notices.py          write the file
    python deploy/notices.py --check  fail if the file is out of date
"""
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGET = ROOT / "THIRD-PARTY-NOTICES.txt"
NAMES = ("license", "licence", "copying", "notice", "unlicense", "copyright")


def packages():
    """Every crate from a registry that a released program can hold, build tools included."""
    command = ["cargo", "metadata", "--format-version", "1", "--locked"]
    found = json.loads(subprocess.check_output(command, cwd=ROOT))
    ids = {node["id"]: node for node in found["resolve"]["nodes"]}
    wanted, waiting = set(), list(found["workspace_members"])
    while waiting:
        current = waiting.pop()
        for dependency in ids[current]["deps"]:
            # Test-only crates are in no program.
            if all(kind["kind"] == "dev" for kind in dependency["dep_kinds"]):
                continue
            if dependency["pkg"] not in wanted:
                wanted.add(dependency["pkg"])
                waiting.append(dependency["pkg"])
    chosen = [p for p in found["packages"] if p["id"] in wanted and p["source"]]
    return sorted(chosen, key=lambda p: (p["name"], p["version"]))


def texts(package):
    folder = pathlib.Path(package["manifest_path"]).parent
    for path in sorted(folder.iterdir(), key=lambda p: p.name.lower()):
        if path.is_file() and path.name.lower().startswith(NAMES):
            yield path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()


def build():
    listed, shared = [], {}
    for package in packages():
        name = f"{package['name']} {package['version']}"
        source = f"https://crates.io/crates/{package['name']}/{package['version']}"
        listed.append(f"{name}  ({package['license'] or 'see its licence file'})  {source}")
        for text in texts(package):
            shared.setdefault(text, []).append(name)
    parts = [
        "ToDo-Hub is built from these crates. Their source is at the address given for each.",
        "SQLite, which is built in, is in the public domain.",
        "",
        *listed,
    ]
    for text, names in shared.items():
        parts += ["", "=" * 78, "Applies to: " + ", ".join(names), "", text]
    return "\n".join(line.rstrip() for line in "\n".join(parts).split("\n")) + "\n"


if __name__ == "__main__":
    content = build()
    if "--check" in sys.argv:
        old = TARGET.read_text(encoding="utf-8") if TARGET.is_file() else ""
        if old != content:
            sys.exit("THIRD-PARTY-NOTICES.txt is out of date: run python deploy/notices.py")
    else:
        TARGET.write_text(content, encoding="utf-8", newline="\n")
        print(f"wrote {TARGET.name}: {len(content) // 1024} KB")
