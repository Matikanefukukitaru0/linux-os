#!/usr/bin/env python3
"""Prints the licences of all Rust libraries that end up in Candor's program."""
import glob, json, os, subprocess, sys

root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "userland")
target = "x86_64-unknown-linux-musl"
meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target], cwd=root, check=True, stdout=subprocess.PIPE).stdout)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# what is linked in, not what is only used while building
todo, seen = [p for p in meta["workspace_members"]], set()
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

texts = {}
for i in sorted(seen - set(meta["workspace_members"]), key=lambda i: packages[i]["name"]):
    p = packages[i]
    here = os.path.dirname(p["manifest_path"])
    files = sorted(f for n in ("LICEN[CS]E*", "COPYING*", "NOTICE*") for f in glob.glob(os.path.join(here, n)) if os.path.isfile(f))
    if not files:
        print(f"note: {p['name']} has no licence file, only the words {p['license']!r}", file=sys.stderr)
    text = "\n".join(open(f, encoding="utf-8", errors="replace").read().strip() for f in files) or f"Licence: {p['license']}. Authors: {', '.join(p['authors'])}"
    texts.setdefault(text, []).append(f"{p['name']} {p['version']} ({p['license']}) {p['repository'] or ''}".strip())
for text, names in texts.items():
    print("=" * 78, *names, "-" * 78, text, "", sep="\n")
