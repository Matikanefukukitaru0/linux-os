#!/usr/bin/env python3
"""Pick the firmware that our Wi-Fi and Bluetooth drivers ask for out of
linux-firmware.

Many Wi-Fi and Bluetooth cards are small computers that forget their program when switched
off, so the driver has to bring it along. All of linux-firmware is close to two
gigabytes; the drivers name what they want, and in several versions they take
the newest one they know. Everything is packed with xz, which the kernel
unpacks by itself, and what is there twice becomes a link.

pick-firmware.py MODULES LINUX-FIRMWARE OUT LICENCES
"""
import fnmatch, hashlib, os, re, shutil, subprocess, sys
from concurrent.futures import ThreadPoolExecutor

modules, source, out, licences = sys.argv[1:]

# Asked for by drivers that do not declare it.
UNDECLARED = {
    "r8723bs": ["rtlwifi/rtl8723bs_nic.bin"],
    "ath11k_pci": [f"ath11k/{d}/hw2.1/*" for d in ("QCA2066", "QCA6698AQ")],
    "ath12k": ["ath12k/WCN7850/hw2.0/*"],
    # these put the names together from what the chip says it is
    "btintel": ["intel/ibt-*"],
    "hci_uart": ["qca/htbtfw20.tlv", "qca/htnv20.bin", "qca/hpbtfw21.tlv", "qca/hpnv21*.bin"],
    "btusb": ["qca/*_usb_*", "qca/*/*_usb_*", "ar3k/*.dfu"],
    "btmtk": ["mediatek/BT_RAM_CODE_*", "mediatek/mt7925/BT_RAM_CODE_*", "mediatek/mt7927/BT_RAM_CODE_*"],
}
# For routers, not for PCs.
NOT_PCS = ("ath11k/QCN9074/",)

# ---- what there is: files and links, and the licence of each ----
files, links, licence_of = set(), {}, {}
section, words = [], []


def end_section():
    text = "\n".join(words)
    m = re.search(r"^Licen[cs]e: *(.*(?:\n(?!\w+:|\n).+)*)", text, re.M)
    for f in section:
        licence_of[f] = m.group(1).strip() if m else ""
    section.clear()
    words.clear()


for line in open(f"{source}/WHENCE", encoding="utf-8"):
    line = line.rstrip("\n")
    if re.match(r"-{20,}$", line):
        end_section()
        continue
    words.append(line)
    if m := re.match(r'(?:Raw)?File: *"?(.+?)"?$', line):
        f = m.group(1).replace("\\ ", " ")
        files.add(f)
        section.append(f)
    elif m := re.match(r'Link: *"?(.+?)"? -> "?(.+?)"?$', line):
        a, b = (x.replace("\\ ", " ") for x in m.groups())
        links[a] = os.path.normpath(os.path.join(os.path.dirname(a), b))
        section.append(a)
end_section()
there = files | links.keys()

# ---- what is wanted ----
wanted = {}
for d, _, names in os.walk(modules):
    for n in names:
        if ".ko" in n:
            driver = n.split(".ko")[0]
            r = subprocess.run(["modinfo", "-F", "firmware", os.path.join(d, n)], capture_output=True, text=True, check=True)
            wanted[driver] = r.stdout.split("\n")[:-1] + UNDECLARED.get(driver, [])


def intel(asked):
    """iwlwifi-MAC-step-RF-step-VERSION.ucode. The drivers put the names together
    from what the chip says it is, so the steps they declare are examples."""
    # versions went on from 101 to c99, counting "cores" from then on
    number = lambda v: 1000 + int(v[1:]) if v[0] == "c" else int(v)
    name = re.compile(r"(?:.*/)?iwlwifi-(.+)-(c?\d+)\.ucode$")
    chip = lambda stem: tuple(re.sub(r"-[a-z]\d(?=-|$)", "", stem).split("-"))
    newest, best = {}, {}
    for a in asked:
        if m := name.match(a):
            c = chip(m[1])
            for k in (c, c[:1]):
                newest[k] = max(newest.get(k, 0), number(m[2]))
    for f in there:
        if (m := name.match(f)) and "/" not in f:
            c = chip(m[1])
            most = newest.get(c) or newest.get(c[:1], 0)
            if number(m[2]) <= most:
                best[m[1]] = max(best.get(m[1], (0, "")), (number(m[2]), f))
    picked = {f for _, f in best.values()}
    return picked | {p for s in best if (p := f"iwlwifi-{s}.pnvm") in there}


