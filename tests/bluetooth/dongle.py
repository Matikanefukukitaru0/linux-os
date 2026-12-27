"""A USB Bluetooth adapter for a PC inside QEMU, on one end of a usb-redir line.

It passes on what the driver says to a chip that somebody else pretends to be,
over the socket at the other end. So the PC uses the driver that it would use
for a real adapter, plugs it in and pulls it out."""
import asyncio, collections, struct, time

HELLO, CONNECT, DISCONNECT, RESET, INTERFACES, ENDPOINTS, SET_CONFIG, GET_CONFIG, CONFIG = range(9)
SET_ALT, GET_ALT, ALT, START_ISO, STOP_ISO, ISO_STATUS, START_INT, STOP_INT, INT_STATUS = range(9, 18)
CANCEL, BYE_ACK = 21, 24
CONTROL, BULK, ISO, INT = 100, 101, 102, 103
STALL, CANCELLED = 4, 1

COMMAND, DATA, VOICE, EVENT = 1, 2, 3, 4  # kinds of packets, as Bluetooth numbers them
VOICE_SIZES = [0, 9, 17, 25, 33, 49, 63]

CAPS = 1 << 1 | 1 << 4 | 1 << 5 | 1 << 6  # version of the device, sizes of endpoints, long numbers, long bulk packets


def interface(n, alt, eps):
    return struct.pack("9B", 9, 4, n, alt, len(eps), 0xE0, 1, 1, 0) + b"".join(struct.pack("<BBBBHB", 7, 5, *e) for e in eps)


CONFIGURATION = interface(0, 0, [(0x81, 3, 16, 1), (0x02, 2, 64, 0), (0x82, 2, 64, 0)])
CONFIGURATION += b"".join(interface(1, i, [(0x03, 1, s, 1), (0x83, 1, s, 1)]) for i, s in enumerate(VOICE_SIZES))
CONFIGURATION = struct.pack("<BBHBBBBB", 9, 2, 9 + len(CONFIGURATION), 2, 1, 0, 0xE0, 50) + CONFIGURATION
DEVICE = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x200, 0xE0, 1, 1, 64, 0x1209, 0x0001, 0x100, 1, 2, 0, 1)
WORDS = {0: b"\x09\x04", 1: "Tests".encode("utf-16-le"), 2: "Bluetooth adapter".encode("utf-16-le")}


