#!/usr/bin/env python3
"""Tests Candor as a whole, on PCs inside QEMU. Build with a root shell first:

    CANDOR_CMDLINE="console=ttyS0 candor.serial" ./build.sh userland image iso
    ./build.sh testtools         an access point for the Wi-Fi tests, and the air between Bluetooth devices
    tests/run.py                 all tests, two at a time
    tests/run.py stick nap       only these
    tests/run.py -j1 --keep DIR  one at a time, screenshots kept in DIR

Each test runs in a process of its own and takes about a minute at most, even
without hardware help. Needs qemu-system-x86, qemu-system-gui,
qemu-system-modules-opengl, xvfb, imagemagick, gcc-mingw-w64, ovmf, dosfstools, exfatprogs, mtools,
e2fsprogs and python3-cryptography."""
import array, glob, json, math, os, re, shutil, struct, subprocess, sys, tempfile, time, wave, zipfile, zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import versions
from github import GitHub
from mozilla import VERSION, Mozilla
from vm import OUT, TOP, VM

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
        v.sh("""umask 077; echo '{"networks":[{"id":"486f6d65","lock":"Password","password":"correct horse"}]}' > /data/wifi.json""")
        # as if headphones had been paired while trying it
        v.sh("umask 077; mkdir -p /data/lib/bluetooth/00:11/22:33; echo '[LinkKey]' > /data/lib/bluetooth/00:11/22:33/info; chown -R 902:902 /data/lib/bluetooth; chmod 755 /data/lib")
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
        assert "correct horse" in v.sh("cat /data/wifi.json") and v.sh("stat -c '%a %u' /data/wifi.json") == "600 0"
        assert "LinkKey" in v.sh("cat /data/lib/bluetooth/*/*/info")
        assert v.sh("stat -c '%a %u' /data/lib /data/lib/bluetooth /data/lib/bluetooth/*/*/info").split("\n") == ["755 0", "700 902", "600 902"]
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


# ---- programs from elsewhere ----

HELLO = """
#include <stdio.h>
int main() { FILE *f = fopen("ran.txt", "a"); fputs("yes\\n", f); fclose(f); puts("Hello from a program!"); return 0; }
"""
CRASH = """
#include <stdio.h>
int main() { puts("so far so good"); fflush(stdout); return *(volatile int *)0; }
"""
SMALL = """
__asm__(".globl _start\\n_start: mov $4,%eax; mov $1,%ebx; mov $m,%ecx; mov $14,%edx; int $0x80; mov $1,%eax; mov $3,%ebx; int $0x80; .data; m: .ascii \\"32 bits only\\\\r\\\\n\\"");
"""


def programs(d):
    """Puts programs of several kinds in a folder."""
    musl = f"{OUT}/tools/musl/bin/musl-gcc"
    for name, source, cc in [("hello", HELLO, [musl]), ("crash", CRASH, [musl]), ("small", SMALL, ["gcc", "-m32", "-nostdlib"])]:
        with open(f"{WORK}/{name}.c", "w") as f:
            f.write(source)
        subprocess.run([*cc, "-static", "-o", f"{d}/{name}", f"{WORK}/{name}.c"], check=True)
    with open(f"{d}/ask.sh", "w") as f:
        f.write("#!/usr/bin/env sh\nprintf 'Your name? '; read n; echo \"hi $n\" > answer.txt; exit 3\n")
    with open(f"{d}/deploy", "w") as f:
        f.write("#!/bin/bash\na=(from bash); echo ${a[@]} ${#a[@]}\n")
    with open(f"{d}/thing.py", "w") as f:
        f.write("#!/usr/bin/env python3\nprint(1)\n")
    with open(f"{d}/hello-arm", "wb") as f, open(f"{d}/hello", "rb") as h:
        b = bytearray(h.read())
        b[18] = 0xB7
        f.write(b)
    with open(f"{d}/setup.exe", "wb") as f:
        f.write(b"MZ" + bytes(58) + b"\x40\0\0\0PE\0\0\x64\x86" + bytes(900))


@test
def programs_run():
    """Double-clicking a program runs it, or says why it cannot run."""
    d = f"{WORK}/programs"
    os.mkdir(d)
    programs(d)
    f = stick("stick")
    subprocess.run(["mcopy", "-i", f, *glob.glob(f"{d}/*"), "::"], check=True)
    home = "/home/you/Downloads"
    with start() as v:
        running = lambda name: wait(lambda: any(a["name"] == name and a["open"] for a in v.state()["apps"]), 8)
        gone = lambda name: wait(lambda: name not in [a["name"] for a in v.state()["apps"]], 5)

        # on the desktop, its icon is grey only until it is copied to the end
        new = "/home/you/Desktop/copied"
        v.sh(f"(head -c 300000 /bin/busybox; sleep 2; tail -c +300001 /bin/busybox) > {new}")
        assert wait(lambda: v.pixel(40, 440) == 0x2B8A9E, 5), "its icon is still grey"
        v.sh(f"rm {new}")

        # from a stick, with the mouse: it asks first
        plug(v, "s", f)
        v.open("files", "/media/HOLIDAY")
        shot(v, "programs-files")
        v.type("hello")
        v.keys("ret")
        assert running("hello"), "nothing happens"
        time.sleep(1.2)
        shot(v, "programs-ask")
        assert "ran.txt" not in v.sh("ls /media/HOLIDAY"), "it ran without asking"
        v.keys("ret")
        assert wait(lambda: "yes" in v.sh("cat /media/HOLIDAY/ran.txt 2>&1"), 8), "it did not run"
        time.sleep(1)
        shot(v, "programs-ran")
        v.keys("esc")
        assert gone("hello")

        # from our own disk: it asks once
        v.sh(f"cp /media/HOLIDAY/* {home}/; cp /bin/candor {home}/calculator; rm {home}/ran.txt; chmod 644 {home}/*; chown 1000:1000 {home}/*")
        for time_ in (1, 2):
            v.sh(f"open {home}/hello")
            assert running("hello")
            time.sleep(1.2)
            if time_ == 1:
                v.keys("ret")
            assert wait(lambda: v.sh(f"grep -c yes {home}/ran.txt") == str(time_), 8), f"time {time_}"
            time.sleep(0.5)
            v.keys("esc")
            assert gone("hello")
        v.sh(f"echo >> {home}/hello; open {home}/hello")
        time.sleep(2)
        assert v.sh(f"grep -c yes {home}/ran.txt") == "2", "it was changed, and ran without asking"
        v.keys("esc")

        def go(name, folder=home):
            v.sh(f"open {folder}/{name}")
            assert running(name), name
            time.sleep(1.2)
            v.keys("ret")
            time.sleep(1.5)
        go("ask.sh")
        v.type("Ann")
        v.keys("ret")
        assert wait(lambda: v.sh(f"cat {home}/answer.txt") == "hi Ann", 5)
        time.sleep(0.5)
        shot(v, "programs-script")
        v.keys("esc")
        go("small")
        shot(v, "programs-small")
        v.keys("esc")
        go("crash")
        shot(v, "programs-crash")
        v.keys("esc")

        # one with a window of its own, and no other window from us beside it
        go("calculator")
        time.sleep(1)
        shot(v, "programs-window")
        app = next(a for a in v.state()["apps"] if a["name"] == "calculator")
        assert app["front"], app
        v.sh("kill -ABRT $(pidof calculator)")
        assert wait(lambda: "calculator stopped working" in v.sh("why diary"), 8), v.sh("why diary")
        v.sh(f"open {home}/calculator")
        assert running("calculator")
        time.sleep(2)

        # the steward restarts while one runs from the stick: nobody notices
        go("ask.sh", "/media/HOLIDAY")
        v.sh("pkill -f 'candor steward'")
        v.until("why --json", '"name":"ask.sh"', 15)
        assert "calculator" in [a["name"] for a in v.state()["apps"]], "the steward forgot its name"
        assert wait(lambda: "HOLIDAY" in v.sh("why --json"), 15), "the steward forgot the stick"
        v.type("Bob")
        v.keys("ret")
        assert wait(lambda: v.sh("cat /media/HOLIDAY/answer.txt") == "hi Bob", 5), v.sh("ls /media /media/*; grep media /proc/mounts")
        assert v.sh("ls /media") == "HOLIDAY", v.sh("ls /media")
        v.keys("esc")
        v.sh("kill $(pidof calculator)")
        assert gone("calculator")

        # and those that cannot run
        words = v.sh(f"cd {home}; what *")
        for w in ("setup.exe: Windows program, 64-bit, runs here once you have Wine", "hello-arm: Linux program for other processors, cannot run here",
                  "thing.py: Python script, cannot run here", "deploy: Bash script, runs here", "ask.sh: script, runs here", "small: Linux program, 32-bit, runs here"):
            assert w in words, f"{w}\n{words}"
        for name in ("setup.exe", "thing.py", "deploy"):
            v.sh(f"open {home}/{name}")
            assert running(name)
            time.sleep(1)
            shot(v, f"programs-{name}")
            v.keys("esc")
            assert gone(name)


SHARED_C = """
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <zlib.h>
int main() {
    time_t t = 1782907200;
    char s[40], packed[99], back[40];
    strftime(s, 40, "%H:%M %Z", localtime(&t));
    uLongf n = 99, m = 40;
    if (compress(packed, &n, s, strlen(s) + 1) || uncompress(back, &m, packed, n)) return 9;
    FILE *f = fopen("/home/you/shared-c.txt", "w"); fputs(back, f); return fclose(f);
}
"""
SHARED_CPP = """
#include <fstream>
#include <stdexcept>
#include <thread>
int from_beside();
int main() {
    int n = 0;
    try { throw std::runtime_error("x"); } catch (const std::exception &) { n = 1; }
    std::thread([&] { n += from_beside(); }).join();
    std::ofstream("/home/you/shared-cpp.txt") << "n=" << n;
}
"""
GTK = """
#include <gtk/gtk.h>
static void said(GtkEntry *e, gpointer w) { g_file_set_contents("/home/you/gtk.txt", gtk_entry_get_text(e), -1, NULL); gtk_window_close(GTK_WINDOW(w)); }
int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    GtkWidget *w = gtk_window_new(GTK_WINDOW_TOPLEVEL), *b = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12), *e = gtk_entry_new();
    gtk_window_set_title(GTK_WINDOW(w), "Made with GTK");
    gtk_window_set_default_size(GTK_WINDOW(w), 420, 240);
    gtk_container_set_border_width(GTK_CONTAINER(b), 24);
    gtk_box_pack_start(GTK_BOX(b), gtk_label_new("This window comes from a program that\\nuses the shared libraries. Grüße, Привет!"), TRUE, TRUE, 0);
    gtk_box_pack_start(GTK_BOX(b), e, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(b), gtk_button_new_with_label("A button"), FALSE, FALSE, 0);
    gtk_container_add(GTK_CONTAINER(w), b);
    g_signal_connect(e, "activate", G_CALLBACK(said), w);
    g_signal_connect(w, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_grab_focus(e);
    gtk_widget_show_all(w);
    gtk_main();
    return 0;
}
"""
# loads for a long time without listening, as big programs do, and then opens its real window
LOADING = """
#include <gtk/gtk.h>
static GtkWidget *show(const char *title) { GtkWidget *w = gtk_window_new(GTK_WINDOW_TOPLEVEL); gtk_window_set_title(GTK_WINDOW(w), title); gtk_window_set_default_size(GTK_WINDOW(w), 420, 240); gtk_widget_show_all(w); return w; }
int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    GtkWidget *w = show("Loading");
    for (int i = 0; i < 100; i++) { while (gtk_events_pending()) gtk_main_iteration(); g_usleep(10000); }
    g_file_set_contents("/home/you/loading.txt", "", 0, NULL);
    g_usleep(32000000);
    gtk_widget_destroy(w);
    show("Loaded");
    g_file_set_contents("/home/you/loaded.txt", "", 0, NULL);
    gtk_main();
}
"""


def shared_programs(d):
    """Programs that use shared libraries, built as their makers would, with the compiler that made the libraries."""
    tools = f"{OUT}/tools"
    env = {**os.environ, "PATH": f"{tools}/gcc/bin:{os.environ['PATH']}"}
    gcc = "x86_64-candor-linux-gnu-gcc"
    flags = lambda *p: subprocess.run(["x86_64-candor-linux-gnu-pkg-config", "--cflags", "--libs", *p], env=env, check=True, capture_output=True, text=True).stdout.split()

    def build(name, source, cc, *more, kind="c"):
        text = f"{WORK}/{os.path.basename(name)}.{kind}"
        with open(text, "w") as f:
            f.write(source)
        subprocess.run([cc, "-w", "-o", f"{d}/{name}", text, *more], check=True, env=env)

    os.makedirs(f"{d}/lib")
    build("lib/libbeside.so", "int from_beside() { return 41; }", gcc.replace("gcc", "g++"), "-shared", "-fPIC", "-Wl,-soname,libbeside.so", kind="cpp")
    build("libfmod.so.13", "int play() { return 0; }", gcc, "-shared", "-fPIC", "-Wl,-soname,libfmod.so.13")
    build("shared-c", SHARED_C, gcc, "-lz")
    build("shared-cpp", SHARED_CPP, gcc.replace("gcc", "g++"), f"-L{d}/lib", "-l:libbeside.so", "-Wl,-rpath,$ORIGIN/lib", kind="cpp")
    build("window", GTK, gcc, *flags("gtk+-3.0"))
    build("loading", LOADING, gcc, *flags("gtk+-3.0"))
    build("game", "int play(); int main() { return play(); }", gcc, f"{d}/libfmod.so.13")
    os.remove(f"{d}/libfmod.so.13")

    # An AppImage: a small program, and behind it a filesystem with the real one.
    app = f"{WORK}/app"
    os.makedirs(f"{app}/bin")
    shutil.copy(f"{d}/window", f"{app}/bin/")
    with open(f"{app}/AppRun", "w") as f:
        f.write('#!/bin/sh\necho "$APPIMAGE $APPDIR $0" > /home/you/appimage.txt\nexec "$APPDIR/bin/window" "$@"\n')
    os.chmod(f"{app}/AppRun", 0o755)
    subprocess.run(["mksquashfs", app, f"{WORK}/app.sqfs", "-root-owned", "-noappend", "-quiet", "-no-progress", "-comp", "zstd"], check=True, stdout=subprocess.DEVNULL)
    with open(f"{WORK}/hello.c", "w") as f:
        f.write(HELLO)
    subprocess.run([f"{tools}/musl/bin/musl-gcc", "-static", "-o", f"{WORK}/front", f"{WORK}/hello.c"], check=True)
    with open(f"{WORK}/front", "rb") as a, open(f"{WORK}/app.sqfs", "rb") as b, open(f"{d}/Drawing.AppImage", "wb") as f:
        front = bytearray(a.read())
        front[8:11] = b"AI\2"
        f.write(front + b.read())
    with open(f"{d}/Drawing.AppImage", "rb") as a, open(f"{d}/Broken.AppImage", "wb") as f:
        b = bytearray(a.read())
        b[len(front) + 4 : len(front) + 96] = bytes(92)
        f.write(b)


