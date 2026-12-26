"""Which shared libraries do programs want from the system?

    python3 -I tools/library-survey.py FOLDER RESULT.json

FOLDER holds one folder per program, with what its download contains. This is
how the list in tools/libraries.sh came about: what several of 19 popular
programs want is in Candor.
"""
import collections, json, os, re, subprocess, sys, struct
top = sys.argv[1]
def dyn(p):
    try:
        with open(p, "rb") as f:
            if f.read(4) != b"\x7fELF": return None
        o = subprocess.run(["readelf", "-hdlV", "-W", p], capture_output=True, text=True, errors="replace").stdout
    except OSError: return None
    return dict(need=re.findall(r"\(NEEDED\).*\[(.*?)\]", o), so=(re.findall(r"\(SONAME\).*\[(.*?)\]", o) or [None])[0],
        interp="interpreter" in o, bits=32 if "ELF32" in o else 64, x86="X86-64" in o or "80386" in o,
        vers=set(re.findall(r"Name: (GLIBC(?:XX)?_[0-9.]+)", o)))
res = {}
for app in sorted(os.listdir(top)):
    files, own = {}, set()
    for d, _, fs in os.walk(os.path.join(top, app)):
        for f in fs:
            p = os.path.join(d, f)
            own.add(f)
            if os.path.islink(p) or not os.path.isfile(p): continue
            e = dyn(p)
            if e and e["x86"]: files[p] = e; own.add(e["so"])
    want, prog = collections.Counter(), collections.Counter()
    v = set()
    for p, e in files.items():
        v |= e["vers"]
        for n in e["need"]:
            if n not in own:
                want[n] += 1
                if e["interp"]: prog[n] += 1
    top_v = lambda k: max((x for x in v if x.startswith(k)), key=lambda x: [int(y) for y in x.split("_")[1].split(".")], default="")
    res[app] = dict(elf=len(files), wants=sorted(want), by_programs=sorted(prog), glibc=top_v("GLIBC_"), cxx=top_v("GLIBCXX_"), bits=sorted({e["bits"] for e in files.values()}))
json.dump(res, open(sys.argv[2], "w"), indent=1)
tally = collections.defaultdict(list)
for a, r in res.items():
    print(f"{a:12} {r['elf']:4} files  {r['glibc']:11} {r['cxx']:16} {len(r['wants'])} from the system")
    for n in r["wants"]: tally[n].append(a)
print()
for n, a in sorted(tally.items(), key=lambda x: (-len(x[1]), x[0])): print(f"{len(a):3} {n:34} {' '.join(a)}"[:230])
