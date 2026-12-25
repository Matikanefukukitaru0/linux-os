#!/usr/bin/env python3
"""Regenerate userland/assets/keymaps/*.map from the host's xkeyboard-config.

Only needed when adding a layout; the results are committed. Each line is
    <evdev keycode> <plain> <shift> <altgr> <shift+altgr>
with values as hex code points, "-" for nothing, and a leading "d" for a dead
key given as its combining character.
"""
import re, subprocess, sys, pathlib

LAYOUTS = {
    "us": ("us", "", "English (US)"), "us-intl": ("us", "intl", "English (US, international)"),
    "gb": ("gb", "", "English (UK)"), "de": ("de", "", "Deutsch"), "fr": ("fr", "", "Français"),
    "es": ("es", "", "Español"), "latam": ("latam", "", "Español (Latinoamérica)"),
    "it": ("it", "", "Italiano"), "pt": ("pt", "", "Português"), "br": ("br", "", "Português (Brasil)"),
    "nl": ("nl", "", "Nederlands"), "be": ("be", "", "Belgisch / Belge"), "ch": ("ch", "", "Schweizerdeutsch"),
    "se": ("se", "", "Svenska"), "no": ("no", "", "Norsk"), "dk": ("dk", "", "Dansk"), "fi": ("fi", "", "Suomi"),
    "pl": ("pl", "", "Polski"), "cz": ("cz", "", "Čeština"), "sk": ("sk", "", "Slovenčina"),
    "hu": ("hu", "", "Magyar"), "ro": ("ro", "", "Română"), "hr": ("hr", "", "Hrvatski"),
    "tr": ("tr", "", "Türkçe"), "gr": ("gr", "", "Ελληνικά"), "ru": ("ru", "", "Русский"),
    "ua": ("ua", "", "Українська"), "bg": ("bg", "phonetic", "Български"), "jp": ("jp", "", "日本語 (英数)"),
    "dvorak": ("us", "dvorak", "Dvorak"), "colemak": ("us", "colemak", "Colemak"),
}
DEAD = {"dead_grave": 0x300, "dead_acute": 0x301, "dead_circumflex": 0x302, "dead_tilde": 0x303,
        "dead_macron": 0x304, "dead_breve": 0x306, "dead_abovedot": 0x307, "dead_diaeresis": 0x308,
        "dead_abovering": 0x30A, "dead_doubleacute": 0x30B, "dead_caron": 0x30C, "dead_cedilla": 0x327,
        "dead_ogonek": 0x328, "dead_belowdot": 0x323, "dead_perispomeni": 0x303, "dead_hook": 0x309,
        "dead_horn": 0x31B, "dead_stroke": 0x338}
WANT = [41] + list(range(2, 14)) + list(range(16, 28)) + list(range(30, 42)) + list(range(43, 54)) + [57, 86, 89, 124]

def keysym_table():
    t = {}
    for line in open("/usr/include/xkbcommon/xkbcommon-keysyms.h"):
        m = re.match(r"#define XKB_KEY_(\w+)\s+0x([0-9a-f]+)\s+/\*[<(]?\s*U\+([0-9A-F]+)", line)
        if m:
            t.setdefault(m[1], int(m[3], 16))
    return t

def value(sym, table):
    if sym in DEAD: return "d%x" % DEAD[sym]
    if re.fullmatch(r"U[0-9A-Fa-f]{4,6}", sym): return "%x" % int(sym[1:], 16)
    if re.fullmatch(r"[0-9]", sym): return "%x" % ord(sym)
    if sym in table: return "%x" % table[sym]
    return "-"

def main():
    out = pathlib.Path(__file__).resolve().parent.parent / "userland/assets/keymaps"
    table = keysym_table()
    index = []
    for name, (layout, variant, title) in LAYOUTS.items():
        text = subprocess.run(["xkbcli", "compile-keymap", "--layout", layout] + (["--variant", variant] if variant else []),
                              capture_output=True, text=True, check=True).stdout
        codes = {m[1]: int(m[2]) - 8 for m in re.finditer(r"<(\w+)>\s*=\s*(\d+);", text)}
        lines = []
        body = text[text.index("xkb_symbols"):]
        for m in re.finditer(r"key <(\w+)>\s*\{(.*?)\};", body, re.S):
            code = codes.get(m[1])
            if code not in WANT: continue
            groups = re.findall(r"\[([^\]]*)\]", re.sub(r"\w+\[Group\d\]", "", m[2]))
            syms = [s.strip() for s in groups[0].split(",")] if groups else []
            vals = [value(s, table) for s in syms[:4]]
            vals += ["-"] * (4 - len(vals))
            if vals != ["-"] * 4: lines.append((code, vals))
        lines.sort()
        (out / f"{name}.map").write_text("".join(f"{c} {' '.join(v)}\n" for c, v in lines))
        index.append(f"{name}\t{title}\n")
    (out / "index.tsv").write_text("".join(index))

main()
