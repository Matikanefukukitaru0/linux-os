"""Drives a Candor PC inside QEMU: a root shell over the serial port, the
screen, the mouse, the keyboard, and sticks that can be pulled out."""
import json, os, re, shutil, socket, struct, subprocess, tempfile, time

TOP = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(TOP, "out")
KVM = os.access("/dev/kvm", os.W_OK)


# A processor from 2012. Without KVM, QEMU 8.2 gets one instruction of newer ones wrong (vpgatherdd
# with ymm4 as the index). Mesa uses it where the processor draws 3D pictures: some come out wrong,
# and some programs crash.
CPU = "IvyBridge"

# QEMU rounds widths down to a multiple of 8, so 1366 would come out slanted.
class VM:
    def __init__(self, iso=None, disks=(), memory=1024, cores=2, uefi=False, name="candor", extra=(), usb_iso=False, vars_file=None, keyboard=True, usb="qemu-xhci", cable=True, net="", chip=False, screens=1):
        """`chip`: with a graphics card that knows OpenGL. `screens`: how many can be plugged into it."""
        self.dir = tempfile.mkdtemp(prefix="candor-vm-")
        s = lambda n: os.path.join(self.dir, n)
        env, self.x = dict(os.environ), None
        if chip:
            # QEMU only draws for the PC if it has a window itself
            r, w = os.pipe()
            self.x = subprocess.Popen(["setpriv", "--pdeathsig", "KILL", "Xvfb", "-displayfd", str(w), "-screen", "0", "2080x1056x24", "-nolisten", "tcp"],
                                      pass_fds=[w], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            os.close(w)
            with os.fdopen(r) as f:
                env |= {"DISPLAY": f":{f.readline().strip()}", "LIBGL_ALWAYS_SOFTWARE": "1", "SDL_VIDEODRIVER": "x11"}
        cmd = ["qemu-system-x86_64", "-name", name, "-display", "sdl,gl=on" if chip else "none", "-m", str(memory), "-smp", str(cores),
               "-accel", "kvm" if KVM else "tcg,thread=multi", "-cpu", "host" if KVM else CPU,
               "-vga", "none", "-device", ("virtio-vga-gl" if chip else f"virtio-vga,id=card,max_outputs={screens}" if screens > 1 else "VGA,id=card") + ",xres=1360,yres=768", "-rtc", "base=utc",
               "-device", f"{usb},id=usb", "-device", "usb-tablet,bus=usb.0", *(["-device", "usb-kbd,bus=usb.0"] if keyboard else []),
               *(["-netdev", f"user,id=n0{net}", "-device", "e1000,netdev=n0"] if cable else ["-nic", "none"]),
               "-chardev", f"socket,id=ser,path={s('serial')},server=on,wait=off,logfile={s('serial.log')}", "-serial", "chardev:ser",
               "-qmp", f"unix:{s('qmp')},server=on,wait=off"]
        # who looks at a screen over VNC says how large it is, and that plugs it in
        self.plugs = {}
        for n in range(1, screens):
            cmd += ["-vnc", f"unix:{s(f'vnc{n}')},display=card,head={n}"]
        if screens > 1:
            cmd += ["-device", "usb-mouse,bus=usb.0"]
        # how large the whole desktop is, for the mouse that knows its place
        self.area = (1360, 768)
        if uefi:
            if not vars_file:
                vars_file = s("vars.fd")
                shutil.copy("/usr/share/OVMF/OVMF_VARS_4M.fd", vars_file)
            cmd += ["-drive", "if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd",
                    "-drive", f"if=pflash,format=raw,file={vars_file}"]
        if iso and usb_iso:
            cmd += ["-drive", f"if=none,id=iso,format=raw,readonly=on,file={iso}", "-device", "usb-storage,bus=usb.0,drive=iso,bootindex=0"]
        elif iso:
            cmd += ["-drive", f"if=none,id=iso,media=cdrom,readonly=on,file={iso}", "-device", "ide-cd,drive=iso,bootindex=0"]
        for i, d in enumerate(disks):
            # whether this computer's own disk is busy should make no difference
            cmd += ["-drive", f"if=none,id=d{i},format=raw,cache=unsafe,file={d}", "-device", f"ide-hd,drive=d{i},bootindex={i + 1}"]
        self.env = env
        self.began = time.time()
        # it must not outlive the test, however that ends
        self.p = subprocess.Popen(["setpriv", "--pdeathsig", "KILL", *cmd, *extra], stdout=open(s("qemu.log"), "w"), stderr=subprocess.STDOUT, env=env)
        self.qmp = self._connect(s("qmp"))
        self.qbuf = b""
        self._line()
        self.q("qmp_capabilities")
        self.ser = self._connect(s("serial"))
        self.got = b""
        self.n = 0
        # whether the kernel giving up is a surprise
        self.may_panic = False

    def _connect(self, path):
        for _ in range(100):
            c = socket.socket(socket.AF_UNIX)
            try:
                c.connect(path)
                return c
            except OSError:
                c.close()
                if self.p.poll() is not None:
                    raise RuntimeError(open(os.path.join(self.dir, "qemu.log")).read())
                time.sleep(0.1)
        raise RuntimeError("QEMU does not answer")

    def _line(self):
        while b"\n" not in self.qbuf:
            d = self.qmp.recv(65536)
            if not d:
                raise RuntimeError("QEMU has gone")
            self.qbuf += d
        line, self.qbuf = self.qbuf.split(b"\n", 1)
        return json.loads(line)

    def q(self, what, **args):
        self.qmp.sendall(json.dumps({"execute": what, "arguments": args}).encode() + b"\n")
        while True:
            r = self._line()
            if "error" in r:
                raise RuntimeError(f"{what}: {r['error']['desc']}")
            if "return" in r:
                return r["return"]

    def wait_for(self, text, seconds):
        """Wait until the serial port has said `text`, and return all before it."""
        text = text if isinstance(text, bytes) else text.encode()
        end = time.time() + seconds
        while text not in self.got:
            if b"end Kernel panic" in self.got and not self.may_panic:
                log = self.got.decode(errors="replace").replace("\r", "")
                at = re.search(r"\n.*(cut here|Oops|BUG:|int3:|general protection)", log)
                raise RuntimeError("the kernel panicked:" + log[at.start() if at else 0:][:2500])
            left = end - time.time()
            if left <= 0:
                raise TimeoutError(f"no {text!r} within {seconds} s; the end of the output:\n" + self.got[-3000:].decode(errors="replace"))
            self.ser.settimeout(min(left, 1))
            try:
                d = self.ser.recv(65536)
            except TimeoutError:
                continue
            if not d:
                raise RuntimeError("the PC has switched off:\n" + self.got[-3000:].decode(errors="replace"))
            self.got += d
        before, self.got = self.got.split(text, 1)
        return before.decode(errors="replace")

    def sh(self, command, seconds=60):
        """Run a command in the root shell and return what it prints."""
        if not self.n:
            # The shell for people repeats what it is given, at times in the middle of
            # the output. One whose output is no terminal keeps quiet.
            self.ser.sendall(b"stty -echo; sh 2>&1 | cat\n")
        self.n += 1
        a, b = f"<<{self.n}:", f":{self.n}>>"
        # the markers are split, in case that something repeats the command after all
        self.ser.sendall(f"echo '<''<{self.n}:'; {command}\necho ':{self.n}>''>'\n".encode())
        self.wait_for(a, seconds)
        return self.wait_for(b, seconds).replace("\r", "").strip()

    def until(self, command, want, seconds=60, every=1):
        """Repeat a command until its output matches."""
        end = time.time() + seconds
        while True:
            out = self.sh(command)
            if re.search(want, out):
                return out
            if time.time() > end:
                raise TimeoutError(f"{command!r} never gave {want!r} but:\n{out}")
            time.sleep(every)

    def state(self):
        said = self.sh("why --json")
        try:
            return json.loads(said.split("\n")[-1])
        except ValueError:
            raise RuntimeError(f"no state, but: {said!r}") from None

    def open(self, app, *args):
        """Open an app and wait until its window is in front."""
        before = {a["id"] for a in self.state()["apps"]}
        self.sh(" ".join(["open", app, *args]))
        for _ in range(100):
            if any(a["app"] == app and a["front"] and a["id"] not in before for a in self.state()["apps"]):
                time.sleep(0.5)
                return
            time.sleep(0.1)
        raise TimeoutError(f"{app} did not open a window; there are {self.state()['apps']} and\n" + self.sh("ps -o pid,args | grep -v '\\['; tail -n 5 /run/log/*.log"))

    def app(self, name):
        """What the steward says about a running app, or None."""
        return next((a for a in self.state()["apps"] if a["app"] == name), None)

    def shot(self, file):
        self._picture(os.path.abspath(file), "png")

    def screen(self, n, w, h):
        """Plug a screen of this size in, or pull it out if that is 0."""
        if n not in self.plugs:
            c = self._connect(os.path.join(self.dir, f"vnc{n}"))
            c.settimeout(20)
            get = lambda n: c.recv(n, socket.MSG_WAITALL)
            get(12)
            c.sendall(b"RFB 003.008\n")
            get(get(1)[0])
            c.sendall(b"\1")  # nobody has to say who they are
            get(4)
            c.sendall(b"\1")
            get(20)
            get(struct.unpack(">I", get(4))[0])
            c.sendall(struct.pack(">BxHi", 2, 1, -308))  # we know of screens that change their size
            self.plugs[n] = c
        self.plugs[n].sendall(struct.pack(">BxHHBxIHHHHI", 251, w, h, 1, 0, 0, 0, w, h, 0))

    def look(self, file, card="card", head=0, format="png"):
        """What one of several screens shows."""
        self.q("screendump", filename=os.path.abspath(file), format=format, device=card, head=head)

    def _picture(self, file, kind):
        if self.x:
            # the window was put in the middle while it was still 640 by 480
            subprocess.run(["import", "-window", "root", "-crop", "1360x768+720+288", "+repage", "-depth", "8", f"{kind}:{file}"], env=self.env, check=True)
        else:
            self.q("screendump", filename=file, format=kind)

    def pixel(self, x, y, on=None):
        """The colour at a place on the screen, such as 0xRRGGBB. `on`: on another one, as for `look`."""
        f = os.path.join(self.dir, "pixel.ppm")
        if on:
            self.look(f, *on, format="ppm")
        else:
            self._picture(f, "ppm")
        with open(f, "rb") as d:
            head, data = d.read().split(b"\n255\n", 1)
        width = int(head.split()[1])
        return int.from_bytes(data[(y * width + x) * 3:][:3], "big")

    def move(self, x, y):
        self.q("input-send-event", events=[{"type": "abs", "data": {"axis": a, "value": int(v * 32767 / m)}} for a, v, m in (("x", x, self.area[0] - 1), ("y", y, self.area[1] - 1))])
        time.sleep(0.15)

    def push(self, x, y):
        """Move a mouse that does not know its place."""
        self.q("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in (("x", x), ("y", y)) if v])
        time.sleep(0.03)

    def button(self, down, which="left"):
        self.q("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": which}}])
        time.sleep(0.15)

    def click(self, x, y, which="left"):
        self.move(x, y)
        self.button(True, which)
        self.button(False, which)
        time.sleep(0.4)

    def keys(self, *names):
        """Press keys together, for example keys("ctrl", "s")."""
        for down, order in ((True, names), (False, reversed(names))):
            for n in order:
                self.q("input-send-event", events=[{"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": n}}}])
                time.sleep(0.04)
        time.sleep(0.2)

    def type(self, text):
        names = {" ": "spc", ".": "dot", "-": "minus", "/": "slash", "\n": "ret", ",": "comma", "\\": "backslash"}
        for c in text:
            if c.isupper():
                self.keys("shift", c.lower())
            elif c == ":":
                self.keys("shift", "semicolon")
            else:
                self.keys(names.get(c, c))

    def plug(self, name, file):
        self.q("blockdev-add", **{"driver": "raw", "node-name": name, "file": {"driver": "file", "filename": file}})
        self.q("device_add", driver="usb-storage", bus="usb.0", drive=name, id=name)

    def pull(self, name):
        """Pull a stick out without warning."""
        self.q("device_del", id=name)
        for _ in range(100):
            try:
                self.q("blockdev-del", **{"node-name": name})
                return
            except RuntimeError:
                time.sleep(0.1)
        raise RuntimeError("the stick is stuck")

    def boot(self, seconds=240):
        """Wait until the desktop shows. Returns how long it took."""
        self.wait_for("candor# ", seconds)
        self.until("cat /run/log/desktop.log", r"ready at", seconds)
        return time.time() - self.began

    def forget(self):
        """Nothing that was said so far matters."""
        self.ser.settimeout(0.3)
        try:
            while self.ser.recv(65536):
                pass
        except TimeoutError:
            pass
        self.got = b""

    def again(self, seconds=100):
        """It has been told to restart. Wait for the desktop once more."""
        # the old shell may show one more prompt on the way down
        self.wait_for("Restarting system", 60)
        return self.back(seconds)

    def back(self, seconds=100):
        """It restarts already."""
        self.unlearn()
        self.n = 0
        return self.boot(seconds)

    def unlearn(self):
        """Have QEMU forget all machine code that it has translated.

        Without KVM, it keeps a list of that for each page of memory, and goes through it for every
        byte that is written there. After a restart, GRUB moves the new kernel to its place byte by
        byte. Wherever the old one was, and Linux takes another place each time, that is then done
        at some kB per second, and the PC seems to stand still for minutes. No real PC does that."""
        door = os.path.join(self.dir, "gdb")
        if not os.path.exists(door):
            self.q("human-monitor-command", **{"command-line": f"gdbserver unix:{door},server=on,wait=off"})
        with self._connect(door) as c:
            c.settimeout(20)
            # all of it is dropped when a debugger has gone one step
            for ask, end in ((b"$s#73", rb"\$T05.*#.."), (b"$D#44", rb"\$OK#..")):
                got = b""
                c.sendall(ask)
                while not re.search(end, got):
                    d = c.recv(4096)
                    assert d, f"QEMU does not let go: {got!r}"
                    got += d
                c.sendall(b"+")

    def off(self):
        if self.p.poll() is None:
            self.p.kill()
        self.p.wait()
        if self.x:
            self.x.kill()
            self.x.wait()
        shutil.rmtree(self.dir, ignore_errors=True)

    def __enter__(self):
        return self

    def __exit__(self, error, *_):
        if error and self.p.poll() is None:
            try:
                self.shot(os.path.join(OUT, "failed.png"))
                print("the screen at that moment is in out/failed.png")
                # a PC that stands still without a word can only be understood from outside
                for _ in range(2):
                    says = self.q("human-monitor-command", **{"command-line": "info registers -a"})
                    print("its processors:", " | ".join(re.findall(r"[ER][CSD][XI]=\w+|[ER]IP=.*", says)))
                    time.sleep(0.5)
            except Exception as e:
                print(f"no screenshot: {e}")
        self.off()