class Dongle:
    def __init__(self):
        self.alt = 0
        self.events, self.data = [], asyncio.Queue()
        self.reads, self.listening, self.speaking = [], False, False
        self.voice_in, self.voice_out, self.n = [], bytearray(), 0
        self.voices = 0
        self.able, self.to_type, self.hidden = {}, {}, 0
        self.past = collections.deque(maxlen=500)  # commands and events, for when something goes wrong

    async def plug(self, qemu, air):
        """Both are paths of sockets."""
        self.usb_r, self.usb = await asyncio.open_unix_connection(qemu)
        self.air_r, self.air = await asyncio.open_unix_connection(air)
        hello = b"tests".ljust(64, b"\0") + struct.pack("<I", CAPS)
        self.usb.write(struct.pack("<III", HELLO, len(hello), 0) + hello)
        _, size, _ = struct.unpack("<III", await self.usb_r.readexactly(12))
        await self.usb_r.readexactly(size)
        eps = {0x00: (0, 0, 0, 64), 0x80: (0, 0, 0, 64), 0x81: (3, 1, 0, 16), 0x02: (2, 0, 0, 64), 0x82: (2, 0, 0, 64)}
        self.eps(eps)
        two = lambda *v: bytes(v).ljust(32, b"\0")
        self.send(INTERFACES, 0, struct.pack("<I", 2) + two(0, 1) + two(0xE0, 0xE0) + two(1, 1) + two(1, 1))
        self.send(CONNECT, 0, struct.pack("<BBBBHHH", 1, 0xE0, 1, 1, 0x1209, 1, 0x100))
        self.tasks = [asyncio.create_task(t) for t in (self.from_pc(), self.from_air(), self.speak())]

    def pull(self):
        for t in self.tasks:
            t.cancel()
        self.usb.close()
        self.air.close()

    def eps(self, eps):
        rows = [eps.get((i & 15) | (i & 16) << 3, (255, 0, 0, 0)) for i in range(32)]
        cols = list(zip(*rows))
        self.send(ENDPOINTS, 0, bytes(cols[0]) + bytes(cols[1]) + bytes(cols[2]) + struct.pack("<32H", *cols[3]))

    def send(self, kind, n, body):
        self.usb.write(struct.pack("<IIQ", kind, len(body), n) + body)

    async def from_pc(self):
        while True:
            kind, size, n = struct.unpack("<IIQ", await self.usb_r.readexactly(16))
            self.hear(kind, n, await self.usb_r.readexactly(size))

    def hear(self, kind, n, b):
        if kind == CONTROL:
            ep, request, rt, _, value, index, length = struct.unpack("<BBBBHHH", b[:10])
            status, out = 0, b""
            if rt == 0x20 or rt == 0x21:
                if b[10:12] == b"\x2b\x04":
                    self.able.setdefault(b[13:19], [1, None])[0] = b[19]  # the emulator, too, remembers the other side's
                self.past.append((time.time(), ">", b[10:50].hex()))
                self.air.write(bytes([COMMAND]) + b[10:])
            elif rt == 0x80 and request == 6:
                what, i = value >> 8, value & 255
                if what == 3 and i in WORDS:
                    out = bytes([len(WORDS[i]) + 2, 3]) + WORDS[i]
                else:
                    out = {1: DEVICE, 2: CONFIGURATION}.get(what, b"")
                status = 0 if out else STALL
            elif rt & 0x80 and request == 0:
                out = b"\0\0"
            elif request not in (1, 3):  # features
                status = STALL
            out = out[:length]
            size = len(out) if rt & 0x80 else length
            self.send(CONTROL, n, struct.pack("<BBBBHHH", ep, request, rt, status, value, index, size) + out)
        elif kind == BULK:
            ep, _, low, _, high = struct.unpack("<BBHIH", b[:10])
            if ep == 0x02:
                part = self.part(b[10:])
                if not part:
                    self.note("> keys", b[10:])
                self.air.write(b[10:] if part else bytes([DATA]) + b[10:])
                self.send(BULK, n, struct.pack("<BBHIH", ep, 0, low, 0, high))
            else:
                self.reads.append((n, low | high << 16))
                self.feed()
        elif kind == CANCEL:
            for r in [r for r in self.reads if r[0] == n]:
                self.reads.remove(r)
                self.send(BULK, n, struct.pack("<BBHIH", 0x82, CANCELLED, 0, 0, 0))
        elif kind == SET_CONFIG:
            self.send(CONFIG, n, bytes([0, b[0]]))
        elif kind == GET_CONFIG:
            self.send(CONFIG, n, bytes([0, 1]))
        elif kind == SET_ALT:
            if b[0] == 1:
                self.alt = b[1]
                self.voice_in, self.voice_out = [], bytearray()
                size = VOICE_SIZES[self.alt]
                self.eps({0x00: (0, 0, 0, 64), 0x80: (0, 0, 0, 64), 0x81: (3, 1, 0, 16), 0x02: (2, 0, 0, 64), 0x82: (2, 0, 0, 64),
                          0x03: (1, 1, 1, size), 0x83: (1, 1, 1, size)})
            self.send(ALT, n, bytes([0, b[0], b[1]]))
        elif kind == GET_ALT:
            self.send(ALT, n, bytes([0, b[0], self.alt if b[0] else 0]))
        elif kind == START_INT:
            self.listening = True
            self.send(INT_STATUS, n, bytes([0, b[0]]))
            for e in self.events:
                self.event(e)
            self.events = []
        elif kind == STOP_INT:
            self.listening = False
            self.send(INT_STATUS, n, bytes([0, b[0]]))
        elif kind == START_ISO:
            if b[0] & 0x80:
                self.speaking = True
            self.send(ISO_STATUS, n, bytes([0, b[0]]))
        elif kind == STOP_ISO:
            if b[0] & 0x80:
                self.speaking = False
            self.send(ISO_STATUS, n, bytes([0, b[0]]))
        elif kind == ISO:
            self.voices += 1
            self.voice_out += b[4:]
            while len(self.voice_out) >= 3 and len(self.voice_out) >= 3 + self.voice_out[2]:
                size = 3 + self.voice_out[2]
                self.air.write(bytes([VOICE]) + self.voice_out[:size])
                del self.voice_out[:size]
        elif kind == RESET:
            self.reads.clear()

    def note(self, way, p):
        """What two devices say to each other when they are paired with Bluetooth Low Energy."""
        if p[6:8] == b"\6\0":
            self.past.append((time.time(), way, p[8:48].hex()))

    left = 0

    def part(self, b):
        """Whether this goes on with a packet that began before."""
        if self.left:
            self.left -= len(b)
            return True
        self.left = 4 + struct.unpack("<H", b[2:4])[0] - len(b)
        return False

    def feed(self):
        while self.reads and not self.data.empty():
            n, room = self.reads.pop(0)
            d = self.data.get_nowait()
            assert len(d) <= room, (len(d), room)
            self.send(BULK, n, struct.pack("<BBHIH", 0x82, 0, len(d) & 0xFFFF, 0, len(d) >> 16) + d)

    def event(self, e):
        # one that fills its last packet is followed by an empty one
        for i in range(0, len(e) + 1, 16):
            self.n += 1
            self.send(INT, self.n, struct.pack("<BBH", 0x81, 0, len(e[i:i + 16])) + e[i:i + 16])

    async def from_air(self):
        quiet = 0
        while True:
            kind = (await self.air_r.readexactly(1))[0]
            head = await self.air_r.readexactly({EVENT: 2, DATA: 4, VOICE: 3}[kind])
            size = struct.unpack("<H", head[2:])[0] if kind == DATA else head[-1]
            p = head + await self.air_r.readexactly(size)
            if kind == EVENT:
                self.past.append((time.time(), "<", p[:40].hex()))
                if p[0] == 0x08:
                    quiet = time.time() + 0.03
                p = self.typing(p)
                if not p:
                    continue
                if self.listening:
                    self.event(p)
                else:
                    self.events.append(p)
            elif kind == DATA:
                # Over real air, the other side has its turn some 7 to 30 ms after the line became
                # encrypted. If it answers at once, Linux hears that before it hears of the encryption,
                # which arrives another way, and rejects its keys.
                await asyncio.sleep(max(0, quiet - time.time()))
                self.note("< keys", p)
                self.data.put_nowait(p)
                self.feed()
            elif self.speaking and self.alt:
                # Each begins with a USB packet of its own. If they followed each other without a
                # gap, one that is left over from the call before would shift all that come after
                # it, and Linux, which looks for the beginning there, would never find it again.
                size = VOICE_SIZES[self.alt]
                self.voice_in += [p[i:i + size] for i in range(0, len(p), size)]

    # The emulator has everyone compare numbers. With a keyboard, the PC shows
    # one that has to be typed there, so that part happens here.

    def typing(self, p):
        who = p[2:8]
        if p[0] == 0x32:  # what the other side is able to do
            self.able.setdefault(who, [1, None])[1] = p[8]
        elif p[0] == 0x33 and self.able.get(who, [1, None])[1] == 2:
            self.to_type[who] = 427093
            return b"\x3b\x0a" + who + struct.pack("<I", 427093)
        elif p[0] == 0x0E and p[3:5] in (b"\x2c\x04", b"\x2d\x04") and self.hidden:
            self.hidden -= 1
            return None
        elif p[0] == 0x0E and p[3:6] == b"\x25\x0c\0" and p[6:8] == b"\0\0":
            # How voices look. Real ones say 16 bits here. The emulator says
            # nothing, and Linux would leave room for only half of the voice.
            return p[:6] + b"\x60\0"
        return p

    def typed(self, who, code):
        """Somebody typed this on the keyboard. True if it was right."""
        who = bytes.fromhex(who.replace(":", ""))[::-1]
        right = self.to_type.pop(who) == int(code)
        self.event(b"\x3c\x07" + who + b"\0")
        for _ in code:
            self.event(b"\x3c\x07" + who + b"\1")
        self.hidden += 1
        self.air.write((b"\1\x2c\x04\x06" if right else b"\1\x2d\x04\x06") + who)
        return right

    async def speak(self):
        """One packet in every millisecond, as USB has it, in small bunches."""
        now = asyncio.get_running_loop().time
        due = now()
        while True:
            await asyncio.sleep(0.004)
            if not self.speaking:
                due = now()
                continue
            while due < now():
                due += 0.001
                self.n += 1
                d = self.voice_in.pop(0) if self.voice_in else b""
                self.send(ISO, self.n, struct.pack("<BBH", 0x83, 0, len(d)) + d)
