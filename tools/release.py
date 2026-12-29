#!/usr/bin/env python3
"""What build.sh needs for new versions.

  release.py version CHANGES.md                 the newest version in it, as JSON
  release.py trust KEY.pub updates.json         writes this public key into it, so that the next
                                                image believes what its other half signs
  release.py make FOLDER version.json FILE...   writes FOLDER/blocks, and FOLDER/candor.txt, which
                                                is what has to be signed:
                                                ssh-keygen -Y sign -f KEY -n candor-update candor.txt
  release.py seal FOLDER updates.json           makes FOLDER/candor.update out of candor.txt and
                                                candor.txt.sig, if PCs will believe that signature
  release.py windows IMAGE NAME CHANGES.md windows.json
                                                writes down what windows.img is and that it comes
                                                with the newest version, unless it is the same as before
  release.py check IMAGE windows.json           whether that is this windows.img

It never needs the secret half of the key.
"""
import base64
import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile

BLOCK = 4096
HEAD = b"candor-update 1"
PURPOSE = b"candor-update"
WINDOWS = "https://github.com/matikanefukukitaru0/linux-os/releases/download/v{version}/windows.img"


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


def public(path):
    """The 32 bytes that matter in a line like “ssh-ed25519 AAAA… candor”."""
    text = open(path, encoding="utf-8-sig").read()
    if "PRIVATE KEY" in text:
        sys.exit(f"{path} is the secret half of the key. Only the other one, which ends in .pub, belongs here.")
    words = text.split()
    parts = strings(base64.b64decode(words[1])) if words[:1] == ["ssh-ed25519"] and len(words) > 1 else []
    if len(parts) != 2 or parts[0] != b"ssh-ed25519" or len(parts[1]) != 32:
        sys.exit(f"{path} is not a public key made with “ssh-keygen -t ed25519”.")
    return parts[1].hex()


def strings(data):
    """SSH writes the length in front of everything."""
    all = []
    while data:
        n = struct.unpack(">I", data[:4])[0]
        if len(data) < 4 + n:
            sys.exit("Something is cut off there.")
        all.append(data[4:4 + n])
        data = data[4 + n:]
    return all


def trust(key, path):
    source = json.load(open(path, encoding="utf-8"))
    mine = public(key)
    if mine not in source["keys"]:
        source["keys"].append(mine)
        with open(path, "w", encoding="utf-8") as f:
            f.write(json.dumps(source, indent=2) + "\n")
    print(f"{path} trusts {mine}")


def make(folder, version_file, files):
    parts = [about(f) for f in files]
    sums = b"".join(p[1] for p in parts)
    with open(os.path.join(folder, "blocks"), "wb") as f:
        f.write(sums)
    release = {
        "version": json.load(open(version_file, encoding="utf-8")),
        "files": [p[0] for p in parts],
        "blocks": {"name": "blocks", "size": len(sums), "sha256": hashlib.sha256(sums).hexdigest()},
    }
    with open(os.path.join(folder, "candor.txt"), "wb") as f:
        # only letters that every program and every way of sending leaves alone
        f.write(json.dumps(release, indent=1).encode("ascii"))


def seal(folder, source):
    with open(os.path.join(folder, "candor.txt"), "rb") as f:
        body = f.read()
    lines = open(os.path.join(folder, "candor.txt.sig"), encoding="utf-8-sig").read().split("\n")
    data = base64.b64decode("".join(l.strip() for l in lines if not l.startswith("-----")))
    if data[:10] != b"SSHSIG\0\0\0\1":
        sys.exit("candor.txt.sig is not a signature made with “ssh-keygen -Y sign”.")
    key, purpose, _, kind, signature = strings(data[10:])
    key, signature = strings(key)[1], strings(signature)[1]
    if purpose != PURPOSE or kind != b"sha512":
        sys.exit(f"It was signed for “{purpose.decode()}” with {kind.decode()}. It takes “-n {PURPOSE.decode()}”, and sha512.")
    if key.hex() not in json.load(open(source, encoding="utf-8"))["keys"]:
        sys.exit(f"The image does not trust the key that signed this: {key.hex()}")
    signed = b"SSHSIG" + b"".join(struct.pack(">I", len(p)) + p for p in (PURPOSE, b"", kind, hashlib.sha512(body).digest()))
    if not right(key, signed, signature):
        sys.exit("The signature does not belong to this candor.txt.")
    with open(os.path.join(folder, "candor.update"), "wb") as f:
        f.write(HEAD + b" " + signature.hex().encode() + b"\n" + body)


def windows(image, name, changes, path):
    new = about(image)[0]
    old = json.load(open(path, encoding="utf-8")) if os.path.exists(path) else {}
    if old.get("sha256") != new["sha256"]:
        old = {"name": name, "size": new["size"], "sha256": new["sha256"], "from": WINDOWS.format(version=version(changes)["name"])}
        with open(path, "w", encoding="utf-8") as f:
            f.write(json.dumps(old, indent=2) + "\n")
    print(f"{path}: {old['name']} from {old['from']}")


def check(image, path):
    new, written = about(image)[0], json.load(open(path, encoding="utf-8"))
    if (new["size"], new["sha256"]) != (written["size"], written["sha256"]):
        sys.exit(f"{image} is not what {path} says. Run “./build.sh image iso” after “./build.sh windows”.")


def right(key, data, signature):
    with tempfile.TemporaryDirectory() as d:
        for name, what in (("key", bytes.fromhex("302a300506032b6570032100") + key), ("data", data), ("sig", signature)):
            with open(f"{d}/{name}", "wb") as f:
                f.write(what)
        # Ed25519 wants the data in a file, not from a pipe
        return subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER", "-inkey", f"{d}/key", "-in", f"{d}/data",
                               "-sigfile", f"{d}/sig"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def main():
    match sys.argv[1:]:
        case ["version", path]:
            print(json.dumps(version(path), ensure_ascii=False))
        case ["trust", key, source]:
            trust(key, source)
        case ["make", folder, version_file, *files] if files:
            make(folder, version_file, files)
        case ["seal", folder, source]:
            seal(folder, source)
        case ["windows", image, name, changes, path]:
            windows(image, name, changes, path)
        case ["check", image, path]:
            check(image, path)
        case _:
            sys.exit(__doc__)


main()
