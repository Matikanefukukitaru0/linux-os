#!/usr/bin/env python3
"""Tests Candor as a whole, on PCs inside QEMU. Build with a root shell first:

    CANDOR_CMDLINE="console=ttyS0 candor.serial" ./build.sh userland image iso
    tests/run.py                 all tests, two at a time
    tests/run.py stick nap       only these
    tests/run.py -j1 --keep DIR  one at a time, screenshots kept in DIR

Each test runs in a process of its own and takes about a minute at most, even
without hardware help. Needs qemu-system-x86, ovmf, dosfstools, exfatprogs,
mtools and e2fsprogs."""
import json, os, re, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from vm import OUT, VM

ISO = os.environ.get("ISO", f"{OUT}/candor.iso")
SHOTS = os.environ.get("SHOTS")
WORK = os.environ.get("WORK", "")
TESTS = {}


def test(f):
    TESTS[f.__name__] = f
    return f


def shot(v, name):
    if SHOTS:
        v.shot(f"{SHOTS}/{name}.png")


def host(*cmd):
    return subprocess.run(cmd, capture_output=True, text=True, check=False).stdout


def stick(name, kind="vfat", mb=200):
    f = f"{WORK}/{name}.img"
    with open(f, "wb") as d:
        d.truncate(mb << 20)
    subprocess.run([f"mkfs.{kind}", "-n" if kind == "vfat" else "-L", "HOLIDAY", f], check=True, stdout=subprocess.DEVNULL)
    return f


def plug(v, name, f):
    v.plug(name, f)
    v.until("mount | grep media/", "/media/HOLIDAY")
    wait(lambda: v.state()["drives"], 5)


def wait(f, seconds):
    end = time.time() + seconds
    while True:
        r = f()
        if r or time.time() > end:
            return r
        time.sleep(0.1)


def drive(v):
    return v.state()["drives"][0]["state"]


def settings(v, **s):
    v.sh(f"cat > /home/you/.config/candor/settings.json <<X\n{json.dumps(s)}\nX\nchown -R 1000:1000 /home/you/.config")
    time.sleep(2.2)


def start(**k):
    v = VM(iso=ISO, **k)
    v.boot(100)
    time.sleep(1)
    return v


# ---- starting ----

@test
def small_and_quiet():
    """Starts on a PC with 256 MB, and leaves the processor alone when idle."""
    with start(memory=256) as v:
        shot(v, "desktop")
        used = int(v.sh("free -m").split("\n")[1].split()[2])
        print(f"{used} MB of memory in use at the desktop")
        assert used < 80
        cpu = lambda: sum(int(x) for x in re.findall(r"usage_usec (\d+)", v.sh("cat /sys/fs/cgroup/desktop/cpu.stat /sys/fs/cgroup/steward/cpu.stat")))
        time.sleep(4)
        a, t = cpu(), time.time()
        time.sleep(8)
        share = (cpu() - a) / 1e6 / (time.time() - t)
        print(f"{share:.1%} of one (emulated) core while idle")
        assert share < 0.05
        assert "All good" in v.sh("why")
        assert "[drm]" not in v.sh("cat /run/log/*.log")


def install(uefi):
    d = f"{WORK}/disk.img"
    with open(d, "wb") as f:
        f.truncate(4 << 30)
    vf = None
    if uefi:
        vf = f"{WORK}/vars.fd"
        with open("/usr/share/OVMF/OVMF_VARS_4M.fd", "rb") as a, open(vf, "wb") as b:
            b.write(a.read())
    with start(memory=1024, uefi=uefi, vars_file=vf, disks=[d], usb_iso=uefi) as v:
        v.sh('echo "bring me along" > /home/you/Documents/note.txt; chown 1000:1000 /home/you/Documents/note.txt')
        v.open("install")
        shot(v, "install")
        v.click(845, 525)
        time.sleep(0.4)
        v.click(830, 525)  # must not work before the box is ticked
        assert "install-worker" not in v.sh("ps -o args")
        v.click(365, 319)
        shot(v, "install-sure")
        v.click(830, 525)
        time.sleep(1)
        assert wait(lambda: "install-worker" not in v.sh("ps -o args"), 30)
        time.sleep(0.5)
        shot(v, "install-done")
    assert "Candor files" in host("sfdisk", "-l", "-o", "Name", d)
    with VM(memory=512, uefi=uefi, vars_file=vf, disks=[d]) as v:
        print(f"desktop {v.boot(100):.0f} s after switching on, from the new disk")
        assert v.sh("cat /home/you/Documents/note.txt") == "bring me along"
        assert "ext4" in v.sh("mount | grep /home")
    return d


