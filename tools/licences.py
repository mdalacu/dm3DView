#!/usr/bin/env python3
"""Writes the licences of the libraries inside dm3DView, as they ask for when the program is
passed on: tools/licences.py TARGET [MORE FILES...] > THIRD-PARTY.txt"""

import json
import re
import subprocess
import sys
from pathlib import Path

target, more = sys.argv[1], sys.argv[2:]
meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
    check=True, capture_output=True, text=True).stdout)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# What ends up in the program: not what only tests or build scripts use.
used, todo = set(), [i for i, p in packages.items() if p["name"] == "dm3dview"]
while todo:
    i = todo.pop()
    if i not in used:
        used.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

NAME = re.compile(r"(licen[cs]e|copying|copyright|notice|ofl|ufl)|(^|/)fonts/.*\.txt$", re.I)
CODE = {".rs", ".toml", ".py", ".json", ".h", ".c", ".cpp", ".js", ".ttf"}
texts, listed = {}, []
for p in sorted((packages[i] for i in used), key=lambda p: (p["name"], p["version"])):
    if p["source"] is None:
        continue
    name = f"{p['name']} {p['version']}"
    listed.append(f"{name}: {p['license'] or 'see below'}; {p['repository'] or ''}")
    root = Path(p["manifest_path"]).parent
    for f in sorted(root.rglob("*")):
        inside = f.relative_to(root).as_posix()
        if f.is_file() and f.suffix.lower() not in CODE and NAME.search(inside):
            t = f.read_text("utf-8", "replace").replace("\r\n", "\n").strip()
            texts.setdefault(t, []).append(f"{name} ({inside})")
    # This one has its licence at the end of its header.
    for f in root.glob("vendor/src/meshoptimizer.h"):
        t = f.read_text("utf-8", "replace").rsplit("/**", 1)[1].rsplit("*/", 1)[0]
        t = re.sub(r"^ \* ?", "", t, flags=re.M).strip()
        texts.setdefault(t, []).append(f"{name} (meshoptimizer)")
for f in map(Path, more):
    texts.setdefault(f.read_text("utf-8", "replace").strip(), []).append(str(f))

line = "=" * 80
print("dm3DView contains these libraries. Their authors allow that under the licences below.\n")
print("Rust standard library: MIT OR Apache-2.0; https://github.com/rust-lang/rust")
print("\n".join(listed))
with_text = {w.split(" (")[0] for who in texts.values() for w in who}
without = [x for x in listed if x.split(":")[0] not in with_text]
print("\nThese come without a text of their own. Those under the Apache License 2.0 are used under it (its"
      "\ntext is below), ufbx under the Unlicense (public domain):\n" + "\n".join(x.split(":")[0] for x in without))
for t, who in texts.items():
    print(f"\n{line}\n" + "\n".join(who) + f"\n{line}\n\n{t}")
