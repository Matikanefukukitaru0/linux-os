#!/usr/bin/env python3
"""What build.sh needs for new versions.

  release.py version CHANGES.md                 the newest version in it, as JSON
  release.py trust KEY updates.json             writes the public half of KEY into it, so that
                                                the next image believes what KEY signs
  release.py make FOLDER KEY version.json updates.json FILE...
                                                writes FOLDER/blocks and FOLDER/candor.update,
                                                signed with KEY (a PEM file, Ed25519)
"""
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile

BLOCK = 4096
PURPOSE = b"candor-update 1"


def version(path):
    text = open(path, encoding="utf-8").read()
    head = re.search(r"^## (\d+(?:\.\d+)*) \((\d{4}-\d\d-\d\d)\)$", text, re.M)
    if not head:
        sys.exit(f"{path} has no line like “## 0.2 (2026-12-27)”.")
    part = text[head.end():].split("\n## ")[0]
    points = [" ".join(p.split()) for p in re.split(r"^- ", part, flags=re.M)[1:]]
    return {"name": head[1], "date": head[2], "changes": points}


def about(path):
    whole, size = hashlib.sha256(), 0
    sums = []
    with open(path, "rb") as f:
        while b := f.read(BLOCK):
            whole.update(b)
            size += len(b)
            sums.append(hashlib.sha256(b.ljust(BLOCK, b"\0")).digest()[:8])
    return {"name": os.path.basename(path), "size": size, "sha256": whole.hexdigest()}, b"".join(sums)


def sign(key, data):
    with tempfile.NamedTemporaryFile() as f:
        f.write(data)
        f.flush()
        # Ed25519 wants the data in a file, not from a pipe
        return subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", f.name], check=True, stdout=subprocess.PIPE).stdout


def public(key):
    der = subprocess.run(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"], check=True, stdout=subprocess.PIPE).stdout
    head = bytes.fromhex("302a300506032b6570032100")
    if not der.startswith(head) or len(der) != len(head) + 32:
        sys.exit(f"{key} is not an Ed25519 key.")
    return der[len(head):].hex()


def trust(key, path):
    source = json.load(open(path, encoding="utf-8"))
    mine = public(key)
    if mine not in source["keys"]:
        source["keys"].append(mine)
        with open(path, "w", encoding="utf-8") as f:
            f.write(json.dumps(source, indent=2) + "\n")
    print(f"{path} trusts {mine}")


def make(folder, key, version_file, source, files):
    # or no PC would believe it
    if public(key) not in json.load(open(source, encoding="utf-8"))["keys"]:
        sys.exit(f"The image does not trust {key}. “./build.sh key image iso” changes that.")
    parts = [about(f) for f in files]
    sums = b"".join(p[1] for p in parts)
    with open(os.path.join(folder, "blocks"), "wb") as f:
        f.write(sums)
    release = {
        "version": json.load(open(version_file, encoding="utf-8")),
        "files": [p[0] for p in parts],
        "blocks": {"name": "blocks", "size": len(sums), "sha256": hashlib.sha256(sums).hexdigest()},
    }
    body = json.dumps(release, ensure_ascii=False, indent=1).encode()
    signature = sign(key, PURPOSE + b"\n" + body)
    with open(os.path.join(folder, "candor.update"), "wb") as f:
        f.write(PURPOSE + b" " + signature.hex().encode() + b"\n" + body)


def main():
    match sys.argv[1:]:
        case ["version", path]:
            print(json.dumps(version(path), ensure_ascii=False))
        case ["trust", key, source]:
            trust(key, source)
        case ["make", folder, key, version_file, source, *files] if files:
            make(folder, key, version_file, source, files)
        case _:
            sys.exit(__doc__)


main()