@test
def installs_bios():
    """Installs from a disc on an old PC, and starts from the disk."""
    d = install(False)
    # That PC was switched off by pulling the plug. The next start must say so.
    with VM(memory=512, disks=[d]) as v:
        v.boot(60)
        time.sleep(1)
        shot(v, "power-cut")
        diary = v.sh("why diary")
        assert "went off without warning" in diary and "checked and is fine" in diary, diary


@test
def installs_uefi():
    """Installs from a stick on a new PC, and starts from the disk."""
    install(True)


@test
def drafts_and_goodbyes():
    """Shutting down is quick and clean, and unsaved writing survives it."""
    d = install(False)
    with VM(memory=512, disks=[d]) as v:
        v.boot(60)
        v.open("notepad")
        v.type("unsaved words")
        v.click(27, 745)
        time.sleep(0.8)
        v.click(92, 681)
        t = time.time()
        assert wait(lambda: v.p.poll() is not None, 20), "it stays on"
        print(f"off after {time.time() - t:.1f} s")
    with open(d, "rb") as f:
        f.seek(1052672 * 512 + 1024 + 58)
        assert f.read(2) == b"\1\0", "the disk was not closed properly"
    with VM(memory=512, disks=[d]) as v:
        v.boot(60)
        assert "without warning" not in v.sh("why diary | tail -n 4")
        v.open("notepad")
        shot(v, "draft")
        assert "unsaved words" in v.sh("cat /home/you/.local/state/candor/drafts/*; echo")


@test
def everyday():
    """Draws, saves, plays, and types on another keyboard layout."""
    with start() as v:
        v.open("paint")
        v.keys("meta_l", "up")
        v.move(400, 300)
        v.button(True)
        for i in range(12):
            v.move(400 + i * 25, 300 + i % 4 * 30)
        v.button(False)
        v.keys("ctrl", "s")
        time.sleep(0.6)
        v.keys("ret")
        assert wait(lambda: "PNG" in v.sh("head -c 4 /home/you/Pictures/Drawing.png; echo"), 5)
        v.open("mines")
        v.keys("meta_l", "up")
        time.sleep(0.6)
        v.click(680, 384)
        shot(v, "mines")
        settings(v, layouts=["de", "us"])
        v.open("notepad")
        v.type("zy")
        v.keys("minus")
        v.keys("meta_l", "spc")
        time.sleep(0.3)
        v.type("zy")
        time.sleep(1.5)
        shot(v, "layouts")
        text = v.sh("cat /home/you/.local/state/candor/drafts/*; echo")
        assert "yzßzy" in text, text


@test
def sleeps():
    """Goes to sleep from the Start menu, and carries on where it was."""
    # with message interrupts, QEMU's USB 3 controller does not answer after sleep
    with start(usb="nec-usb-xhci,msi=off,msix=off") as v:
        v.open("notepad")
        v.type("before")
        v.keys("meta_l")
        time.sleep(0.6)
        v.click(75, 600)
        assert wait(lambda: v.q("query-status")["status"] == "suspended", 10), "it does not go to sleep"
        time.sleep(1)
        v.q("system_wakeup")
        time.sleep(4)
        v.type("after")
        time.sleep(1.5)
        shot(v, "awake")
        text = v.sh("cat /home/you/.local/state/candor/drafts/*; echo", 10)
        assert "beforeafter" in text, text


# ---- sticks ----

def changes(kind):
    f = stick("stick", kind)
    fsck = lambda: subprocess.run([f"fsck.{kind}", "-n", f], capture_output=True, text=True)
    with start() as v:
        plug(v, "s", f)
        for c in ('echo hi > "$M/a.txt"', 'mkdir "$M/dir"', 'rm "$M/a.txt"', 'head -c 30000000 /dev/zero > "$M/big"', 'mv "$M/big" "$M/dir/"'):
            v.sh(f"M=/media/HOLIDAY; {c}")
            time.sleep(0.6)
            assert wait(lambda: drive(v) == "Safe", 8), f"never safe after {c}"
            r = fsck()
            assert r.returncode == 0, f"{c}: {r.stdout}"
        v.pull("s")
        time.sleep(1.5)
        assert fsck().returncode == 0
        assert "too soon" not in v.sh("why diary")
        assert v.sh("ls /media") == ""


