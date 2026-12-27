"""Unpacks SBC, the way music and voices travel through the air, to hear in the
tests what headphones hear. Slow and straight from the specification, so that it
does not share a mistake with the one on the PC. Only the table of the filter
comes from there."""
import math, os, re

HERE = os.path.dirname(os.path.abspath(__file__))
with open(f"{HERE}/../../userland/crates/core/src/sbc.rs") as f:
    WINDOW = [float(x) for x in re.search(r"WINDOW8[^=]*= \[(.*?)\]", f.read(), re.S)[1].replace("\n", " ").split(",") if x.strip()]
OFFSETS = [[-2, 0, 0, 0, 0, 0, 0, 1], [-3, 0, 0, 0, 0, 0, 1, 2], [-4, 0, 0, 0, 0, 0, 1, 2], [-4, 0, 0, 0, 0, 0, 1, 2]]
COS = [[math.cos((i + 0.5) * (k + 4) * math.pi / 8) for i in range(8)] for k in range(16)]


def allot(scales, loudness, rate, pool):
    """How many bits each value gets. Pairs of (channel, band) share `pool`."""
    need = {}
    for (c, b), s in scales.items():
        n = s if not loudness else -5 if s == 0 else s - OFFSETS[rate][b]
        need[c, b] = n // 2 if loudness and s and n > 0 else n
    count, part, level = 0, 0, max(need.values()) + 1
    while True:
        level -= 1
        count += part
        part = sum(1 if level + 1 < n < level + 16 else 2 if n == level + 1 else 0 for n in need.values())
        if count + part >= pool:
            break
    if count + part == pool:
        count, level = count + part, level - 1
    bits = {k: 0 if n < level + 2 else min(n - level, 16) for k, n in need.items()}
    for k in bits:
        if count < pool:
            if 2 <= bits[k] < 16:
                bits[k], count = bits[k] + 1, count + 1
            elif need[k] == level + 1 and pool > count + 1:
                bits[k], count = 2, count + 2
    for k in bits:
        if count < pool and bits[k] < 16:
            bits[k], count = bits[k] + 1, count + 1
    return bits


def unpack(d):
    """(samples of the left ear, how many of them make a second, bytes that did not make sense)"""
    out, rate, bad, at, v = [], 0, 0, 0, [0.0] * 160
    while at + 4 <= len(d):
        if d[at] == 0x9C and d[at + 1] & 1:
            h = d[at + 1]
            freq, blocks, mode, loud, pool = h >> 6, 4 * (1 + (h >> 4 & 3)), h >> 2 & 3, not h & 2, d[at + 2]
        elif d[at] == 0xAD:  # as voices travel
            freq, blocks, mode, loud, pool = 0, 15, 0, True, 26
        else:
            at, bad = at + 1, bad + 1
            continue
        rate, chans, shared = [16000, 32000, 44100, 48000][freq], 1 if mode == 0 else 2, mode >= 2
        size = 4 + 4 * chans + -(-(blocks * pool * (1 if shared else chans) + 8 * (mode == 3)) // 8)
        if at + size > len(d):
            break
        n, left = int.from_bytes(d[at + 4:at + size], "big"), 8 * (size - 4)
        at += size

        def take(bits):
            nonlocal left
            left -= bits
            return n >> left & (1 << bits) - 1

        joined = [take(1) for _ in range(8)] if mode == 3 else [0] * 8
        flat = [(c, b, take(4)) for c in range(chans) for b in range(8)]
        scales = {(c, b): s for c, b, s in flat}
        order = [(c, b) for b in range(8) for c in range(chans)]
        if shared:
            bits = allot({k: scales[k] for k in order}, loud, freq, pool)
        else:
            bits = {}
            for c in range(chans):
                bits |= allot({(c, b): scales[c, b] for b in range(8)}, loud, freq, pool)
        for _ in range(blocks):
            s = {}
            for c in range(chans):
                for b in range(8):
                    w = bits[c, b]
                    s[c, b] = (2 << scales[c, b]) * ((2 * take(w) + 1) / ((1 << w) - 1) - 1) if w else 0.0
            band = [s[0, b] + s[1, b] if joined[b] else s[0, b] for b in range(8)]
            v = [sum(x * y for x, y in zip(row, band)) for row in COS] + v[:144]
            u = [v[32 * i + j + (24 if k else 0)] for i in range(5) for k in (0, 1) for j in range(8)]
            out += [-8 * sum(u[j + 8 * i] * WINDOW[j + 8 * i] for i in range(10)) for j in range(8)]
    return out, rate, bad


def about(samples, rate):
    """(tone in Hz, strength, longest hole in ms), without the beginning and the end."""
    p = samples[rate // 20:-rate // 20]
    ups = [i for i in range(1, len(p)) if p[i - 1] < 0 <= p[i]]
    if len(ups) < 2:
        return 0, max(map(abs, p), default=0) / 32768, 0
    loud = [i for i, x in enumerate(p) if abs(x) > 100]
    return (len(ups) - 1) / (ups[-1] - ups[0]) * rate, max(map(abs, p)) / 32768, max(b - a for a, b in zip(loud, loud[1:])) / rate * 1000


def voice(d):
    """Takes the counters off that go around a voice. (the rest, how many were out of order)"""
    out, last, wrong, at = bytearray(), None, 0, 0
    while at + 60 <= len(d):
        n = {0x08: 0, 0x38: 1, 0xC8: 2, 0xF8: 3}.get(d[at + 1])
        if d[at] != 1 or n is None or d[at + 2] != 0xAD:
            at, wrong = at + 1, wrong + 1
            continue
        wrong += last is not None and n != (last + 1) % 4
        last, at, out = n, at + 60, out + d[at + 2:at + 59]
    return bytes(out), wrong