@test
def programs_shared():
    """Programs that count on shared libraries run, and those that lack one say which."""
    d = f"{WORK}/shared"
    os.mkdir(d)
    shared_programs(d)
    f = stick("stick")
    subprocess.run(["mcopy", "-s", "-i", f, *glob.glob(f"{d}/*"), "::"], check=True)
    home = "/home/you/Downloads"
    with start() as v:
        names = lambda: [a["name"] for a in v.state()["apps"]]

        def go(name, folder=home):
            v.sh(f"open {folder}/{name}")
            assert wait(lambda: any(a["name"] == name and a["open"] for a in v.state()["apps"]), 8), name
            time.sleep(1.2)
            v.keys("ret")

        settings(v, zone="Europe/Paris")
        plug(v, "s", f)
        v.sh(f"cp -r /media/HOLIDAY/* {home}/; chown -R 1000:1000 {home}")
        words = v.sh(f"cd {home}; what * 2>&1", 30)
        for w in ("shared-c: Linux program, 64-bit, runs here", "shared-cpp: Linux program, 64-bit, runs here", "window: Linux program, 64-bit, runs here", "Drawing.AppImage: AppImage, runs here",
                  "game: Linux program, 64-bit, cannot run here", "Missing: libfmod.so.13"):
            assert w in words, f"{w}\n{words}"

        for name, wanted in (("shared-c", "14:00 CEST"), ("shared-cpp", "n=42")):
            go(name)
            assert wait(lambda: v.sh(f"cat /home/you/{name}.txt; echo") == wanted, 10), v.sh(f"cat /home/you/{name}.txt; echo")
            time.sleep(0.5)
            v.keys("esc")

        # one that opens a window, by itself and out of an AppImage, from the disk and from the stick
        for name, folder in (("window", home), ("Drawing.AppImage", home), ("Drawing.AppImage", "/media/HOLIDAY")):
            v.sh("rm -f /home/you/gtk.txt")
            go(name, folder)
            assert wait(lambda: any(a["name"] == name and a["front"] for a in v.state()["apps"]), 30)
            time.sleep(6)
            shot(v, f"shared-{name}")
            v.type("typed here")
            v.keys("ret")
            assert wait(lambda: v.sh("cat /home/you/gtk.txt; echo") == "typed here", 10), f"{name} in {folder}"
            assert wait(lambda: name not in names(), 10), f"{name} did not end"
        file, folder, run = v.sh("cat /home/you/appimage.txt").split()
        assert file == "/media/HOLIDAY/Drawing.AppImage" and folder.startswith("/run/images/program-") and run == f"{folder}/AppRun", (file, folder, run)
        assert wait(lambda: v.sh("ls /run/images; grep squashfs /proc/mounts; cat /sys/block/loop*/loop/backing_file 2>/dev/null") == "", 8), "the AppImage is still open"

        # nobody says that it is stuck while it loads, only when that takes very long, and not for longer than it does
        go("loading")
        stuck = lambda: "loading is not answering" in [f["title"] for f in v.state()["findings"]]
        assert wait(lambda: v.sh("ls /home/you/loading.txt 2>/dev/null") != "", 40)
        time.sleep(12)
        assert not stuck(), "called stuck too soon"
        assert wait(stuck, 15), "never called stuck"
        assert wait(lambda: v.sh("ls /home/you/loaded.txt 2>/dev/null") != "", 25)
        assert wait(lambda: not stuck(), 4), "still called stuck"
        v.sh("for p in /sys/fs/cgroup/apps/program-*; do echo 1 > $p/cgroup.kill; done")

        for name in ("game", "Broken.AppImage"):
            go(name)
            time.sleep(1.5)
            shot(v, f"shared-{name}")
            v.keys("esc")


def old_programs():
    """Programs that only know X11, on a stick."""
    tools, d = f"{OUT}/tools", f"{WORK}/old"
    env = {**os.environ, "PATH": f"{tools}/gcc/bin:{os.environ['PATH']}"}
    os.mkdir(d)
    here = os.path.dirname(__file__)
    for name, *more in (("old", "-lX11"), ("glx", "-lGL", "-lX11")):
        subprocess.run(["x86_64-candor-linux-gnu-gcc", "-w", "-o", f"{d}/{name}", f"{here}/{name}.c", *more], check=True, env=env)
    shutil.copy(f"{d}/old", f"{d}/other")
    f = stick("stick")
    subprocess.run(["mcopy", "-i", f, *glob.glob(f"{d}/*"), "::"], check=True)
    return f


def run_old(v, name):
    """Run one of them and return what it says about itself, and where it is."""
    v.sh(f"open /home/you/{name}")
    assert wait(lambda: any(a["name"] == name and a["open"] for a in v.state()["apps"]), 8), name
    time.sleep(1.2)
    v.keys("ret")
    notes = lambda: v.sh(f"cat /home/you/{name}.txt 2>/dev/null; echo").split("\n")

    def place(line=r"at (\d+),(\d+) size (\d+),(\d+)$"):
        at = [m for m in (re.match(line, n) for n in notes()) if m]
        return tuple(map(int, at[-1].groups())) if at else None

    assert wait(place, 20), f"{name} has no window: {notes()}"
    time.sleep(1)
    return notes, place


@test
def programs_x11():
    """Programs from before Wayland run in windows like all others, each with an X server of its own."""
    f = old_programs()
    with start() as v:
        plug(v, "s", f)
        v.sh("cp /media/HOLIDAY/* /home/you/; chown -R 1000:1000 /home/you")
        assert not v.sh("pidof Xwayland; ls /tmp/.X11-unix 2>/dev/null").strip(), "X11 is there although nobody asked for it"
        assert "old: Linux program, 64-bit, runs here" in v.sh("cd /home/you; what old")
        notes, place = run_old(v, "old")
        x, y, w, h = place()
        shot(v, "old")
        assert v.pixel(x + 60, y + 100) == 0x204060 and (w, h) == (420, 260), place()
        said = lambda text, s=6: wait(lambda: text in notes(), s) or notes()
        assert said("focus in") is True, notes()

        # a menu opens where it was asked for, and a click on anything else closes it
        v.click(x + 100, y + 120, "right")
        assert said("menu open") is True, notes()
        assert f"press 3 in window at 100,120 root {x + 100},{y + 120}" in notes(), notes()
        assert wait(lambda: v.pixel(x + 200, y + 200) == 0x803020, 3), "no menu"
        shot(v, "old-menu")
        v.click(1200, 100)
        assert said("menu closed") is True, notes()

        # moved by its title, and made larger at its corner
        v.move(x + 120, y - 16); v.button(True); v.move(x + 160, y + 4); v.move(x + 220, y + 34); v.button(False)
        assert wait(lambda: place() == (x + 100, y + 50, w, h), 4), (place(), (x, y))
        x, y = x + 100, y + 50
        v.move(x + w + 2, y + h + 2); v.button(True); v.move(x + w + 30, y + h + 20); v.move(x + w + 62, y + h + 42); v.button(False)
        assert wait(lambda: place() == (x, y, w + 60, h + 40), 4), place()
        time.sleep(0.5)
        assert v.pixel(x + w + 40, y + h + 35) == 0x204060, "it did not draw what was added"

        # full screen, without the taskbar, and back
        v.keys("f")
        assert wait(lambda: place() == (0, 0, 1360, 768) and v.pixel(27, 764) == 0x204060, 5), "it does not fill the screen"
        v.keys("f")
        assert wait(lambda: place() == (x, y, w + 60, h + 40) and v.pixel(700, 730) != 0x204060, 5), place()

        # a question of its own comes in front, and closing that closes only that
        v.keys("d")
        dialog = lambda: place(r"at (\d+),(\d+) size (\d+),(\d+) .dialog.$")
        assert wait(dialog, 5)
        time.sleep(1)
        shot(v, "old-dialog")
        dx, dy, dw, dh = dialog()
        assert x < dx and dx + dw < x + w + 60, "the question is not in front of its window"
        v.click(dx + dw - 23, dy - 17)
        assert said("asked to close") is True, notes()
        time.sleep(1)

        # copy in one, paste in another, which has another X server, and in one of Candor's own; and the other way round
        v.keys("c")
        time.sleep(0.5)
        more, _ = run_old(v, "other")
        assert len(v.sh("pidof Xwayland").split()) == 2
        v.keys("v")
        assert wait(lambda: "pasted 17: Grüße from 1987" in more(), 6), more()
        v.open("notepad")
        v.keys("ctrl", "v")
        v.type(" to")
        v.keys("ctrl", "a"); v.keys("ctrl", "c")
        time.sleep(0.5)
        v.keys("alt", "tab")
        time.sleep(0.8)
        v.keys("v")
        assert wait(lambda: "pasted 20: Grüße from 1987 to" in more(), 6), more()
        assert any(a["id"].startswith("notepad") for a in v.state()["apps"]), "Notepad is gone"

        # what it costs, and that nothing stays behind, however it ends
        kb = [int(k) for k in v.sh("for p in $(pidof Xwayland); do awk '/^Private/ { n += $2 } END { print n }' /proc/$p/smaps_rollup; done").split()]
        print(f"one X server: {max(kb)} KB")
        assert max(kb) < 25000, kb
        v.keys("x")
        assert wait(lambda: len(v.sh("pidof Xwayland").split()) == 1, 15), "its X server is still there"
        v.sh("for p in /sys/fs/cgroup/apps/*; do echo 1 > $p/cgroup.kill; done")
        assert wait(lambda: not v.sh("pidof Xwayland; ls /tmp/.X11-unix 2>/dev/null").strip(), 5), v.sh("pidof Xwayland; ls /tmp/.X11-unix 2>/dev/null")

        old_3d(v, "llvmpipe")


# ---- several screens ----

def screens(v):
    return {s["port"] + str(i): s for i, s in enumerate(v.state()["screens"])}


def lie(v):
    """Where the screens that are on lie, the main one first, each with its size. The mouse has to know as well."""
    at = [(*s["at"], s["mode"]["w"], s["mode"]["h"]) for s in v.state()["screens"] if s["mode"] and s["how"] == "Beside"]
    v.area = (max(x + w for x, _, w, _ in at), max(y + h for _, y, _, h in at))
    return at


def both(v, name, card="card", head=1):
    """A picture of two screens."""
    if SHOTS:
        shot(v, f"{name}-1")
        v.look(f"{SHOTS}/{name}-2.png", card, head)


@test
def second_screen():
    """A screen that is plugged in gives more room, learns from the mouse where it stands, and nothing is lost when it goes."""
    f = old_programs()
    with start(screens=2) as v:
        plug(v, "s", f)
        v.sh("cp /media/HOLIDAY/* /home/you/; chown -R 1000:1000 /home/you")
        assert lie(v) == [(0, 0, 1360, 768)], v.state()["screens"]

        # plugged in: more room on the right, and a question about where it stands
        v.screen(1, 1280, 1024)
        assert wait(lambda: len(lie(v)) == 2, 15), v.state()["screens"]
        assert lie(v) == [(0, 128, 1360, 768), (1360, 0, 1280, 1024)], lie(v)
        time.sleep(1)
        both(v, "screens-new")
        assert v.pixel(100, 740) != v.pixel(100, 1000, ("card", 1)), "a second taskbar"

        # it stands on the left: pushed there, the mouse comes out over there
        v.move(700, 400)
        for _ in range(12):
            v.push(-120, 0)
        assert wait(lambda: lie(v) == [(1280, 128, 1360, 768), (0, 0, 1280, 1024)], 5), lie(v)
        time.sleep(0.5)

        # programs open where the mouse is, those that only know X11, too
        notes, place = run_old(v, "old")
        x, y, w, h = place()
        assert x + w <= 1280 and wait(lambda: v.pixel(x + 60, y + 100, ("card", 1)) == 0x204060, 5), place()
        # what the program is told and what is seen are the same place
        v.click(x + 100, y + 120, "right")
        assert wait(lambda: f"press 3 in window at 100,120 root {x + 100},{y + 120}" in notes(), 6), notes()
        v.keys("esc")
        v.click(x + 30, y + 200)
        both(v, "screens-old")

        # filling the screen that it is on, and only that; then over to the other one
        v.keys("meta_l", "up")
        assert wait(lambda: place()[0] == 0 and place()[2] == 1280 and place()[1] + place()[3] == 1024, 5), place()
        v.keys("meta_l", "shift", "right")
        assert wait(lambda: place()[0] == 1280 and place()[2] == 1360, 5), place()
        assert wait(lambda: v.pixel(20, 100) == 0x204060, 5)
        v.keys("meta_l", "shift", "left")
        assert wait(lambda: place()[0] == 0 and place()[2] == 1280, 5), place()
        v.keys("f")
        assert wait(lambda: place() == (0, 0, 1280, 1024), 5), place()
        assert wait(lambda: v.pixel(640, 1000, ("card", 1)) == 0x204060, 5)
        v.keys("f")
        assert wait(lambda: place() != (0, 0, 1280, 1024), 5), place()

        # pulled out: the window is not lost, and returns
        v.screen(1, 0, 0)
        assert wait(lambda: lie(v) == [(0, 0, 1360, 768)], 15), v.state()["screens"]
        assert wait(lambda: place()[0] == 0 and place()[2] == 1360, 5), place()
        time.sleep(1)
        shot(v, "screens-gone")
        assert "is off or was unplugged" in v.sh("why diary"), v.sh("why diary")
        v.screen(1, 1280, 1024)
        assert wait(lambda: lie(v) == [(1280, 128, 1360, 768), (0, 0, 1280, 1024)], 15), v.state()["screens"]
        assert wait(lambda: place()[0] == 0 and place()[2] == 1280, 5), place()

        # Windows+P: the same picture on both, for an audience
        v.keys("meta_l", "p")
        time.sleep(0.5)
        both(v, "screens-panel")
        v.keys("meta_l", "p")
        assert wait(lambda: [s["how"] for s in v.state()["screens"]] == ["Beside", "Same"], 5), v.state()["screens"]
        lie(v)
        time.sleep(1)
        both(v, "screens-same")
        assert v.pixel(20, 100) == v.pixel(20, 200, ("card", 1)) == 0x204060
        # only this one; only the other one; both
        v.keys("meta_l", "p")
        assert wait(lambda: [s["how"] for s in v.state()["screens"]] == ["Beside", "Off"], 5), v.state()["screens"]
        v.keys("meta_l", "p")
        assert wait(lambda: [s["how"] for s in v.state()["screens"]] == ["Beside", "Off"] and lie(v) == [(0, 0, 1280, 1024)], 5), v.state()["screens"]
        time.sleep(1)
        v.look(f"{SHOTS or WORK}/screens-only.png", "card", 1)
        v.keys("meta_l", "p")
        assert wait(lambda: lie(v) == [(1280, 128, 1360, 768), (0, 0, 1280, 1024)], 5), v.state()["screens"]
        v.keys("esc")

        # it is remembered, and the desktop starts with both
        said = v.sh("why diary | grep -c unplugged")
        v.sh("pkill -9 -f 'candor desktop'")
        time.sleep(3)
        assert wait(lambda: v.state()["screens"] and lie(v) == [(1280, 128, 1360, 768), (0, 0, 1280, 1024)], 20), v.state()["screens"]
        assert v.sh("why diary | grep -c unplugged") == said, "nobody pulled anything out"