@test
def stick_fat():
    """After every kind of change a stick is soon safe, and then really is."""
    changes("vfat")


@test
def stick_exfat():
    """The same for the filesystem of larger sticks."""
    changes("exfat")


@test
def stick_pulled():
    """Pulled out in the middle of a copy, it says which file is incomplete."""
    f = stick("stick")
    with start() as v:
        plug(v, "s", f)
        v.sh("head -c 60000000 /dev/zero > /tmp/film.mp4")
        v.sh("cp /tmp/film.mp4 /media/HOLIDAY/ 2>/dev/null &")
        assert wait(lambda: drive(v) != "Safe", 2), "it never said that it was busy"
        shot(v, "stick-busy")
        v.pull("s")
        time.sleep(1.5)
        shot(v, "stick-pulled")
        diary = v.sh("why diary")
        assert "HOLIDAY was pulled out too soon" in diary and "“film.mp4” had not been written" in diary, diary


@test
def keyboards():
    """However late or often a keyboard is plugged in, it works at once."""
    began = 0
    for early in (0, 0.5, 0.25):
        # around the moment at which the system starts to look for devices
        with VM(iso=ISO, memory=512, keyboard=False) as v:
            if began:
                time.sleep(max(0, v.began + began - early - time.time()))
            else:
                v.wait_for("candor#", 60)
                began = time.time() - v.began
                v.ser.sendall(b"\n")  # so that it says that again
            v.q("device_add", driver="usb-kbd", bus="usb.0", id="k")
            v.boot(60)
            time.sleep(1)
            v.keys("meta_l", "e")
            assert wait(lambda: v.app("files"), 4), "the keyboard is dead"
            for pause in (0, 0.02, 0.1, 0.3):
                v.q("device_del", id="k")
                time.sleep(pause)
                v.q("device_add", driver="usb-kbd", bus="usb.0", id="k")
            time.sleep(1.5)
            v.keys("meta_l", "up")
            v.keys("alt", "f4")
            assert wait(lambda: not v.app("files"), 4), "the keyboard is dead after plugging it in again"


@test
def stick_honest_copy():
    """When Files says a copy is done, pulling the stick at once loses nothing."""
    f = stick("stick")
    with start() as v:
        v.sh("cd /home/you/Pictures; head -c 40000000 /dev/urandom > film.mp4; chown 1000:1000 film.mp4")
        want = v.sh("md5sum < /home/you/Pictures/film.mp4").split()[0]
        plug(v, "s", f)
        v.open("files", "/home/you/Pictures")
        v.keys("meta_l", "left")
        v.open("files", "/media/HOLIDAY")
        v.keys("meta_l", "right")
        v.click(300, 200)
        v.keys("ctrl", "a")
        v.keys("ctrl", "c")
        v.click(1000, 400)
        v.keys("ctrl", "v")
        shot(v, "copy")
        # the green strip that says that the stick has confirmed everything
        assert wait(lambda: v.pixel(1340, 706) == 0xDDF3E7, 25), "it never said that it was done"
        v.pull("s")
        shot(v, "copied")
        out = f"{WORK}/film"
        subprocess.run(["mcopy", "-n", "-i", f, "::film.mp4", out], check=True)
        assert host("md5sum", out).split()[0] == want


# ---- memory and processor ----

@test
def nap():
    """Apps that together need more memory than there is all stay alive."""
    with start(memory=1024) as v:
        for _ in range(2):
            v.open("troublemaker", "memory", "330")
            time.sleep(4)
        v.open("notepad")
        v.keys("meta_l", "up")
        time.sleep(6)
        v.open("troublemaker", "memory", "330")
        time.sleep(9)
        shot(v, "nap")
        s = v.state()
        for a in s["apps"]:
            print(f"{a['id']}: {a['run']}, {a['memory'] >> 20} MB and {a['packed'] >> 20} MB packed away")
        assert [a["run"] for a in s["apps"]].count("Napping") >= 1 and len(s["apps"]) == 4
        assert all(a["run"] != "Held" for a in s["apps"])
        first = next(a for a in s["apps"] if a["run"] == "Napping")["id"]
        v.click(300, 745) if first.endswith("-1") else v.click(490, 745)
        time.sleep(1)
        assert next(a for a in v.state()["apps"] if a["id"] == first)["run"] == "Running", "a click did not wake it"
        assert "ut of memory" not in v.sh("dmesg")