def newest_only(picked):
    """Of firmware-4.bin, firmware-5.bin… drivers use the last one."""
    groups = {}
    for f in picked:
        if m := re.match(r"(ath10k/.*/firmware-)(\d+)\.bin$", f):
            groups.setdefault(m[1], []).append((int(m[2]), f))
    return picked - {f for g in groups.values() for _, f in sorted(g)[:-1]}


picked, missing = set(), {}
for driver, asked in sorted(wanted.items()):
    if driver == "iwlwifi":
        picked |= intel(asked)
        continue
    for a in asked:
        # a comma means a board by its device tree name, such as raspberrypi,4
        found = {f for f in fnmatch.filter(there, a) if f.count("/") == a.count("/") and "," not in f}
        # rtw89 counts formats up: a missing -2 means there is still a -1
        if not found and (m := re.match(r"(rtw89/.*_fw)-(\d+)\.bin$", a)):
            older = [f"{m[1]}-{i}.bin" for i in range(int(m[2]) - 1, 0, -1)] + [f"{m[1]}.bin"]
            found = {next(f for f in older if f in there)}
        found = {f for f in found if not f.startswith(NOT_PCS) and not re.search(r"/(README|Notice\.txt|notice_)", f)}
        if not found and "*" not in a:
            missing.setdefault(driver, []).append(a)
        picked |= found
picked = newest_only(picked)

# ---- put it there ----
if os.path.exists(out):
    shutil.rmtree(out)
real, same = set(), {}
for f in sorted(picked):
    to = f
    while to in links:
        to = links[to]
    if to not in files:
        sys.exit(f"{f} leads to {to}, which linux-firmware does not have")
    # Intel ships one program under the name of every chip that it is for
    to = same.setdefault(hashlib.sha256(open(f"{source}/{to}", "rb").read()).digest(), to)
    real.add(to)
    if to != f:
        os.makedirs(os.path.dirname(f"{out}/{f}") or out, exist_ok=True)
        os.symlink(os.path.relpath(to, os.path.dirname(f) or ".") + ".xz", f"{out}/{f}.xz")


def pack(f):
    os.makedirs(os.path.dirname(f"{out}/{f}") or out, exist_ok=True)
    with open(f"{out}/{f}.xz", "wb") as o:
        # the check the kernel knows, and little memory to unpack
        subprocess.run(["xz", "-9e", "--check=crc32", "--lzma2=dict=1MiB", "-c", f"{source}/{f}"], stdout=o, check=True)


with ThreadPoolExecutor(os.cpu_count()) as pool:
    list(pool.map(pack, sorted(real)))

# ---- and its licences ----
os.makedirs(licences, exist_ok=True)
with open(f"{licences}/README.txt", "w") as o:
    print("Programs for Wi-Fi and Bluetooth cards, from linux-firmware, unchanged. They run\n"
          "on the card, not on the PC. Their makers allow passing them on, under these licences:\n", file=o)
    for f in sorted(real | picked):
        words = " ".join((licence_of.get(f) or "").split())
        if not words:
            sys.exit(f"{f} has no licence in WHENCE")
        print(f"{f}\n    {words}", file=o)
        for l in re.findall(r"(?:LICEN[CS]E|GPL|Apache)[\w.+-]*\w", words):
            for name in (l, l + ".txt"):
                if os.path.exists(p := f"{source}/LICENSES/{name}") or os.path.exists(p := f"{source}/{name}"):
                    shutil.copy(p, f"{licences}/{name.removesuffix('.txt')}.txt")
                    break

size = sum(os.path.getsize(f"{out}/{f}.xz") for f in real)
print(f"{len(real)} files, {size / 1e6:.1f} MB packed")
for d, m in missing.items():
    print(f"{d} also names, and nobody may hand out or nobody has: {' '.join(m)}")
