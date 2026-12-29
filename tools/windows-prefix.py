#!/usr/bin/env python3
"""Turns a freshly made Windows folder of Wine's into one to copy from.

  windows-prefix.py WINE PREFIX TIME

WINE is where Wine was installed to, PREFIX the folder that it has set up. Wine fills
C:\\windows with copies of its own files, several hundred megabytes of them. They are only
looked at by programs that want to know a version, or take a picture out of one; what runs
is always the original. For exactly that, Wine knows placeholders. So every copy becomes
one: with the descriptions and pictures of the original, and none of its code.

TIME is when Wine should believe that the folder was brought up to date.
"""
import os
import struct
import sys

BUILTIN = b"Wine builtin DLL"
PLACEHOLDER = b"Wine placeholder DLL"
ALIGN = 0x200


def own_name(data):
    """What the file says that it is called, or nothing."""
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    count, optional = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    sections = [struct.unpack_from("<IIII", data, pe + 24 + optional + 40 * n + 8) for n in range(count)]

    def at(va):
        return next((va - start + there for size, start, length, there in sections if start <= va < start + length), None)

    exports = at(struct.unpack_from("<I", data, pe + 24 + (112 if optional >= 0xF0 else 96))[0])
    name = exports and at(struct.unpack_from("<I", data, exports + 12)[0])
    return data[name:data.index(b"\0", name)] if name else b""


def placeholder(data, name=b""):
    """The same file with nothing in it but its headers and its resources, and a name."""
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    count, optional = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    table = pe + 24 + optional
    size = (table + 40 * count + ALIGN - 1) // ALIGN * ALIGN
    head = bytearray(data[:table + 40 * count].ljust(size, b"\0"))
    head[64:96] = PLACEHOLDER.ljust(32, b"\0")
    struct.pack_into("<I", head, pe + 24 + 60, size)  # how large the headers are
    body = b""
    directories = pe + 24 + (112 if struct.unpack_from("<H", data, pe + 24)[0] == 0x20B else 96)
    for n in range(count):
        at = table + 40 * n
        length, start = struct.unpack_from("<II", data, at + 16)
        if data[at:at + 8].rstrip(b"\0") == b".rsrc" and length:
            struct.pack_into("<II", head, at + 16, length, size + len(body))
            body += data[start:start + length]
        elif name:
            # a list of what it offers, with nothing on it
            va = struct.unpack_from("<I", data, at + 12)[0]
            offers = struct.pack("<10I", 0, 0, 0, va + 40, 1, 0, 0, 0, 0, 0) + name + b"\0"
            struct.pack_into("<II", head, directories, va, len(offers))
            offers = offers.ljust(ALIGN, b"\0")
            struct.pack_into("<II", head, at + 16, len(offers), size + len(body))
            body += offers
            name = b""
        else:
            struct.pack_into("<II", head, at + 16, 0, 0)
    # signatures and lists of debugging files lead to places that are gone now
    for n in (4, 6):
        struct.pack_into("<II", head, directories + 8 * n, 0, 0)
    return bytes(head) + body


def main(wine, prefix, time):
    before = after = 0
    for folder, _, files in os.walk(prefix):
        for file in files:
            path = os.path.join(folder, file)
            if os.path.islink(path):
                continue
            with open(path, "rb") as f:
                data = f.read()
            before += len(data)
            if data[:2] == b"MZ" and data[64:64 + len(BUILTIN)] == BUILTIN:
                # A few go by another name than the original, such as a newer comctl32.dll.
                # Then what it calls itself is the only thing that leads there.
                name = own_name(data).decode()
                originals = os.path.join(wine, "lib/wine", "x86_64-windows" if data[:0x200].find(b"PE\0\0\x64\x86") > 0 else "i386-windows")
                other = name.lower() != file.lower() and os.path.isfile(os.path.join(originals, name))
                data = placeholder(data, name.encode() if other else b"")
                with open(path, "wb") as f:
                    f.write(data)
            after += len(data)
    with open(os.path.join(prefix, ".update-timestamp"), "w") as f:
        f.write(f"{time}\n")

    # Wine makes up a number for each PC, when a program first asks for one. It would not
    # say much if all had the same.
    registry = os.path.join(prefix, "system.reg")
    with open(registry, encoding="latin-1", newline="") as f:
        lines = f.read().split("\n")
    with open(registry, "w", encoding="latin-1", newline="") as f:
        f.write("\n".join(l for l in lines if not l.startswith('"MachineGuid"=')))

    # Candor puts the placeholders of a newer Wine in place itself. All that is left to
    # do for Wine's own setup is what it writes into the registry.
    inf = os.path.join(wine, "share/wine/wine.inf")
    with open(inf, encoding="utf-8") as f:
        lines = f.read().split("\n")
    with open(inf, "w", encoding="utf-8") as f:
        f.write("\n".join(l for l in lines if not l.startswith("WineFakeDlls=")))
    print(f"C:\\windows: {before >> 20} MB before, {after >> 20} MB now")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], int(sys.argv[3]))