@test
def memory_hog():
    """An app that eats all memory is put on hold, and the PC never freezes."""
    with start(memory=768) as v:
        for a in ("notepad", "paint", "files"):
            v.open(a)
        v.sh("open troublemaker memory")
        slowest = 0
        for _ in range(60):
            t = time.time()
            v.sh("echo")
            slowest = max(slowest, time.time() - t)
            time.sleep(0.2)
        print(f"slowest answer: {slowest:.2f} s")
        assert slowest < 1
        s = v.state()
        assert v.app("troublemaker")["run"] == "Held", s
        assert len(s["apps"]) == 4 and "ut of memory" not in v.sh("dmesg")
        v.keys("meta_l", "w")
        time.sleep(0.6)
        shot(v, "hold")
        why = v.sh("why")
        assert "Troublemaker was using up all your memory" in why and "No single app" not in why, why


@test
def focus():
    """The app in front gets the processor, unless that is switched off."""
    with start() as v:
        for _ in range(3):
            v.open("troublemaker", "cpu")

        def shares():
            use = lambda: [int(x) for x in re.findall(r"usage_usec (\d+)", v.sh("cat /sys/fs/cgroup/apps/*-*/cpu.stat"))]
            a = use()
            time.sleep(4)
            d = [y - x for x, y in zip(a, use())]
            return [x / sum(d) for x in d]

        on = shares()
        why = v.sh("why")
        assert "Troublemaker is working hard" in why, why
        settings(v, focus_boost=False)
        off = shares()
        print("on: ", ", ".join(f"{x:.0%}" for x in on), " off:", ", ".join(f"{x:.0%}" for x in off))
        assert on[2] > 0.55 and max(off) < 0.42


# ---- mistakes in apps ----

@test
def hangs_and_crashes():
    """Says why an app does not answer, or what happened when it is gone."""
    with start() as v:
        for y, words in ((329, "going round in circles"), (417, "waiting for something")):
            v.open("troublemaker")
            place(v)
            v.click(599, y - 8)
            time.sleep(0.5)
            v.click(200, 300)
            assert wait(lambda: words in v.sh("why"), 12), v.sh("why")
            shot(v, "hang")
            v.sh("for g in /sys/fs/cgroup/apps/*-*; do echo 1 > $g/cgroup.kill; done")
            time.sleep(2)
        v.open("troublemaker")
        place(v)
        v.click(599, 497)
        time.sleep(1.5)
        shot(v, "crash")
        assert "memory that does not belong to it" in v.sh("why diary")


def place(v):
    """Snap the window in front to the left, so that its place is known."""
    v.keys("meta_l", "left")
    time.sleep(1.2)


def main():
    args = sys.argv[1:]
    if args[:1] == ["--one"]:
        TESTS[args[1]]()
        return
    jobs, keep, names = 2, None, []
    while args:
        a = args.pop(0)
        if a.startswith("-j"):
            jobs = int(a[2:] or args.pop(0))
        elif a == "--keep":
            keep = os.path.abspath(args.pop(0))
            os.makedirs(keep, exist_ok=True)
        else:
            names += [t for t in TESTS if a in t] or sys.exit(f"there is no test called {a}")
    todo, running, bad = names or list(TESTS), [], 0
    while todo or running:
        while todo and len(running) < jobs:
            n = todo.pop(0)
            work = tempfile.TemporaryDirectory(prefix="candor-test-")
            log = open(f"{work.name}/log", "w+")
            env = dict(os.environ, WORK=work.name, **({"SHOTS": keep} if keep else {}))
            running.append((n, work, log, time.time(), subprocess.Popen([sys.executable, __file__, "--one", n], stdout=log, stderr=log, env=env)))
        time.sleep(0.2)
        for r in running[:]:
            n, work, log, t, p = r
            if p.poll() is None and time.time() - t < 240:
                continue
            p.kill()
            log.seek(0)
            text = log.read().strip()
            ok = p.poll() == 0
            bad += not ok
            print(f"{'ok    ' if ok else 'FAILED'} {n} ({time.time() - t:.0f} s): {TESTS[n].__doc__}")
            print("".join(f"         {l}\n" for l in (text.split("\n") if ok else text.split("\n")[-60:]) if l), end="", flush=True)
            log.close()
            work.cleanup()
            running.remove(r)
    sys.exit(bad and f"{bad} failed")


main()