@test
def second_card():
    """Two graphics cards with a screen each, one of which can show a size that nobody can read."""
    with start(extra=["-device", "secondary-vga,id=more,edid=on,xres=1280,yres=800"]) as v:
        assert wait(lambda: len(lie(v)) == 2, 5), v.state()["screens"]
        time.sleep(1)
        both(v, "cards", "more", 0)
        print([(s["name"], s["port"], s["mode"], s["remark"]) for s in v.state()["screens"]])
        # a new size goes back by itself when nobody says that it can be read
        v.click(1002, 469)
        time.sleep(0.5)
        both(v, "cards-sizes", "more", 0)
        v.click(1032, 626)
        assert wait(lambda: lie(v)[0] == (0, 0, 1920, 1200), 5), lie(v)
        time.sleep(1)
        both(v, "cards-trial", "more", 0)
        assert lie(v) == [(0, 0, 1920, 1200), (1920, 200, 1280, 800)], lie(v)
        assert wait(lambda: lie(v)[0] == (0, 16, 1360, 768), 20), lie(v)


def old_3d(v, drawn_by):
    notes, place = run_old(v, "glx")
    print(notes()[0])
    assert drawn_by in notes()[0], notes()
    x, y, w, h = place()
    assert wait(lambda: v.pixel(x + 5, y + 5) == v.pixel(x + w - 5, y + h - 5) == 0x336699, 10), hex(v.pixel(x + 5, y + 5))
    v.keys("meta_l", "up")
    assert wait(lambda: v.pixel(20, 60) == v.pixel(1340, 400) == 0x336699, 10), "it does not fill the screen"
    shot(v, f"glx-{drawn_by}")
    v.keys("alt", "f4")
    assert wait(lambda: not v.state()["apps"], 8), "it did not end"


@test
def programs_x11_chip():
    """The same with a 3D chip, where X11 programs draw with it as well."""
    f = old_programs()
    with start(chip=True) as v:
        plug(v, "s", f)
        v.sh("cp /media/HOLIDAY/* /home/you/; chown -R 1000:1000 /home/you")
        notes, place = run_old(v, "old")
        x, y, w, h = place()
        assert wait(lambda: v.pixel(x + 60, y + 100) == 0x204060, 5), hex(v.pixel(x + 60, y + 100))
        shot(v, "old-chip")
        v.keys("q")
        assert wait(lambda: not v.state()["apps"], 8), "it did not end"
        old_3d(v, "virgl")


def spin(chip, drawn_by):
    """Something that turns, drawn with OpenGL. Its corners have a colour of their own."""
    tools, d = f"{OUT}/tools", f"{WORK}/spin"
    env = {**os.environ, "PATH": f"{tools}/lend:{tools}/gcc/bin:{os.environ['PATH']}"}
    os.mkdir(d)
    protocol = f"{tools}/system/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml"
    for kind, file in (("client-header", "xdg-shell.h"), ("private-code", "xdg-shell.c")):
        subprocess.run(["wayland-scanner", kind, protocol, f"{d}/{file}"], check=True, env=env)
    subprocess.run(["x86_64-candor-linux-gnu-gcc", "-w", f"-I{d}", "-o", f"{d}/spin", f"{os.path.dirname(__file__)}/spin.c", f"{d}/xdg-shell.c",
                    "-lwayland-client", "-lwayland-egl", "-lEGL", "-lGLESv2", "-lm"], check=True, env=env)
    f = stick("stick")
    subprocess.run(["mcopy", "-i", f, f"{d}/spin", "::"], check=True)
    corner = 0x336699
    with start(chip=chip) as v:
        plug(v, "s", f)
        v.sh("cp /media/HOLIDAY/spin /home/you/; chown 1000:1000 /home/you/spin; open /home/you/spin")
        time.sleep(1.5)
        v.keys("ret")
        said = v.until("cat /home/you/spin.txt", r"(\n\d+){4}", 40).split("\n")
        print(f"{said[0]}: {said[-1]} pictures a second")
        assert drawn_by in said[0], said
        shot(v, f"spin-{drawn_by}")
        assert v.pixel(320, 80) == corner, hex(v.pixel(320, 80))
        assert wait(lambda: len({v.pixel(624, 305) for _ in range(6)}) > 1, 10), "it does not turn"
        about = r"It draws 3D pictures, and that is the processor's work here because this virtual PC has no 3D graphics"
        if chip:
            assert not re.search(about, v.sh("why"))
            assert "keeps a picture" not in v.sh("cat /run/log/desktop.log")
        else:
            v.until("why", about, 15)
        v.keys("meta_l", "up")
        assert wait(lambda: v.pixel(20, 60) == corner and v.pixel(1340, 60) == corner, 10), "it does not fill the screen"
        v.keys("alt", "f4")
        assert wait(lambda: not v.state()["apps"], 8), "it did not end"
        v.sh("open settings about")
        time.sleep(2)
        shot(v, f"about-{drawn_by}")


@test
def drawn_by_the_processor():
    """A PC without a graphics chip that Candor knows: OpenGL works, and Candor says why it is slow."""
    spin(False, "llvmpipe")


@test
def drawn_by_the_chip():
    """A graphics chip draws, and its pictures come to the screen."""
    spin(True, "virgl")


FOX = """
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <gtk/gtk.h>
/* a second copy hands over what it was given, as the real one does */
static void got(GApplication *a, GFile **f, int n, const char *hint) {
    FILE *o = fopen("/home/you/fox.txt", "a");
    for (int i = 0; i < n; i++) {
        const char *u = g_file_get_uri(f[i]);
        GError *e = 0;
        fprintf(o, "%s\\n", u);
        fflush(o);
        if (g_str_has_suffix(u, "/crash")) abort();
        /* as after an update: it goes, and only then a new one comes */
        if (g_str_has_suffix(u, "/restart")) {
            if (fork()) _exit(0);
            closefrom(3);
            sleep(1);
            execl("/home/you/Programs/Firefox/firefox", "firefox", NULL);
        }
        /* as when a download is clicked */
        if (g_str_has_suffix(u, "/some.zip") && !g_app_info_launch_default_for_uri("file:///home/you/Downloads/some.zip", 0, &e)) fprintf(o, "%s\\n", e->message);
    }
    fclose(o);
    g_application_activate(a);
}
static void shown(GApplication *a) {
    if (gtk_application_get_windows(GTK_APPLICATION(a))) return;
    GtkWidget *w = gtk_application_window_new(GTK_APPLICATION(a));
    gtk_window_set_title(GTK_WINDOW(w), "A page - Fox");
    gtk_window_set_default_size(GTK_WINDOW(w), 700, 450);
    gtk_widget_show_all(w);
}
int main(int n, char **v) {
    g_set_prgname("firefox");
    GtkApplication *a = gtk_application_new("org.example.fox", G_APPLICATION_HANDLES_OPEN);
    g_signal_connect(a, "open", G_CALLBACK(got), 0);
    g_signal_connect(a, "activate", G_CALLBACK(shown), 0);
    int r = g_application_run(G_APPLICATION(a), n, v);
    /* the one that hands over what makes the first one crash is still here when that is gone */
    if (n > 1 && g_str_has_suffix(v[1], "/crash")) sleep(2);
    return r;
}
"""


def firefox():
    """What Mozilla would send: a small program with the real one's name, packed the same way."""
    d = f"{WORK}/fox"
    icons = f"{d}/firefox/browser/chrome/icons/default"
    os.makedirs(icons)
    env = {**os.environ, "PATH": f"{OUT}/tools/gcc/bin:{os.environ['PATH']}"}
    flags = subprocess.run(["x86_64-candor-linux-gnu-pkg-config", "--cflags", "--libs", "gtk+-3.0"], env=env, check=True, capture_output=True, text=True).stdout.split()
    with open(f"{WORK}/fox.c", "w") as f:
        f.write(FOX)
    subprocess.run(["x86_64-candor-linux-gnu-gcc", "-w", "-o", f"{d}/firefox/firefox", f"{WORK}/fox.c", *flags], check=True, env=env)
    # an orange square
    line = b"\0" + b"\xff\x80\x20" * 128
    part = lambda kind, b: len(b).to_bytes(4, "big") + kind + b + zlib.crc32(kind + b).to_bytes(4, "big")
    with open(f"{icons}/default128.png", "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", bytes([0, 0, 0, 128, 0, 0, 0, 128, 8, 2, 0, 0, 0])) + part(b"IDAT", zlib.compress(line * 128)) + part(b"IEND", b""))
    # large enough for the way it arrives to matter
    with open(f"{d}/firefox/omni.ja", "wb") as f:
        f.write(os.urandom(6 << 20))
    return subprocess.run(["tar", "-C", d, "-cJ", "firefox"], check=True, capture_output=True).stdout


@test
def browser():
    """Gets a browser from a stand-in for Mozilla, whatever goes wrong; links, downloads and packed files; removes it."""
    os.mkdir(f"{WORK}/mozilla")
    m = Mozilla(f"{WORK}/mozilla", firefox())
    home = "/home/you"
    with start(net=m.net) as v:
        names = lambda: [a["name"] for a in v.state()["apps"]]
        there = lambda: v.sh(f"ls {home}/Programs 2>/dev/null; ls -A {home}/Programs/.f* 2>/dev/null")
        main = lambda: v.click(840, 522)  # the button at the bottom right
        fetched = lambda: [a[2] for a in m.asked if a[1].endswith(".tar.xz")]
        gone = lambda: wait(lambda: not v.app("browser"), 5)

        # a stranger in place of Mozilla
        m.lead(v)
        v.sh("open http://example.org/some/page")
        assert wait(lambda: (v.app("browser") or {}).get("open"), 8)
        time.sleep(0.6)
        shot(v, "browser-offer")
        main()
        time.sleep(2.5)
        shot(v, "browser-stranger")
        assert not m.asked and not there(), (m.asked, there())

        # Mozilla itself, but with the wrong file
        m.vouch(v)
        right, m.sum = m.sum, "0" * 128
        main()
        assert wait(fetched, 15), m.asked
        assert wait(there, 5)
        assert wait(lambda: not there(), 20), there()
        time.sleep(0.5)
        shot(v, "browser-wrong-file")
        m.sum = right
        assert "Firefox" not in v.sh(f"ls {home}/.local/share/applications")

        # with a connection that breaks three times
        m.asked.clear()
        m.cut, m.cuts = 1_500_000, 3
        main()
        assert wait(lambda: "firefox.desktop" in v.sh(f"ls {home}/.local/share/applications"), 40), (m.asked, there())
        ranges = fetched()
        assert len(ranges) == 4 and ranges[0] is None and all(ranges[1:]), ranges
        assert there() == "Firefox", there()
        assert v.sh(f"stat -c %U {home}/Programs/Firefox/firefox") == "you"
        assert all("you" not in (a[3] or "") and "Candor" not in (a[3] or "") for a in m.asked), m.asked

        # it shows the page they came for, by itself
        assert wait(lambda: v.sh(f"cat {home}/fox.txt 2>/dev/null") == "http://example.org/some/page", 25)
        assert wait(lambda: any(a["name"] == "Firefox" and a["front"] for a in v.state()["apps"]), 10), v.state()["apps"]
        assert gone(), "the window that fetched it is still there"
        time.sleep(1)
        shot(v, "browser-page")

        # large and small again, it leaves nothing behind on the desktop
        spots = lambda: [v.pixel(x, y) for x, y in ((1340, 20), (1340, 400), (700, 700))]
        was = spots()
        v.keys("meta_l", "up")
        assert wait(lambda: not set(was) & set(spots()), 8), "it does not fill the screen"
        time.sleep(1)
        v.keys("meta_l", "down")
        assert wait(lambda: spots() == was, 8), (v.shot(f"{OUT}/failed.png"), was, spots())

        # further pages go to the copy that runs, wherever they come from
        v.keys("meta_l", "d")
        v.sh(f"echo '<p>hello' > '{home}/Documents/a page.html'; chown 1000:1000 {home}/Documents/*; open '{home}/Documents/a page.html'; xdg-open https://example.org/two")
        want = {"http://example.org/some/page", f"file://{home}/Documents/a%20page.html", "https://example.org/two"}
        assert wait(lambda: set(v.sh(f"cat {home}/fox.txt").split()) == want, 25), v.sh(f"cat {home}/fox.txt")
        assert wait(lambda: names() == ["Firefox"] and v.state()["apps"][0]["front"], 10), v.state()["apps"]

        # it may replace itself, as it does after an update, and is still the same app
        v.sh("open https://example.org/restart")
        assert wait(lambda: "/restart" in v.sh(f"cat {home}/fox.txt") and not v.state()["apps"][0]["open"], 15), v.state()["apps"]
        assert wait(lambda: names() == ["Firefox"] and v.state()["apps"][0]["front"], 15), v.state()["apps"]
        time.sleep(4)
        assert names() == ["Firefox"], "it was ended together with the copy it replaced"

        # a download is opened from inside it: Files offers to unpack it
        with zipfile.ZipFile(f"{WORK}/some.zip", "w") as z:
            z.writestr("Holiday/a.txt", "hello")
            z.writestr("Holiday/deep/b.txt", "there")
            z.writestr("../../outside.txt", "no")
        with open(f"{WORK}/some.zip", "rb") as f:
            octal = "".join(f"\\{b:03o}" for b in f.read())
        v.sh(f"printf '{octal}' > {home}/Downloads/some.zip; chown 1000:1000 {home}/Downloads/*; open https://example.org/some.zip")
        assert wait(lambda: v.app("files"), 15), v.sh(f"cat {home}/fox.txt")
        time.sleep(1)
        shot(v, "browser-unpack")
        v.keys("ret")
        time.sleep(1.5)
        shot(v, "browser-unpacked")
        inside = v.sh(f"cd {home}/Downloads; find . -type f | sort; ls {home}/*.txt /*.txt 2>/dev/null").split("\n")
        assert inside == ["./Holiday/a.txt", "./Holiday/deep/b.txt", "./some.zip", f"{home}/fox.txt"], inside
        v.keys("ret")
        v.keys("alt", "f4")

        # a crash of the copy that replaced the first is told like any other
        v.sh("open https://example.org/crash")
        assert wait(lambda: not names(), 15), names()
        assert "Firefox stopped working" in v.sh("why diary"), v.sh("why diary")

        # and out it goes, with everything that leads to it
        v.sh("open browser --remove")
        assert wait(lambda: (v.app("browser") or {}).get("open"), 8)
        time.sleep(0.6)
        shot(v, "browser-remove")
        main()
        assert wait(lambda: "Firefox" not in v.sh(f"ls -R {home} | grep -i firefox; echo"), 8), v.sh(f"ls -R {home}")
        assert "firefox" not in v.sh(f"cat {home}/.config/mimeapps.list")
        # nothing for programs from elsewhere is left running
        assert wait(lambda: not v.sh("pidof dbus-daemon"), 30), "the message bus still runs"


