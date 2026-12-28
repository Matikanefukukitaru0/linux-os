"""New versions of Candor for the tests, and the place on the internet where
they can be fetched.

`prepare(iso, install)` makes them once for each image and keeps them in
out/test-versions: a PC with Candor on its disk, and three later versions. One
works, one does not get past the kernel, and one has no desktop."""
import json, os, shutil, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor

from vm import OUT, TOP
from web import Web

HOST, STORE = "updates.example.org", "store.example.net"
GOOD, NO_START, NO_DESKTOP = "1.1", "1.2", "1.3"
CHANGES = ["Windows open a little faster.", "The calculator knows percent."]


def run(*cmd, **k):
    return subprocess.run(cmd, check=True, stdout=subprocess.PIPE, **k).stdout


def folder(iso):
    s = os.stat(os.path.realpath(iso))
    return f"{OUT}/test-versions/{s.st_size}-{s.st_mtime_ns}"


def ready(iso):
    return os.path.exists(f"{folder(iso)}/ready")


def prepare(iso, install):
    """`install` returns a disk that Candor was installed on."""
    f = folder(iso)
    # what belongs to older images is of no use anymore
    shutil.rmtree(os.path.dirname(f), ignore_errors=True)
    os.makedirs(f)
    for name in ("candor", "stranger"):
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", f"{f}/{name}")
    with open(f"{f}/updates.json", "w") as o:
        json.dump({"newest": f"https://{HOST}/newest/candor.update", "files": f"https://{HOST}/v{{version}}/{{file}}", "keys": []}, o)
    run(sys.executable, "-I", f"{TOP}/tools/release.py", "trust", f"{f}/candor.pub", f"{f}/updates.json")
    run("xorriso", "-osirrox", "on", "-indev", iso, "-extract", "/candor", f"{f}/old", stderr=subprocess.DEVNULL)
    run("chmod", "-R", "u+w", f"{f}/old")
    run("fsck.erofs", f"--extract={f}/root", "--no-preserve-owner", f"{f}/old/system.img", stderr=subprocess.DEVNULL)
    with ThreadPoolExecutor(4) as jobs:
        all = [jobs.submit(version, f, n) for n in (GOOD, NO_START, NO_DESKTOP)]
        disk = install()
        for a in all:
            a.result()
    shutil.move(disk, f"{f}/disk.img")
    shutil.rmtree(f"{f}/root")
    open(f"{f}/ready", "w").close()


def version(f, name):
    d = f"{f}/{name}"
    # only what differs is there twice
    run("cp", "-al", f"{f}/root", f"{d}-root")
    share = f"{d}-root/usr/share/candor"
    for n in ("version.json", "updates.json"):
        os.remove(f"{share}/{n}")
    with open(f"{share}/version.json", "w") as o:
        json.dump({"name": name, "date": "2027-01-15", "changes": CHANGES}, o)
    shutil.copy(f"{f}/updates.json", share)
    with open(f"{share}/new", "wb") as o:
        # large enough for the way it arrives to matter
        o.write(os.urandom(12 << 20))
    os.mkdir(d)
    if name == NO_DESKTOP:
        # everything works, only the desktop ends at once
        os.rename(f"{d}-root/bin/candor", f"{d}-root/bin/candor-real")
        with open(f"{d}-root/bin/candor", "w") as o:
            o.write('#!/bin/sh\n[ "$1" = desktop ] && { echo "no picture today" >&2; exit 1; }\nexec -a "${0##*/}" /bin/candor-real "$@"\n')
        os.chmod(f"{d}-root/bin/candor", 0o755)
    run("mkfs.erofs", "-zlz4hc,12", "-C65536", "-T1766600000", "--all-root", "-Efragments,dedupe", "--quiet", f"{d}/system.img", f"{d}-root")
    for n in ("linux", "start.img"):
        shutil.copy(f"{f}/old/{n}", d)
    if name == NO_START:
        # it ends in the middle
        os.truncate(f"{d}/start.img", os.path.getsize(f"{d}/start.img") // 2)
    shutil.copy(f"{f}/root/usr/lib/candor/boot/menu.cfg", d)
    run(sys.executable, "-I", f"{TOP}/tools/release.py", "make", d, f"{share}/version.json",
        *(f"{d}/{n}" for n in ("linux", "start.img", "system.img", "menu.cfg")))
    sign(f"{f}/candor", f"{d}/candor.txt")
    run(sys.executable, "-I", f"{TOP}/tools/release.py", "seal", d, f"{f}/updates.json")
    shutil.rmtree(f"{d}-root")


def sign(key, path):
    """The way it is done for real, on whatever PC the key is kept."""
    run("ssh-keygen", "-Y", "sign", "-f", key, "-n", "candor-update", path, stderr=subprocess.DEVNULL)


class Releases(Web):
    """The place where new versions are. Like GitHub, it leads from the newest version to its
    number, and from there to another server, each time anew."""

    def __init__(self, d, iso):
        self.all, self.newest = folder(iso), None
        # what differs from what was made
        self.instead = {}
        super().__init__(d, [HOST, STORE])

    def answer(self, path):
        _, where, name = path.partition("?")[0].split("/")
        if where == "newest":
            return f"https://{HOST}/v{self.newest}/{name}"
        if where.startswith("v"):
            return f"https://{STORE}/{where[1:]}/{name}?for=a%20while"
        v = where
        if f"{v}/{name}" in self.instead:
            return self.instead[f"{v}/{name}"], True
        try:
            with open(f"{self.all}/{v}/{name}", "rb") as f:
                return f.read(), name not in ("candor.update", "blocks")
        except OSError:
            return None

    def came_for(self):
        """The files of a version that were asked for, other than what is said about it."""
        return [a for a in self.asked if a[0] == STORE and "/candor.update" not in a[1]]

    def attach(self, v):
        """The installed Candor believes in this place, as the later ones do by themselves."""
        self.lead(v)
        self.vouch(v)
        with open(f"{self.all}/updates.json") as f:
            v.sh(f"echo '{f.read()}' > /run/updates.json; mount --bind /run/updates.json /usr/share/candor/updates.json; pkill -f 'candor steward'; sleep 1")
        for _ in range(60):
            s = v.state()
            if not s["updates"]["cannot"] and s["reach"] == "Online":
                return
            time.sleep(0.5)
        raise TimeoutError("the PC is not online, or does not look here")
