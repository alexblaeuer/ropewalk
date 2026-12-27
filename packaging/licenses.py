#!/usr/bin/env python3
"""Prints the licenses of all Rust crates that are part of the program."""

import json
import re
import subprocess
import sys
from pathlib import Path

TARGET = "x86_64-unknown-linux-gnu"
NAMES = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)", re.IGNORECASE)


def cargo(*args):
    command = ["cargo", *args, "--locked"]
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def main():
    # Only what is linked in, without tools for building and tests.
    tree = cargo(
        "tree", "-p", "ropewalk", "-e", "normal,no-proc-macro",
        "--target", TARGET, "--prefix", "none", "-f", "{p}",
    )
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    packages = json.loads(cargo("metadata", "--format-version", "1"))["packages"]
    texts, without = {}, []
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        name, version = package["name"], package["version"]
        if (name, f"v{version}") not in used or package["source"] is None:
            continue
        title = f"{name} {version} ({package['license'] or 'see its license file'})"
        folder = Path(package["manifest_path"]).parent
        files = [p for p in sorted(folder.iterdir()) if p.is_file() and NAMES.match(p.name)]
        if not files:
            without.append((title, package))
        for file in files:
            text = file.read_text(encoding="utf-8", errors="replace").strip()
            texts.setdefault(text, []).append(title)
    if not texts:
        sys.exit("no license was found")
    print("Ropewalk contains these Rust crates, under their own licenses.\n")
    for text, titles in texts.items():
        print("=" * 78)
        print("\n".join(dict.fromkeys(titles)))
        print("-" * 78)
        print(text + "\n")
    if without:
        print("=" * 78)
        print("These crates come without a license file. Their license is as stated here;")
        print("the texts are above and in /usr/share/common-licenses.\n")
        for title, package in without:
            authors = ", ".join(package["authors"]) or "see the repository"
            print(f"{title}\n  Authors: {authors}\n  {package['repository'] or ''}")


main()