# ---- sound ----

def tone(path, hz, seconds, rate=44100):
    """A song of one tone. Its end fits its beginning, so that two of them make one."""
    n = int(rate * seconds)
    with wave.open(path, "wb") as f:
        f.setparams((2, 2, rate, n, "NONE", ""))
        f.writeframes(b"".join(struct.pack("<hh", *[int(12000 * math.sin(2 * math.pi * hz * i / rate))] * 2) for i in range(n)))


def heard(name, start=0.0, quiet=0.0008):
    """What came out of a sound chip: (when, how long, tone in Hz, strength, longest hole in ms) for each stretch between pauses."""
    with open(f"{WORK}/{name}.wav", "rb") as f:
        b = f.read()[44:]
    a = array.array("h", b[:len(b) // 4 * 4])
    a, rate, th = a[0::2], 48000, quiet * 32768
    loud = [i for i in range(int(start * rate), len(a)) if abs(a[i]) > th]
    out, first = [], 0
    for k in range(1, len(loud) + 1):
        if k == len(loud) or loud[k] - loud[k - 1] > rate // 4:
            if k > first:
                p = a[loud[first]:loud[k - 1] + 1]
                ups = sum(1 for i in range(1, len(p)) if p[i - 1] < 0 <= p[i])
                hole = max((loud[i] - loud[i - 1] for i in range(first + 1, k)), default=0)
                out.append((loud[first] / rate, len(p) / rate, ups / len(p) * rate, max(map(abs, p)) / 32768, hole / rate * 1000))
            first = k
    return out


def seconds_heard(name):
    return max(0, os.path.getsize(f"{WORK}/{name}.wav") - 44) / 4 / 48000


class Sounding:
    """A PC with a sound chip and a USB socket for another one, whose sound is written down."""

    def __init__(self, files, chip="hda-duplex", extra=(), chip3d=False, **k):
        """`files` puts what the PC shall find on a disk into a folder."""
        d = f"{WORK}/songs"
        os.makedirs(d)
        files(d)
        subprocess.run(["mke2fs", "-q", "-t", "ext4", "-d", d, f"{d}.img", "24M"], check=True)
        out = lambda n: ["-audiodev", f"wav,id={n},path={WORK}/{n}.wav,out.frequency=48000"]
        self.v = v = start(disks=[f"{d}.img"], extra=[*out("chip"), *out("usb"), "-device", "intel-hda", "-device", f"{chip},audiodev=chip", *extra], chip=chip3d, **k)
        v.sh("mkdir -p /run/songs; mount -o ro /dev/sda /run/songs")

    def __enter__(self):
        return self.v

    def __exit__(self, *e):
        return self.v.__exit__(*e)


def sound(v, what, seconds=10):
    """Wait until the state of sound is like this."""
    r = wait(lambda: (s := v.state()["sound"]) and what(s) and s, seconds)
    assert r, json.dumps(v.state()["sound"]) + "\n" + v.sh("tail -20 /run/log/sound*; dmesg | tail -5")
    return r


def out_of(name):
    return lambda s: any(o["used"] and name in o["name"] for o in s["outputs"])


def usb_sound(v, there):
    if there:
        v.q("device_add", driver="usb-audio", bus="usb.0", id="phones", audiodev="usb")
    else:
        v.q("device_del", id="phones")


@test
def sound_plays():
    """Music without gaps while everything around it breaks, volume keys, USB sound, and headphones that are pulled out."""
    def files(d):
        for n in (1, 2):
            tone(f"{d}/{n}.wav", 441, 7)
        tone(f"{d}/3.wav", 441, 60)
    with Sounding(files) as v:
        # the kernel looks for sound chips while everything else starts already
        assert wait(lambda: v.sh("stat -c '%a %u' /dev/snd/pcmC0D0p 2>&1") == "600 901", 10), v.sh("ls -la /dev/snd")
        sound(v, out_of("Speakers"))
        v.sh("cp /run/songs/* /home/you/Music/; chown 1000:1000 /home/you/Music/*")
        v.open("music")
        v.keys("spc")
        sound(v, lambda s: s["playing"] and s["playing"][0]["doing"] == "Playing")
        time.sleep(1.5)
        shot(v, "music")

        # two songs, one after the other, while an app takes all it can get and the steward dies
        v.sh("sh -c 'while :; do :; done' & sh -c 'while :; do :; done' & sh -c 'while :; do :; done' & sleep 2; kill -9 $(cat /sys/fs/cgroup/steward/cgroup.procs); sleep 1; kill %1 %2 %3")
        assert wait(lambda: seconds_heard("chip") > 9.5, 15)
        parts = heard("chip")
        print("music:", ", ".join(f"{b:.1f} s of {hz:.1f} Hz, longest hole {hole:.1f} ms" for _, b, hz, _, hole in parts))
        assert len(parts) == 1 and abs(parts[0][2] - 441) < 1 and parts[0][4] < 2, parts

        # louder and louder, then silent
        assert v.state()["sound"]["volume"] == 60
        v.keys("volumeup")
        v.keys("volumeup")
        time.sleep(0.3)
        shot(v, "sound-flash")
        sound(v, lambda s: s["volume"] == 70)
        time.sleep(1.2)
        parts = heard("chip", seconds_heard("chip") - 0.8)
        want = 12000 / 32768 * 0.7 ** 3
        assert abs(parts[-1][3] / want - 1) < 0.03, (parts, want)
        v.keys("audiomute")
        sound(v, lambda s: s["muted"])
        time.sleep(1.5)
        assert not heard("chip", seconds_heard("chip") - 0.8), "it is muted, and still something can be heard"
        v.click(1253, 745)
        time.sleep(0.8)
        shot(v, "sound-muted")
        v.keys("esc")
        v.keys("audiomute")
        sound(v, lambda s: not s["muted"])

        # who plugs something in wants to use it
        usb_sound(v, True)
        sound(v, out_of("QEMU USB Audio"))
        time.sleep(3)
        parts = heard("usb")
        assert parts and abs(parts[-1][2] - 441) < 2 and parts[-1][4] < 2, (parts, v.sh("sound"))
        usb_sound(v, False)
        s = sound(v, out_of("Speakers"))
        assert s["hushed"] is None

        # if the sound server itself dies, a new one is there at once, and the player says what happened
        usb_sound(v, True)
        sound(v, out_of("QEMU USB Audio"))
        product = v.sh("ls /sys/bus/usb/devices/*/product | while read f; do grep -q 'USB Audio' $f && echo $f; done")
        v.sh(f"echo 'Loud Headphones' > /run/product; mount --bind /run/product {product}; kill -9 $(ps -o pid,args | awk '/[s]ound-server/{{print $1}}')")
        sound(v, out_of("Loud Headphones"))
        time.sleep(0.5)
        shot(v, "music-server-died")
        v.keys("spc")
        sound(v, lambda s: s["playing"] and s["playing"][0]["doing"] == "Playing")

        # headphones pulled out: not a sound from the speakers until it is asked for
        time.sleep(1)
        usb_sound(v, False)
        s = sound(v, out_of("Speakers"))
        assert s["hushed"] == "Loud Headphones came out", s
        time.sleep(1.5)
        shot(v, "sound-pulled")
        was = seconds_heard("chip")
        time.sleep(1.5)
        assert not heard("chip", was), "the speakers play although the headphones were pulled out"
        assert "Loud Headphones" in v.sh("sound")
        v.sh("sound unmute")
        sound(v, lambda s: s["hushed"] is None)
        time.sleep(1.5)
        assert heard("chip", was), "it stays silent"
        noises = v.sh("sound noises")
        assert "Music" in noises, noises


# ---- programs for Windows ----

def for_windows(img=True):
    """Windows programs on a stick, and Wine beside them."""
    d, source = f"{WORK}/windows", f"{os.path.dirname(os.path.abspath(__file__))}/windows.c"
    os.mkdir(d)
    libs = ["-lole32", "-luuid", "-ld3d9", "-lwinmm"]
    build = lambda bits, name, *more: subprocess.run([f"{'x86_64' if bits == 64 else 'i686'}-w64-mingw32-gcc", "-w", "-O1", "-s", "-mwindows", "-o", f"{d}/{name}", source, *more, *libs], check=True)
    build(64, "fox.exe")
    build(32, "setup.exe")
    build(64, "missing.exe", "-DGONE", library(d))
    for name in ("crash", "game"):
        shutil.copy(f"{d}/fox.exe", f"{d}/{name}.exe")
    with open(f"{WORK}/ask.c", "w") as f:
        f.write('#include <stdio.h>\nint main() { char s[99]; printf("What is your name? "); fflush(stdout); scanf("%s", s); printf("Hello, %s\\n", s); return 7; }')
    subprocess.run(["x86_64-w64-mingw32-gcc", "-w", "-s", "-o", f"{d}/ask.exe", f"{WORK}/ask.c"], check=True)
    # the header of one that was made with .NET is all that matters here
    with open(f"{d}/fox.exe", "rb") as f:
        b = bytearray(f.read())
    at = struct.unpack_from("<I", b, 0x3C)[0] + 24 + 112 + 14 * 8
    struct.pack_into("<II", b, at, 0x2000, 72)
    with open(f"{d}/net.exe", "wb") as f:
        f.write(b)
    with open(f"{d}/old.exe", "wb") as f:
        f.write(from_1992())
    if img:
        os.symlink(f"{OUT}/windows.img", f"{d}/windows.img")
    f = stick("stick")
    subprocess.run(["mcopy", "-i", f, *glob.glob(f"{d}/*.*"), "::"], check=True)
    return f


def from_1992():
    """A program for Windows 3.1, put together by hand as no compiler here makes them: it says hello, and ends."""
    code, calls = bytearray(), []

    def call(module, number):
        code.extend(b"\x9a\xff\xff\0\0")
        calls.append(struct.pack("<BBHHH", 3, 1, len(code) - 4, module, number))

    call(1, 91)                                    # InitTask, which leaves the instance in di
    code += b"\x31\xc0\x50"
    call(1, 30)                                    # WaitEvent(0)
    code += b"\x57"
    call(2, 5)                                     # InitApp(instance)
    data = bytes(16) + b"Hello from 1992\0Old fox\0"
    code += b"\x6a\0\x1e\x68" + struct.pack("<H", 16) + b"\x1e\x68" + struct.pack("<H", 32) + b"\x6a\0"
    call(2, 1)                                     # MessageBox(0, …, …, 0)
    code += b"\xb8\0\x4c\xcd\x21"
    names = b"\3OLD\0\0\0"
    modules = struct.pack("<HH", 1, 8)
    imported = b"\0\6KERNEL\4USER"
    at_segments, at_names = 64, 64 + 16
    at_modules = at_names + len(names)
    at_imported = at_modules + len(modules)
    at_entries = at_imported + len(imported)
    segments = struct.pack("<8H", 0x20, len(code), 0x0150, len(code), 0x30, len(data), 0x0051, len(data))
    head = struct.pack("<2sBBHHIHHHHHHHHHHHHHHHHIHHHBBHHHH", b"NE", 5, 10, at_entries, 2, 0, 0x0302, 2, 4096, 8192, 0, 1, 0, 2, 2, 2, 0,
                       at_segments, at_names, at_names, at_modules, at_imported, 0, 0, 4, 0, 2, 0, 0, 0, 0, 0x030A)
    b = bytearray(b"MZ" + bytes(22) + b"\x40\0" + bytes(34) + struct.pack("<I", 0x80))
    b = b.ljust(0x80, b"\0") + head + segments + names + modules + imported + bytes(2)
    b = b.ljust(0x200, b"\0") + code + struct.pack("<H", len(calls)) + b"".join(calls)
    return b.ljust(0x300, b"\0") + data


def library(d):
    """What leads a program to a DLL that is nowhere."""
    with open(f"{WORK}/gone.c", "w") as f:
        f.write("__declspec(dllexport) void gone(void) {}")
    subprocess.run(["x86_64-w64-mingw32-gcc", "-shared", "-o", f"{WORK}/gone.dll", f"{WORK}/gone.c", f"-Wl,--out-implib,{WORK}/libgone.a"], check=True)
    return f"{WORK}/libgone.a"


WINE = "/home/you/Programs/Windows"


class Windows:
    """A PC that has got Wine already, with Windows programs in Downloads."""

    def __init__(self, v, seeded=True):
        self.v = v
        plug(v, "s", for_windows(seeded))
        v.sh("cp /media/HOLIDAY/*.exe /home/you/Downloads/; chown 1000:1000 /home/you/Downloads/*")
        if seeded:
            v.sh(f"mkdir -p {WINE}; cp /media/HOLIDAY/windows.img /usr/share/candor/windows.json {WINE}/; chown -R 1000:1000 /home/you/Programs")

    def notes(self):
        return self.v.sh("cat /home/you/Documents/fox.txt 2>/dev/null").replace("\r", "").split("\n")

    def open(self, name, seconds=100):
        """Open one, agree, and wait for its window."""
        self.v.sh(f"open /home/you/Downloads/{name}")
        assert wait(lambda: self.app(name, "open"), 8), name
        time.sleep(1.2)
        self.v.keys("ret")
        time.sleep(1)
        return self.window(name, seconds)

    def app(self, name, what="id"):
        return next((a[what] for a in self.v.state()["apps"] if a["name"] == name), None)

    def window(self, name, seconds=100):
        assert wait(lambda: self.app(name, "open") and self.app(name, "front"), seconds), (name, self.v.state()["apps"], self.v.sh("tail -n 20 /run/log/apps/*"))
        time.sleep(1.5)

    def place(self):
        """Where the last one that said so has its contents."""
        at = [m for m in (re.match(r"at (\d+),(\d+)$", n) for n in self.notes()) if m]
        return tuple(map(int, at[-1].groups())) if at else None

    def installed(self):
        return self.v.sh(f"cat {WINE}/installed.txt")


@test
def windows_fetched():
    """Wine comes with one click when it is first needed, and is thrown away if it is not what it should be."""
    with open(f"{OUT}/windows.img", "rb") as f:
        good = f.read()
    hub = GitHub(WORK, good[:50_000_000] + b"?" + good[50_000_001:])
    with start(memory=1536, net=hub.net) as v:
        w = Windows(v, False)
        words = v.sh("cd /home/you/Downloads; what fox.exe setup.exe net.exe")
        assert "fox.exe: Windows program, 64-bit" in words and "setup.exe: Windows program, 32-bit" in words, words
        v.sh("open /home/you/Downloads/fox.exe")
        assert wait(lambda: w.app("fox.exe", "open"), 8)
        time.sleep(1.2)
        v.keys("ret")
        assert wait(lambda: v.app("windows"), 8), "nobody offers to get Wine"
        time.sleep(1.5)
        shot(v, "windows-offer")

        # there is no way to it yet
        here = lambda: v.sh(f"ls -A {WINE} 2>/dev/null").split()
        v.keys("ret")
        time.sleep(3)
        assert not here(), here()
        hub.lead(v)
        hub.vouch(v)
        # one byte is wrong
        hub.pace = 20_000_000
        v.keys("ret")
        time.sleep(3)
        shot(v, "windows-fetching")
        hub.pace = 0
        assert wait(lambda: hub.sent >= len(good) and not here(), 40), (hub.sent, here())
        time.sleep(1)
        shot(v, "windows-damaged")
        # and now it is right
        hub.data = good
        v.keys("ret")
        assert wait(lambda: "installed.txt" in here(), 100), here()
        time.sleep(2)
        shot(v, "windows-ready")
        v.keys("ret")
        w.window("fox.exe")
        assert w.notes()[0] == "Z:\\home\\you\\Downloads ", w.notes()
        assert [f for f in here() if f.startswith(".") and f != ".update-timestamp"] == []


@test
def windows_programs():
    """A Windows installer runs, what it installs is in the Start menu, works, and goes again without a trace."""
    with start(memory=1536) as v:
        w = Windows(v)
        w.open("fox.exe")
        x, y = w.place()
        shot(v, "windows-fox")
        assert x > 60 and y > 60, "it is stuck in the corner"
        assert v.pixel(x + 300, y + 100) == 0xC82814, hex(v.pixel(x + 300, y + 100))

        # its keys, and what was copied in a program of Candor's, by a click from there
        v.open("notepad")
        v.type("from candor")
        v.keys("ctrl", "a")
        v.keys("ctrl", "c")
        v.keys("meta_l", "right")
        time.sleep(1)
        assert not w.app("fox.exe", "front")
        v.click(x + 60, y + 33)
        time.sleep(0.5)
        assert w.app("fox.exe", "front")
        v.keys("ctrl", "v")
        v.type(" and me")
        time.sleep(0.5)
        v.keys("alt", "tab")
        time.sleep(0.8)
        # one click both brings it to the front and presses the button
        assert not w.app("fox.exe", "front")
        v.click(x + 60, y + 76)
        assert wait(lambda: "pressed: from candor and me" in w.notes(), 6), w.notes()
        shot(v, "windows-pressed")
        # what it opens goes to Candor's own apps
        for what, app in (("Z:\\home\\you\\Documents\\fox.txt", "notepad"), ("Z:\\home\\you\\Music", "files")):
            v.click(x + 60, y + 33)
            v.keys("home")
            v.keys("shift", "end")
            v.type(what)
            v.click(x + 60, y + 76)
            mine = lambda: re.search(f"{app} /home/you/{what[12:]}$".replace("\\", "/"), v.sh("ps -o args"), re.M)
            assert wait(mine, 20), (what, w.notes(), v.sh("ps -o args"))
            time.sleep(1)
            shot(v, f"windows-opens-{app}")
            v.keys("alt", "f4")
            assert wait(lambda: not mine(), 8), app
            v.click(x + 200, y - 15)
            assert wait(lambda: w.app("fox.exe", "front"), 5), app
        v.keys("alt", "f4")
        assert wait(lambda: not w.app("fox.exe"), 10), "it does not end"

        # an installer with 32 bits, which has no window
        v.sh("open /home/you/Downloads/setup.exe")
        assert wait(lambda: w.app("setup.exe", "open"), 8)
        time.sleep(1.2)
        v.keys("ret")
        assert wait(lambda: "Fox Editor\t7.1\tThe Foxes" in w.installed(), 40), (w.installed(), w.notes())
        time.sleep(2)
        shot(v, "windows-installed")
        v.keys("esc")
        assert wait(lambda: not w.app("setup.exe"), 5)
        v.keys("meta_l")
        time.sleep(0.8)
        v.type("fox ed")
        time.sleep(0.8)
        shot(v, "windows-start")
        v.keys("ret")
        w.window("Fox Editor", 40)
        assert 'C:\\Program Files\\Fox Editor "a letter" /new' in w.notes(), w.notes()
        shot(v, "windows-editor")

        # nobody takes Wine away from under it
        v.open("windows")
        v.keys("meta_l", "left")
        time.sleep(1)
        shot(v, "windows-list")
        v.sh("pkill -f 'fox.exe'")
        assert wait(lambda: not w.app("Fox Editor"), 10)
        v.click(615, 155)
        time.sleep(1)
        shot(v, "windows-remove")
        v.click(615, 677)
        assert wait(lambda: "Fox" not in w.installed(), 30), w.installed()
        assert not v.sh(f"find {WINE}/drive_c -name 'Fox Editor.lnk'")
        time.sleep(2)

        # and all of it
        v.click(85, 677)
        time.sleep(1)
        shot(v, "windows-remove-all")
        v.click(615, 677)
        assert wait(lambda: v.sh("ls -A /home/you/Programs") == "", 20), v.sh("ls -lA /home/you/Programs")
        assert wait(lambda: not v.sh("pidof wineserver Xwayland"), 15), v.sh("ps")
        assert "stopped working" not in v.sh("why diary"), v.sh("why diary")
        time.sleep(1)
        shot(v, "windows-removed")


@test
def windows_truths():
    """Windows programs that only write, that crash, lack a file, need .NET or are ancient: Candor says what is the matter."""
    with start(memory=1536) as v:
        w = Windows(v)
        w.open("ask.exe")
        time.sleep(3)
        v.type("Sam")
        v.keys("ret")
        time.sleep(3)
        shot(v, "windows-ask")
        v.keys("esc")
        assert wait(lambda: not w.app("ask.exe"), 5)
        for name in ("crash.exe", "missing.exe"):
            w.open(name, 40)
            shot(v, f"windows-{name}")
            v.keys("esc")
            assert wait(lambda: not w.app(name), 5)
        # Windows itself has not run these since it has 64 bits
        w.open("old.exe", 40)
        shot(v, "windows-old")
        v.keys("ret")
        assert wait(lambda: not w.app("old.exe"), 15), v.sh("ps")
        v.sh("open /home/you/Downloads/net.exe")
        time.sleep(2)
        v.keys("ret")
        assert wait(lambda: v.app("windows"), 8), "nobody offers to get .NET"
        time.sleep(1)
        shot(v, "windows-net")


@test
def windows_games():
    """A Windows game draws with Direct3D, and is heard."""
    with Sounding(lambda d: None, memory=1536, chip3d=True) as v:
        w = Windows(v)
        w.open("game.exe")
        assert wait(lambda: "20 pictures" in w.notes(), 40), w.notes()
        print(next(n for n in w.notes() if n.startswith("drawn by")))
        x, y = w.place()
        assert v.pixel(x + 100, y + 150) == 0x336699, hex(v.pixel(x + 100, y + 150))
        shot(v, "windows-game")
        # a processor that is made up of programs does not get everything done in time
        assert wait(lambda: any(300 < p[2] < 450 and p[1] > 2.5 for p in heard("chip")), 15), heard("chip")


ASKS = r"""
#include <pulse/simple.h>
#include <stdio.h>
#include <stdlib.h>
#include <fcntl.h>
#include <errno.h>
int main() {
    pa_sample_spec s = {PA_SAMPLE_S16LE, 16000, 1};
    int e = 0;
    FILE *f = fopen("/home/you/heard.txt", "w");
    setvbuf(f, 0, _IONBF, 0);
    /* past the server, it does not work */
    fprintf(f, "direct %d\n", open("/dev/snd/pcmC0D0c", O_RDWR) < 0 ? errno : 0);
    pa_simple *p = pa_simple_new(0, "Ears", PA_STREAM_RECORD, 0, "listening", &s, 0, 0, &e);
    if (!p) { fprintf(f, "no %d\n", e); return 1; }
    for (;;) {
        short b[8000];
        int most = 0, i, ups = 0;
        if (pa_simple_read(p, b, sizeof b, &e) < 0) { fprintf(f, "end %d\n", e); return 1; }
        for (i = 0; i < 8000; i++) if (abs(b[i]) > most) most = abs(b[i]);
        for (i = 1; i < 8000; i++) ups += b[i - 1] < 0 && b[i] >= 0;
        fprintf(f, "%d %d\n", most, ups * 2);
    }
}
"""

# as old programs play: straight to ALSA
BEEPS = r"""
#include <alsa/asoundlib.h>
#include <math.h>
int main(int n, char **v) {
    snd_pcm_t *p;
    short b[882];
    if (snd_pcm_open(&p, v[1], SND_PCM_STREAM_PLAYBACK, 0) < 0) return 1;
    if (snd_pcm_set_params(p, SND_PCM_FORMAT_S16_LE, SND_PCM_ACCESS_RW_INTERLEAVED, 2, 44100, 1, 100000) < 0) return 2;
    for (int i = 0; i < atoi(v[2]) * 100; i++) {
        for (int k = 0; k < 441; k++) b[2 * k] = b[2 * k + 1] = 16000 * sin((i * 441 + k) * 2 * M_PI * 500 / 44100);
        snd_pcm_writei(p, b, 441);
    }
    return snd_pcm_drain(p);
}
"""


def small_program(d, name, source, libs):
    env = {**os.environ, "PATH": f"{OUT}/tools/gcc/bin:{os.environ['PATH']}"}
    with open(f"{WORK}/{name}.c", "w") as f:
        f.write(source)
    subprocess.run(["x86_64-candor-linux-gnu-gcc", "-w", "-o", f"{d}/{name}", f"{WORK}/{name}.c", *libs], check=True, env=env)


@test
def sound_listens():
    """A program hears silence until it may use the microphone; none gets past the question; every noise has a name."""
    def files(d):
        for name, source, libs in (("ears", ASKS, ["-lpulse-simple", "-lpulse"]), ("beeps", BEEPS, ["-lasound", "-lm"])):
            small_program(d, name, source, libs)
        shutil.copy(glob.glob(f"{OUT}/modules/lib/modules/*/kernel/sound/drivers/snd-aloop.ko")[0], d)
    with Sounding(files) as v:
        home = "/home/you"
        # a second sound card whose microphone hears what we play into it
        v.sh(f"insmod /run/songs/snd-aloop.ko; cp /run/songs/ears /run/songs/beeps {home}/; chown 1000:1000 {home}/*")
        s = sound(v, lambda s: len(s["inputs"]) == 2)
        assert len({i["name"] for i in s["inputs"]}) == 2, "two microphones of the same name"
        v.sh("sound use 'Microphone (Loop'")
        sound(v, lambda s: any(i["used"] and "Loopback" in i["name"] for i in s["inputs"]))
        v.sh("(while :; do /run/songs/beeps plughw:CARD=Loopback,DEV=1 20; done) > /dev/null 2>&1 &")

        run = lambda f: (v.sh(f"open {home}/{f}"), wait(lambda: any(a["open"] for a in v.state()["apps"]), 10), time.sleep(0.8), v.keys("ret"))
        run("ears")
        levels = lambda: [tuple(map(int, l.split())) for l in v.sh(f"cat {home}/heard.txt").split("\n")[1:]]
        sound(v, lambda s: s["listening"] and s["listening"][0]["allowed"] is None)
        assert wait(lambda: len(levels()) >= 3, 10), v.sh(f"cat {home}/heard.txt")
        shot(v, "sound-asks")
        assert "direct 13" in v.sh(f"cat {home}/heard.txt"), "a program can open the microphone itself"
        assert all(l == (0, 0) for l in levels()), levels()
        v.click(1046, 683)
        sound(v, lambda s: s["listening"][0]["allowed"] is True)
        n = len(levels()) + 1
        assert wait(lambda: len(levels()) > n + 2, 10)
        assert all(most > 3000 and abs(hz - 500) <= 6 for most, hz in levels()[n:]), levels()
        shot(v, "sound-listens")
        assert "is listening" in v.sh("sound")
        v.sh("sound ears deaf")
        sound(v, lambda s: s["listening"][0]["allowed"] is False)
        n = len(levels()) + 1
        assert wait(lambda: len(levels()) > n + 1, 10)
        assert all(l == (0, 0) for l in levels()[n:]), levels()
        # and that answer is kept, by root's leave alone
        assert v.sh("setuidgid you cat /data/sound/settings.json") != v.sh("cat /data/sound/settings.json")
        # its window opens late, because it says nothing
        assert wait(lambda: any(a["open"] and a["front"] for a in v.state()["apps"]), 25), v.state()["apps"]
        time.sleep(0.5)
        v.keys("alt", "f4")
        assert wait(lambda: not v.state()["sound"]["listening"], 10)

        # one of those programs that know nothing of a sound server
        v.sh(f"printf '#!/bin/sh\n{home}/beeps default 2\n' > {home}/beep.sh; chmod 755 {home}/beep.sh; chown 1000:1000 {home}/beep.sh")
        run("beep.sh")
        assert wait(lambda: seconds_heard("chip") > 1.8, 15), (seconds_heard("chip"), v.sh("sound noises"))
        time.sleep(1)
        parts = heard("chip")
        assert len(parts) == 1 and abs(parts[0][2] - 500) < 2 and abs(parts[0][1] - 2) < 0.1 and parts[0][4] < 2, parts
        assert "beep.sh" in v.sh("sound noises"), v.sh("sound noises")
        v.click(1253, 745)
        time.sleep(0.8)
        v.click(1140, 685)
        time.sleep(0.8)
        shot(v, "sound-noise")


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
        assert wait(lambda: v.sh("ls /media") == "", 5), v.sh("ls /media")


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


class Air:
    """Other Wi-Fi devices near the PC: radios that exist only in software, on
    a network of their own, with a real hostapd running the router."""

    def __init__(self, **k):
        d = f"{WORK}/air"
        os.makedirs(d)
        ko = glob.glob(f"{OUT}/modules/lib/modules/*/kernel/drivers/net/wireless/virtual/mac80211_hwsim.ko")[0]
        for f in (f"{OUT}/hostapd", f"{OUT}/iw", ko):
            shutil.copy(f, d)
        subprocess.run(["mke2fs", "-q", "-t", "ext4", "-d", d, f"{d}.img", "24M"], check=True)
        self.v = v = start(disks=[f"{d}.img"], cable=False, **k)
        v.sh("mkdir -p /run/air /run/wifi-test; mount -o ro /dev/sda /run/air; modprobe mac80211")
        v.sh("insmod /run/air/mac80211_hwsim.ko radios=3; unshare -n sleep 100000 & echo $! > /run/wifi-test/pid; sleep 1")
        self.pid = v.sh("cat /run/wifi-test/pid")
        for i in (1, 2):
            v.sh(f"/run/air/iw phy phy{i} set netns {self.pid}")
        self.there("ip link set lo up")

    def there(self, cmd):
        return self.v.sh(f"nsenter -t {self.pid} -n sh -c '{cmd}'")

    def router(self, n, name, password=None, kind="WPA-PSK", dhcp=True, dns="", more=""):
        """Put a router on the air, with radio 1 or 2."""
        conf = f"interface=wlan{n}\ndriver=nl80211\nssid={name}\nhw_mode=g\nchannel={1 + 5 * (n - 1)}\n{more}\n"
        if password:
            conf += f"wpa=2\nwpa_key_mgmt={kind}\nrsn_pairwise=CCMP\n"
            conf += f"sae_password={password}\nieee80211w=2\n" if kind == "SAE" else f"wpa_passphrase={password}\nieee80211w=1\n"
        t, ip = f"/run/wifi-test/{n}", f"192.168.{50 + n}"
        self.v.sh(f"cat > {t}.conf <<'X'\n{conf}X\ncat > {t}.dhcp <<'X'\nstart {ip}.100\nend {ip}.150\ninterface wlan{n}\n"
                  f"option subnet 255.255.255.0\noption router {ip}.1\noption dns {ip}.1\nlease_file {t}.leases\npidfile {t}.dhcp.pid\nX\n"
                  f"touch {t}.leases; echo '{dns or 'nobody 192.168.50.1'}' > {t}.dns")
        self.there(f"/run/air/hostapd -B -P {t}.pid {t}.conf")
        self.there(f"ip addr flush dev wlan{n}; ip addr add {ip}.1/24 dev wlan{n}")
        if dhcp:
            self.there(f"udhcpd -S {t}.dhcp; dnsd -d -c {t}.dns -i {ip}.1")

    def gone(self, n):
        pid = self.v.sh(f"cat /run/wifi-test/{n}.pid")
        said = self.there(f"kill {pid} $(cat /run/wifi-test/{n}.dhcp.pid); ip addr flush dev wlan{n}; pkill -f {n}.dns")
        assert wait(lambda: self.v.sh(f"ls -d /proc/{pid} 2>/dev/null") == "", 10), f"the test could not switch the router off: {pid} {said}"

    def __enter__(self):
        return self

    def __exit__(self, *e):
        return self.v.__exit__(*e)


def said(v, what, seconds=30):
    """Wait until the Wi-Fi state is like this."""
    r = wait(lambda: (w := v.state()["wifi"]) and what(w) and w, seconds)
    assert r, json.dumps(v.state()["wifi"]) + "\n" + v.sh("tail -40 /run/log/wifi.log; dmesg | tail -5")
    return r


def joined(name):
    return lambda w: isinstance(w["join"], dict) and w["join"].get("Joined", {}).get("name") == name


def reach(v, what, seconds=45):
    got = wait(lambda: v.state()["reach"] == what, seconds)
    assert got, f"{v.state()['reach']} instead of {what}\n" + v.sh("ip addr; ip route; cat /run/resolv.conf; cat /run/net/*; cat /proc/net/arp")


@test
def wifi_home():
    """Joins a home network with the mouse, and says which part of the way to the internet is broken."""
    with Air() as a:
        v = a.v
        a.router(1, "Home", "correct horse")
        v.keys("meta_l", "n")
        said(v, lambda w: [s["name"] for s in w["spots"]] == ["Home"])
        time.sleep(0.6)
        shot(v, "wifi-list")
        v.click(1100, 632)
        time.sleep(0.5)
        v.type("wrong horse")
        v.keys("ret")
        said(v, lambda w: w["failed"] and w["failed"]["why"] == "WrongPassword")
        time.sleep(0.5)
        shot(v, "wifi-wrong")
        v.keys("ctrl", "a")
        v.type("correct horse")
        v.keys("ret")
        said(v, joined("Home"))
        reach(v, "Online")
        s = v.state()
        assert s["wifi_address"].startswith("192.168.51."), s["wifi_address"]
        time.sleep(0.5)
        shot(v, "wifi-online")
        # the password: on the disk for root alone, and nowhere else
        assert v.sh("stat -c '%a %u' /data/wifi.json") == "600 0" and "correct horse" in v.sh("cat /data/wifi.json")
        assert "correct horse" not in json.dumps(s) + v.sh("cat /run/log/* /run/wifi-steward/*; dmesg; for p in /proc/[0-9]*; do cat $p/cmdline; done")
        # what listens to strangers has few rights
        status = v.sh("cat /proc/$(pidof wpa_supplicant)/status")
        assert re.search(r"Uid:\s+900\s+900\s+900", status) and re.search(r"CapEff:\s+0000000000003000", status), status
        assert "NoNewPrivs:\t1" in status, status

        a.there("pkill dnsd")
        v.keys("esc")
        v.keys("meta_l")
        time.sleep(0.5)
        v.type("wifi")
        v.keys("ret")  # looking at it checks it
        reach(v, "NoInternet")
        time.sleep(2.5)
        shot(v, "wifi-no-internet")
        assert any("beyond the router" in f["title"] for f in v.state()["findings"])
        a.there("ip addr flush dev wlan1")
        reach(v, "NoRouter")

        a.gone(1)
        said(v, lambda w: w["join"] == "Idle")
        assert v.state()["reach"] == "Unknown" and not v.sh("ip route")
        a.router(1, "Home", "correct horse")
        said(v, joined("Home"), 75)
        reach(v, "Online")
        print("came back by itself after the router did")


@test
def wifi_kinds():
    """WPA3, open, hidden and sign-in networks; remembered and forgotten; off and on."""
    with Air() as a:
        v = a.v
        a.router(1, "Garden", "longer password", "SAE")
        a.router(2, "Hotel", dns="* 192.168.52.1", more="ignore_broadcast_ssid=1")
        out = v.sh("echo 'the wrong password' | wifi join Garden")
        assert "not the password" in out, out
        out = v.sh("echo 'longer password' | wifi join Garden")
        assert "Connected" in out, out + v.sh("cat /run/log/wifi.log")
        reach(v, "Online")
        assert "Garden" in v.sh("wifi")

        assert "Hotel" not in json.dumps(v.state()["wifi"]["spots"]), "a hidden network is in the list"
        # a mistake elsewhere: back to where we were, but still told about it
        out = v.sh("echo 'some guess' | wifi join Hotel")
        assert "not" in out, out
        w = said(v, joined("Garden"))
        assert w["failed"]["name"] == "Hotel", w

        assert "Connected" in v.sh("echo | wifi join Hotel")
        reach(v, "SignIn")
        time.sleep(2.5)
        v.keys("meta_l", "n")
        time.sleep(1.5)
        shot(v, "wifi-sign-in")
        # its page is one click away, and without a browser it says how to get one
        v.click(1070, 523)
        assert wait(lambda: v.app("browser"), 8), v.shot(f"{OUT}/sign-in.png")
        time.sleep(1)
        shot(v, "wifi-sign-in-page")
        v.keys("alt", "f4")
        assert v.state()["wifi_address"].startswith("192.168.52."), "kept the address from the network before"

        v.sh("wifi forget Hotel")
        said(v, joined("Garden"), 60)
        v.sh("wifi off")
        said(v, lambda w: w["radio"] == "Off")
        assert "pidof" not in v.sh("pidof wpa_supplicant") and "UP" not in v.sh("ip link show wlan0 | head -1").split(">")[0]
        time.sleep(1)
        shot(v, "wifi-off")
        # as after switching the PC off and on
        v.sh("pkill -f 'candor steward'")
        v.until("why --json", "network|wifi", 20)
        said(v, lambda w: w["radio"] == "Off")
        v.sh("wifi on")
        said(v, joined("Garden"), 60)
        saved = v.sh("cat /data/wifi.json")
        assert b"Garden".hex() in saved and b"Hotel".hex() not in saved, saved


@test
def wifi_trouble():
    """A router that gives no address, and one whose password was changed."""
    with Air() as a:
        v = a.v
        a.router(1, "Mute", "correct horse", dhcp=False)
        assert "Connected" in v.sh("echo 'correct horse' | wifi join Mute")
        reach(v, "NoAddress")
        a.gone(1)
        a.router(1, "Mute", "changed horse")
        w = said(v, lambda w: w["failed"], 90)
        assert w["failed"]["why"] == "WrongPassword" and w["failed"]["saved"], w
        v.keys("meta_l", "n")
        time.sleep(1.5)
        shot(v, "wifi-changed")
        v.type("changed horse")  # the cursor is already there
        v.keys("ret")
        said(v, joined("Mute"))


# Cards that many PCs have, by the numbers they go by.
CARDS = """
iwl3945 8086:4222   iwl4965 8086:4229       iwlwifi 8086:0085       iwlwifi 8086:08B1       iwlwifi 8086:24FD
iwlwifi 8086:2723   iwlwifi 8086:A0F0       iwlwifi 8086:51F0       iwlwifi 8086:272B       ath5k 168C:001C
ath9k 168C:0032     ath9k 168C:0036         ath10k_pci 168C:003E    ath10k_pci 168C:0042    ath11k_pci 17CB:1103
rtl8192ce 10EC:8176 rtl8188ee 10EC:8179     rtl8723be 10EC:B723     rtl8821ae 10EC:8821     rtw88_8822be 10EC:B822
rtw88_8821ce 10EC:C821 rtw88_8822ce 10EC:C822 rtw89_8852be 10EC:B852 rtw89_8852ce 10EC:C852 mt7921e 14C3:7961
mt7921e 14C3:0616   mt7925e 14C3:7925       rt2800pci 1814:3290     brcmfmac 14E4:43A3      bcma 14E4:4727
mwifiex_pcie 11AB:2B38 ath12k 17CB:1107
rtl8xxxu usb:0BDA:8179 rtl8187 usb:0BDA:8187 mt7601u usb:148F:7601 ath9k_htc usb:0CF3:9271 rt2800usb usb:148F:5370
rtw88_8821cu usb:0BDA:C811 rtw88_8812au usb:0BDA:8812 mt76x2u usb:0E8D:7612 mt7921u usb:0E8D:7961 rt73usb usb:148F:2573
r8723bs sdio:024C:B723 brcmfmac sdio:02D0:A9A6
""".split()


@test
def wifi_cards():
    """Finds the driver of common cards, and explains cards that cannot work."""
    with start(cable=False) as v:
        def alias(c):
            bus, a, b = ("pci:" + c if c.count(":") == 1 else c).split(":")
            return {"pci": f"pci:v0000{a}d0000{b}sv00001028sd00000010bc02sc80i00",
                    "usb": f"usb:v{a}p{b}d0200dc00dsc00dp00icFFiscFFipFFin00",
                    "sdio": f"sdio:c07v{a}d{b}"}[bus]
        cards = list(zip(CARDS[::2], CARDS[1::2]))
        for i in range(0, len(cards), 8):  # the shell takes 1 KB a line
            v.sh("modprobe -q -a " + " ".join(alias(c) for _, c in cards[i:i + 8]))
        loaded = v.sh("cut -d' ' -f1 /proc/modules").split()
        missing = [f"{d} ({c})" for d, c in cards if d not in loaded]
        assert not missing, f"no driver for {missing}"
        print(f"{len(cards)} cards, {len(loaded)} modules, all load")
        log = v.sh("dmesg")
        assert not re.search("Unknown symbol|disagrees|BUG|Oops", log)
        # this one is packed like all firmware, so it shows that the kernel can unpack it
        assert "Loaded X.509 cert" in log and "regulatory.db" not in log, log
        v.sh("wifi")
        v.keys("meta_l", "n")
        time.sleep(1)
        shot(v, "wifi-no-card")
        assert v.state()["wifi"]["radio"] == "NoCard"

        def pretend(vendor, driver):
            d = "/run/pretend/0000:03:00.0"
            v.sh(f"umount /sys/bus/pci/devices 2>/dev/null; rm -rf /run/pretend; mkdir -p {d}; cd {d}; echo 0x028000 > class; echo 0x{vendor} > vendor; "
                 f"echo 0x4331 > device; echo pci:none{vendor} > modalias; {f'ln -s /x/{driver} driver;' if driver else ''} cd /; "
                 "mount --bind /run/pretend /sys/bus/pci/devices; echo add > /sys/class/net/lo/uevent")
        why = lambda w: isinstance(w["radio"], dict) and w["radio"]["Unusable"]
        pretend("14e4", None)
        r = said(v, why, 10)["radio"]["Unusable"]
        assert "Broadcom does not allow" in r and "14e4:4331" in r, r
        time.sleep(0.6)
        shot(v, "wifi-broadcom")
        pretend("8086", "iwlwifi")
        r = said(v, lambda w: why(w) and "Intel" in why(w), 25)["radio"]["Unusable"]
        assert "did not start" in r and "driver iwlwifi" in r, r


# ---- Bluetooth ----

class Nearby(Sounding):
    """A PC with a Bluetooth adapter in its USB socket, and a room around it for
    devices that Bumble plays. Between them is the emulator that comes with BlueZ."""

    def __init__(self, files=lambda d: None):
        sys.path[:0] = [f"{os.path.dirname(os.path.abspath(__file__))}/bluetooth", *glob.glob(f"{OUT}/src/bumble-*"), *glob.glob(f"{OUT}/src/pyee-*")]
        import sbc, things
        self.sbc, self.things, usb = sbc, things, f"{WORK}/usb"
        super().__init__(files, extra=["-chardev", f"socket,id=bt,path={usb},server=on,wait=off", "-device", "usb-redir,chardev=bt,bus=usb.0,id=adapter"])
        self.room = things.Room(WORK, f"{OUT}/air", usb)
        self.do = self.room.do
        assert self.v.state()["bluetooth"]["radio"] == "None"
        self.room.plug()
        self.said(lambda b: b["radio"] == "On", 20)

    def __enter__(self):
        return self

    def __exit__(self, error, *e):
        if error and self.room.dongle:
            d = self.room.dongle
            print(f"voices: alt {d.alt}, speaking {d.speaking}, {len(d.voice_in)} pieces wait for the PC, {len(d.voice_out)} for the air; isochronous packets from the PC: {d.voices}")
            print(self.v.sh("tail -20 /run/log/sound*; tail -10 /run/log/bluetooth.log; dmesg | tail -8; sound; ps -o stat,args | grep -E 'ear[s]|sound-serve[r]'; tail -n 3 /home/you/heard.txt"))
            print("The last words between the PC and its adapter:")
            print("\n".join(f"{t % 1000:.3f} {who} {what}" for t, who, what in [p for p in self.room.dongle.past if not p[2].startswith("1305")][-60:]))
        return super().__exit__(error, *e)

    def said(self, what, seconds=30):
        """Wait until the Bluetooth state is like this."""
        r = wait(lambda: (b := self.v.state()["bluetooth"]) and what(b) and b, seconds)
        assert r, json.dumps(self.v.state()["bluetooth"]) + "\n" + self.v.sh("tail -40 /run/log/bluetooth.log; dmesg | tail -5")
        return r

    def on(self, thing, yes=True, seconds=20):
        return self.said(lambda b: [d for d in b["devices"] if d["name"] == thing.name and d["connected"] == yes], seconds)

    def connect(self, thing):
        out = self.v.sh(f"bluetooth connect '{thing.name}'", 80)
        assert "is connected" in out, out + self.v.sh("tail -20 /run/log/bluetooth.log")

    def pc(self):
        from bumble.hci import Address
        return Address("00:AA:01:00:00:42", Address.PUBLIC_DEVICE_ADDRESS)


def near(b):
    return [d["name"] for d in b["devices"]]


@test
def bluetooth_headphones():
    """Pairs a headset with the mouse, plays without gaps, listens to its buttons and its wheel, and does not go on aloud when it is gone."""
    def files(d):
        tone(f"{d}/3.wav", 441, 60)
    with Nearby(files) as n:
        v, room, T = n.v, n.room, n.things
        assert v.sh("pidof bluetoothd") == "", "the service runs though nobody needs it"
        ears = room.add(T.Ears("Aria 5", mic=True, kind=T.HEADSET, battery=80))
        room.add(T.Thing("Robin's phone", T.PHONE))
        room.add(T.Thing("", T.PHONE))
        v.click(1183, 745)
        b = n.said(lambda b: len(near(b)) > 1)
        assert near(b) == ["Aria 5", "Robin's phone"], near(b)
        time.sleep(0.8)
        shot(v, "bluetooth-found")
        v.click(1150, 333)
        time.sleep(0.6)
        v.click(1268, 371)
        n.on(ears)
        n.said(lambda b: b["devices"][0]["battery"] == 80, 10)
        time.sleep(0.5)
        shot(v, "bluetooth-connected")
        v.keys("esc")
        s = sound(v, out_of("Aria 5"))
        assert any(i["used"] and "Aria" not in i["name"] for i in s["inputs"]), "took the bad microphone of the headset though there is another"
        # what listens to strangers has few rights, and what it remembers is for nobody else
        status = v.sh("cat /proc/$(pidof bluetoothd)/status")
        assert re.search(r"Uid:\s+902\s+902\s+902", status) and re.search(r"CapEff:\s+0000000000001400", status) and "NoNewPrivs:\t1" in status, status
        assert v.sh("setuidgid you ls /data/lib/bluetooth 2>&1").endswith("Permission denied")
        assert "handsfree" not in v.sh("setuidgid you ls /run/bluetooth 2>&1")

        v.sh("cp /run/songs/3.wav /home/you/; chown 1000:1000 /home/you/3.wav; open /home/you/3.wav")
        assert wait(lambda: ears.packets > 200, 20), (ears.packets, ears.log, v.sh("sound"))
        # the wheel on it, and the keys here, turn the same thing
        n.do(ears.turn(100))
        sound(v, lambda s: 77 <= s["volume"] <= 80)
        ears.log.clear()
        v.keys("volumeup")
        assert wait(lambda: any(w.startswith("volume 1") for _, w in ears.log), 5), ears.log
        for key, there in (("PAUSE", False), ("PLAY", True)):
            time.sleep(1)
            n.do(ears.press(key))
            assert wait(lambda: ears.playing == there, 10), (key, ears.log)
        del ears.music[:]
        time.sleep(6)
        music = bytes(ears.music)
        assert ears.lost == 0, f"{ears.lost} packets were lost"

        # nobody wants the whole bus to hear it
        n.do(ears.off())
        n.on(ears, False)
        s = sound(v, lambda s: s["hushed"])
        assert "Aria 5" in s["hushed"] and out_of("Speakers")(s), s
        time.sleep(1.5)
        shot(v, "bluetooth-gone")
        assert not heard("chip"), "went on aloud"
        n.do(ears.around(True))
        n.connect(ears)
        sound(v, lambda s: not s["hushed"] and out_of("Aria 5")(s))
        assert wait(lambda: ears.playing, 10), ears.log

        # the adapter is pulled out, and put back
        room.pull()
        n.said(lambda b: b["radio"] == "None", 10)
        assert wait(lambda: not v.sh("pidof bluetoothd"), 10)
        assert out_of("Speakers")(v.state()["sound"])
        # nobody has said that the headset is not theirs any more, so it is waited for
        time.sleep(1)
        assert [(d["name"], d["paired"]) for d in v.state()["bluetooth"]["devices"]] == [("Aria 5", True)], v.state()["bluetooth"]
        room.plug()
        n.said(lambda b: b["radio"] == "On", 20)
        assert v.sh("pidof bluetoothd"), "a headset that belongs here cannot come back"
        samples, rate, bad = n.sbc.unpack(music[:len(music) // 119 * 119])
        hz, strength, hole = n.sbc.about(samples, rate)
        assert bad == 0 and len(samples) / rate > 5 and abs(hz - 441) < 1 and hole < 2, (len(samples) / rate, bad, hz, strength, hole)


@test
def bluetooth_listens():
    """The microphone of a headset, in both of the ways that there are, and what that does to its sound."""
    def files(d):
        small_program(d, "ears", ASKS, ["-lpulse-simple", "-lpulse"])
        tone(f"{d}/3.wav", 441, 60)
    with Nearby(files) as n:
        v, room, T = n.v, n.room, n.things
        home = "/home/you"
        wide = room.add(T.Ears("Aria 5", mic=True, kind=T.HEADSET))
        old = room.add(T.Ears("Old Faithful", mic=True, kind=T.HEADSET, wide=False))
        n.connect(wide)
        v.sh(f"cp /run/songs/ears /run/songs/3.wav {home}/; chown 1000:1000 {home}/*; open {home}/3.wav")
        assert wait(lambda: wide.packets > 50, 20), wide.log
        v.sh(f"open {home}/ears")
        assert wait(lambda: any(a["name"] == "ears" and a["open"] for a in v.state()["apps"]), 15), v.state()["apps"]
        time.sleep(1)
        v.keys("ret")
        sound(v, lambda s: s["listening"])
        v.sh("sound ears listen")
        sound(v, lambda s: s["listening"][0]["allowed"])
        time.sleep(1)
        assert wide.call is None and not v.state()["sound"]["like_a_phone"], "makes the music worse without need"
        levels = lambda: [tuple(map(int, l.split())) for l in v.sh(f"tail -n +2 {home}/heard.txt").split("\n") if l]
        voices = {}
        for ears, spare in ((wide, 20), (old, 20)):
            if ears is old:
                n.connect(ears)
            del ears.voice[:]
            v.sh(f"sound use '{ears.name}'; sound use '{ears.name}'")
            s = sound(v, lambda s: s["like_a_phone"] == ears.name and any(i["used"] and i["name"] == ears.name for i in s["inputs"]), spare)
            count = len(levels()) + 4
            assert wait(lambda: len(levels()) >= count, 20), levels()[-5:]
            # Every few seconds, QEMU throws some milliseconds of the voice away ("bufpq overflow" with
            # debug=4 for usb-redir), which clicks. Measured: every strange piece came right after that.
            # The more this computer has to do, the more often, so this looks at up to three stretches.
            for left in (2, 1, 0):
                since = time.time()
                assert wait(lambda: len(levels()) >= count + 10, 20), levels()[-5:]
                # ten halves of a second
                assert 3.5 < time.time() - since < 6.5, (ears.name, time.time() - since)
                got = levels()[count:count + 10]
                if sum(most > 3000 and abs(hz - 500) <= 6 for most, hz in got) >= 8:
                    break
                assert left, (ears.name, got)
                count = len(levels())
            assert wait(lambda: len(ears.voice) > 100000, 20), len(ears.voice)
            voices[ears.name] = bytes(ears.voice[-80000:])
            if ears is wide:
                v.click(1253, 745)
                time.sleep(1)
                shot(v, "bluetooth-telephone")
                v.keys("esc")
        # back to good sound as soon as nobody listens
        v.sh("sound ears deaf")
        assert wait(lambda: old.call is None and old.playing, 15), (old.log, v.sh("sound"))
        assert not v.state()["sound"]["like_a_phone"]

        packed, wrong = n.sbc.voice(voices["Aria 5"])
        samples, rate, bad = n.sbc.unpack(packed)
        hz, strength, hole = n.sbc.about(samples, rate)
        # (what does not arrive is not answered, so the same milliseconds are missing here)
        assert wrong <= 60 and bad == 0 and rate == 16000 and abs(hz - 441) < 2 and hole < 12, (wrong, bad, rate, hz, strength, hole)
        plain = voices["Old Faithful"]
        hz, strength, hole = n.sbc.about(struct.unpack(f"<{len(plain) // 2}h", plain), 8000)
        assert abs(hz - 441) < 2 and hole < 12, (hz, strength, hole)


H, E, L, O, SPACE = 0x0B, 0x08, 0x0F, 0x12, 0x2C


@test
def bluetooth_hands():
    """A keyboard with its code typed wrong and right, a modern mouse, what comes back by itself, and nobody who locks themselves out."""
    with Nearby() as n:
        v, room, T = n.v, n.room, n.things
        keys, mouse = room.add(T.Hands("Type One")), room.add(T.LowMouse("Swift"))
        phone = room.add(T.Thing("Robin's phone", T.PHONE))
        v.sh("(bluetooth connect 'Type One' > /tmp/said 2>&1; echo over >> /tmp/said) &")
        code = lambda: n.said(lambda b: b["question"], 30)["question"]["Type"]["code"]
        assert code() == "427093"
        time.sleep(0.8)
        shot(v, "bluetooth-code")
        n.do(keys.type_code(room.dongle, "111111"))
        n.said(lambda b: b["failed"] and b["failed"]["why"] == "WrongCode")
        assert wait(lambda: "over" in v.sh("cat /tmp/said"), 10) and "did not agree" in v.sh("cat /tmp/said"), v.sh("cat /tmp/said")
        v.keys("esc")
        v.sh("(bluetooth connect 'Type One' > /tmp/said 2>&1; echo over >> /tmp/said) &")
        n.do(keys.type_code(room.dongle, code()))
        n.on(keys)
        v.keys("esc")
        n.connect(mouse)
        n.said(lambda b: [d for d in b["devices"] if d["name"] == "Swift" and d["battery"] == 66], 10)
        out = v.sh("bluetooth connect \"Robin's phone\"", 60)
        assert "cannot do anything with a phone" in out, out

        v.sh("echo > /home/you/a.txt; chown 1000:1000 /home/you/a.txt; open /home/you/a.txt")
        assert wait(lambda: any(a["open"] and a["front"] for a in v.state()["apps"]), 15)
        time.sleep(1)
        def types(what=(H, E, L, L, O)):
            n.do(keys.type(what))
            time.sleep(0.3)
            v.keys("ctrl", "s")
            time.sleep(1)
            return v.sh("cat /home/you/a.txt")
        assert types() == "hello"
        # switched off and on, and after the service fell over
        for how in ("off", "crash"):
            if how == "off":
                n.do(keys.off())
                n.do(mouse.off())
            else:
                v.sh("kill -9 $(pidof bluetoothd)")
            n.on(keys, False)
            n.on(mouse, False)
            n.said(lambda b: b["radio"] == "On", 15)
            assert wait(lambda: not keys.link and not mouse.link, 20), "the devices were not hung up on"
            n.do(mouse.around(True, False))
            n.do(keys.wake(n.pc()))
            n.on(mouse)
            n.on(keys)
            time.sleep(0.5)
        assert types() == "hellohello", v.sh("cat /home/you/a.txt")

        # now this mouse is the only one, and it does the clicking
        v.sh("echo -n serio1 > /sys/bus/serio/drivers/psmouse/unbind; cd /sys/bus/usb/drivers/usbhid; for i in *:1.0; do echo -n $i > unbind; done")
        def click(x, y):
            for _ in range(12):
                n.do(mouse.move(120, 120))  # into the corner
            px, py = 1359.0, 767.0
            while abs(px - x) > 6 or abs(py - y) > 6:
                dx, dy = (0 if abs(d) <= 6 else max(-14, min(14, round(d / 1.85))) or (1 if d > 0 else -1) for d in (x - px, y - py))
                size = math.hypot(dx, dy)
                k = 0.85 + min(size / 14, 1.6)
                px, py = min(px + dx * k, 1359), min(py + dy * k, 767)
                n.do(mouse.move(dx, dy))
            time.sleep(0.2)
            n.do(mouse.move(0, 0, 1))
            time.sleep(0.1)
            n.do(mouse.move(0, 0, 0))
            time.sleep(0.8)
        click(1183, 745)
        n.said(lambda b: b["looking"], 10)
        click(1314, 262)
        shot(v, "bluetooth-last-mouse")
        assert v.state()["bluetooth"]["radio"] == "On", "switched off, and now nobody can switch it on again"

        # it was paired with another PC in between, and has forgotten this one
        from bumble.keys import MemoryKeyStore
        mouse.d.keystore = MemoryKeyStore()
        n.do(mouse.off())
        n.on(mouse, False)
        n.do(mouse.around(True, False))
        f = n.said(lambda b: b["failed"] and b["failed"]["name"] == "Swift", 20)["failed"]
        assert f["why"] == "Forgotten", f
        assert wait(lambda: any("cannot connect" in f["title"] for f in v.state()["findings"]), 10), v.state()["findings"]
        shot(v, "bluetooth-forgotten")
        v.sh("bluetooth forget Swift")
        n.said(lambda b: "Swift" not in [d["name"] for d in b["devices"] if d["paired"]])
        n.do(mouse.around(True))
        n.connect(mouse)
        v.sh("bluetooth off")
        n.said(lambda b: b["radio"] == "Off")
        assert wait(lambda: not v.sh("pidof bluetoothd"), 10)


# ---- new versions ----


def updating(name, **k):
    """A PC with Candor on its disk, and the place on the internet where new versions are."""
    d = f"{WORK}/disk.img"
    if not os.path.exists(d):
        subprocess.run(["cp", "--sparse=always", f"{versions.folder(ISO)}/disk.img", d], check=True)
        os.mkdir(f"{WORK}/web")
    web = versions.Releases(f"{WORK}/web", ISO)
    web.newest = name
    return web, VM(memory=512, disks=[d], net=web.net, **k)


def updates_of(v):
    return v.state()["updates"]


def stage(v):
    """The name of what is going on, and what is known about it."""
    s = updates_of(v)["stage"]
    return (s, {}) if isinstance(s, str) else next(iter(s.items()))


GETTING = "/data/update/get"


def restart(v, picture=None):
    """From the Start menu."""
    v.keys("meta_l")
    time.sleep(0.8)
    if picture:
        shot(v, picture)
    v.click(92, 641)
    v.again()


@test
def updates():
    """Fetches a new version while you work, whoever offers it; it takes over at the next start, and the one before can return."""
    web, pc = updating(versions.GOOD)
    with pc as v:
        v.boot(100)
        old = updates_of(v)["now"]["name"]
        # as long as an image trusts no key, it says so
        keys, said = json.loads(v.sh("cat /usr/share/candor/updates.json"))["keys"], v.sh("update")
        assert ("did not say where" in said) == (not keys), said
        web.attach(v)

        # signed by somebody else
        d = f"{WORK}/stranger"
        os.mkdir(d)
        with open(f"{web.all}/{versions.GOOD}/candor.update", "rb") as f:
            text = f.read()
        with open(f"{d}/candor.txt", "wb") as f:
            f.write(text.split(b"\n", 1)[1])
        versions.sign(f"{web.all}/stranger", f"{d}/candor.txt")
        with open(f"{d}/updates.json", "w") as f:
            f.write('{"keys": []}')
        for step in (["trust", f"{web.all}/stranger.pub", f"{d}/updates.json"], ["seal", d, f"{d}/updates.json"]):
            subprocess.run([sys.executable, "-I", f"{TOP}/tools/release.py", *step], check=True, stdout=subprocess.DEVNULL)
        with open(f"{d}/candor.update", "rb") as f:
            web.instead[f"{versions.GOOD}/candor.update"] = f.read()
        v.open("settings", "updates")
        v.keys("meta_l", "up")
        time.sleep(1)
        shot(v, "updates-first")
        assert "signature is not that of Candor's makers" in v.sh("update now")
        shot(v, "updates-stranger")
        assert web.asked and not web.came_for(), web.asked
        web.instead.clear()

        # the real one, over a slow connection that breaks twice
        web.asked.clear()
        web.pace, web.cut, web.cuts = 4 << 20, 3 << 20, 2
        v.sh("update now > /run/now.txt 2>&1 &")
        assert wait(lambda: stage(v)[1].get("done", 0) > 1 << 20, 40), (updates_of(v), v.sh("cat /run/now.txt /run/log/update.log; tail -n 5 /run/log/steward.log"), web.asked)
        ps = v.sh("ps -o user,args | grep update-ge[t]")
        assert ps.startswith("903"), ps
        shot(v, "updates-fetching")
        assert wait(lambda: stage(v)[0] in ("Writing", "Ready"), 60), updates_of(v)
        assert not web.cuts
        assert wait(lambda: stage(v)[0] == "Ready", 60), updates_of(v)
        print(f"{web.sent >> 20} MB fetched for a version of {sum(os.path.getsize(f'{web.all}/{versions.GOOD}/{n}') for n in ('linux', 'start.img', 'system.img')) >> 20} MB")
        assert web.sent < 60 << 20
        assert all("you" not in (a[3] or "") and "Candor" not in (a[3] or "") for a in web.asked), web.asked
        assert v.sh(f"ls -A {GETTING}; mount | grep /run/medium") .endswith(")") and " (ro," in v.sh("mount | grep /run/medium"), v.sh("mount | grep /run/medium")
        assert not v.sh(f"ls -A {GETTING}")
        assert wait(lambda: "takes over the next time" in v.sh("cat /run/now.txt"), 5), v.sh("cat /run/now.txt")
        time.sleep(0.5)
        shot(v, "updates-ready")

        # at the next start, and not before
        assert updates_of(v)["now"]["name"] == old
        restart(v, "updates-start-menu")
        assert updates_of(v)["now"]["name"] == versions.GOOD
        assert "candor.trial" in v.sh("cat /proc/cmdline")
        assert wait(lambda: "new=\ntried=\n" in v.sh("head -c 60 /run/medium/candor/state"), 30), v.sh("head -c 60 /run/medium/candor/state")
        assert "run=b" in v.sh("head -c 60 /run/medium/candor/state")
        time.sleep(1.5)
        shot(v, "updates-new")
        assert f"This is Candor {versions.GOOD} now" in v.sh("why diary")
        assert v.sh("cat /home/you/Documents/note.txt") == "bring me along"

        # back again
        v.open("settings", "updates")
        v.keys("meta_l", "up")
        time.sleep(0.6)
        shot(v, "updates-back")
        assert "takes over" not in v.sh("update back") and stage(v)[0] == "GoingBack"
        assert "newest version" in v.sh("update stay") or stage(v)[0] == "Nothing"
        v.sh("update back")
        restart(v)
        assert updates_of(v)["now"]["name"] == old
        assert "candor.trial" not in v.sh("cat /proc/cmdline")
        web.pace = 0
        web.attach(v)
        assert wait(lambda: f"This is Candor {old} again" in v.sh("why diary"), 20), v.sh("why diary")
        # nobody presses it on them again, but they may ask
        v.open("settings", "updates")
        v.keys("meta_l", "up")
        time.sleep(0.6)
        web.asked.clear()
        v.click(283, 166)
        assert wait(lambda: web.asked and stage(v)[0] != "Looking", 30), updates_of(v)
        time.sleep(3)
        assert stage(v)[0] == "Nothing" and not web.came_for(), (updates_of(v), web.asked)
        assert f"Candor {versions.GOOD} is still here, and you went back from it" in v.sh("update"), v.sh("update")
        shot(v, "updates-left")


@test
def updates_no_start():
    """The plug is pulled while a new version is written; then it does not start at all, and the old one returns by itself."""
    fails(versions.NO_START)


@test
def updates_no_desktop():
    """A new version has no desktop, on a PC with UEFI: the old one returns by itself, and says so."""
    fails(versions.NO_DESKTOP, uefi=True)


def fails(name, **k):
    web, pc = updating(name, **k)
    with pc as v:
        v.boot(100)
        old = updates_of(v)["now"]["name"]
        web.attach(v)
        v.sh("update now > /dev/null 2>&1 &")
        if not k:
            assert wait(lambda: 0.2 < stage(v)[1].get("done", 0) < 1, 60), updates_of(v)
            # and out goes the light
            v.off()
            web, pc = updating(name)
            sent = web.sent
            pc.__enter__()
            pc.boot(60)
            assert updates_of(pc)["now"]["name"] == old
            web.attach(pc)
            said = pc.sh("update now")
            assert "takes over the next time" in said, said
            print(f"{web.sent - sent >> 10} kB fetched again after the plug was pulled")
            assert web.sent - sent < 1 << 20
            v = pc
        else:
            assert wait(lambda: stage(v)[0] == "Ready", 120), updates_of(v)
        v.may_panic = True
        v.sh("(sleep 1; kill -USR2 1) > /dev/null 2>&1 &")
        t = time.time()
        log = lambda: open(f"{v.dir}/serial.log", "rb").read()
        # one gives up in the kernel, twice; the other sees for itself that it is hopeless
        what, often = (b"Rebooting in 10 seconds", 2) if name == versions.NO_START else (b"reboot: Restarting system", 2)
        was = log().count(what)
        ends, seen = lambda: log().count(b"Restarting system") + log().count(b"Rebooting in 10 seconds"), 0

        def done():
            nonlocal seen
            # the PC stands still if nobody listens to what it says
            v.forget()
            if ends() > seen:
                seen = ends()
                v.unlearn()
            return log().count(what) == was + often

        assert wait(done, 120), log()[-3000:]
        v.back()
        assert updates_of(v)["now"]["name"] == old
        print(f"{old} is back after {time.time() - t:.0f} s")
        time.sleep(1.5)
        shot(v, f"updates-{name}")
        assert f"Candor {name} did not start on this PC" in v.sh("why diary"), v.sh("why diary")
        assert not v.sh("ls /run/medium/candor/b 2>/dev/null")
        web.attach(v)
        # it is not fetched again by itself
        assert "new=\ntried=\n" in v.sh("head -c 60 /run/medium/candor/state")
        v.off()


def place(v):
    """Snap the window in front to the left, so that its place is known."""
    v.keys("meta_l", "left")
    time.sleep(1.2)


def main():
    args = sys.argv[1:]
    if args[:1] == ["--one"]:
        TESTS[args[1]]()
        return
    if args[:1] == ["--prepare"]:
        versions.prepare(ISO, lambda: install(False))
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
    # the tests for new versions share what takes long to make
    making = None
    if any(n.startswith("updates") for n in todo) and not versions.ready(ISO):
        aside = tempfile.TemporaryDirectory(prefix="candor-test-")
        making = subprocess.Popen([sys.executable, __file__, "--prepare"], env=dict(os.environ, WORK=aside.name))
    while todo or running:
        if making and making.poll() is not None:
            making = aside.cleanup()
        # it keeps two processors busy
        while len(running) < (max(1, jobs - 2) if making else jobs):
            n = next((n for n in todo if not (making and n.startswith("updates"))), None)
            if not n:
                break
            todo.remove(n)
            work = tempfile.TemporaryDirectory(prefix="candor-test-")
            log = open(f"{work.name}/log", "w+")
            env = dict(os.environ, WORK=work.name, **({"SHOTS": keep} if keep else {}))
            running.append((n, work, log, time.time(), subprocess.Popen([sys.executable, __file__, "--one", n], stdout=log, stderr=log, env=env)))
        time.sleep(0.2)
        for r in running[:]:
            n, work, log, t, p = r
            if p.poll() is None and time.time() - t < 400:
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
