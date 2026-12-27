"""Bluetooth devices that exist only for the tests: headphones, a headset, a
keyboard, a mouse, a phone. Bumble plays them, which has nothing in common with
what runs on the PC, so both have to follow the rules to understand each other."""
import asyncio, math, os, struct, subprocess, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dongle import Dongle

import bumble.logging  # noqa: F401
from bumble import a2dp, avc, avdtp, avrcp, hci, hfp, hid, l2cap, rfcomm, sdp
from bumble.core import UUID, AdvertisingData, ConnectionError, PhysicalTransport
from bumble.device import Device, DeviceConfiguration
from bumble.keys import MemoryKeyStore
from bumble.gatt import Characteristic, Descriptor, Service
from bumble.pairing import PairingConfig, PairingDelegate
from bumble.transport import open_transport

HEADPHONES, HEADSET, SPEAKER = 0x240418, 0x240404, 0x240414
KEYBOARD, MOUSE, PHONE = 0x002540, 0x002580, 0x5A020C


class Person(PairingDelegate):
    """What whoever holds the device does while it is paired."""

    def __init__(self, thing, able):
        super().__init__(able)
        self.thing = thing

    async def compare_numbers(self, number, digits):
        self.thing.number = number
        return await self.wait("agrees")

    async def confirm(self, auto=False):
        return True

    async def get_number(self):
        return await self.wait("typed")

    async def get_string(self, most):
        return self.thing.pin

    async def display_number(self, number, digits):
        self.thing.number = number

    async def wait(self, what):
        while (r := getattr(self.thing, what)) is None:
            await asyncio.sleep(0.05)
        return r


class Thing:
    def __init__(self, name, kind, able=PairingDelegate.NO_OUTPUT_NO_INPUT, pin=None, modern=True, uuids=()):
        self.name, self.kind, self.able, self.pin, self.modern, self.uuids = name, kind, able, pin, modern, uuids
        self.number = self.agrees = self.typed = self.link = None
        self.log = []

    async def start(self, air):
        t = await open_transport(f"unix:{air}")
        c = DeviceConfiguration(name=self.name, class_of_device=self.kind, classic_enabled=True, le_enabled=False, classic_ssp_enabled=self.modern,
                                classic_sc_enabled=False, classic_smp_enabled=False, keystore=None)
        self.d = d = Device.from_config_with_hci(c, t.source, t.sink)
        self.t = t
        d.keystore = MemoryKeyStore()
        d.pairing_config_factory = lambda _: PairingConfig(sc=False, mitm=self.able != PairingDelegate.NO_OUTPUT_NO_INPUT, bonding=True, delegate=Person(self, self.able))
        d.on("connection", self.linked)
        if self.able == PairingDelegate.KEYBOARD_INPUT_ONLY:
            # the adapter asks for the code in the emulator's place
            d.on_authentication_user_confirmation_request = lambda link, code: None
            d.host.remove_all_listeners("authentication_user_confirmation_request")
            d.host.on("authentication_user_confirmation_request", lambda who, code: asyncio.ensure_future(self.wait_for_code(who)))
        self.build()
        await d.power_on()
        eir = [(AdvertisingData.COMPLETE_LOCAL_NAME, self.name.encode())]
        if self.uuids:
            eir.append((AdvertisingData.COMPLETE_LIST_OF_16_BIT_SERVICE_CLASS_UUIDS, b"".join(struct.pack("<H", u) for u in self.uuids)))
        await d.send_sync_command(hci.HCI_Write_Extended_Inquiry_Response_Command(fec_required=0, extended_inquiry_response=bytes(AdvertisingData(eir))))
        await self.around(True)
        self.id = str(d.public_address).split("/")[0]

    async def around(self, on, seen=None):
        """Switched on or off: whether it can be reached, and found."""
        await self.d.set_connectable(on)
        await self.d.set_discoverable(on if seen is None else seen)

    async def off(self):
        await self.around(False)
        if self.link:
            await self.link.disconnect()

    async def wait_for_code(self, who):
        while self.typed is None:
            await asyncio.sleep(0.05)
        await self.d.host.send_sync_command(hci.HCI_User_Confirmation_Request_Reply_Command(bd_addr=who))
        self.typed = None

    def linked(self, link):
        self.link = link
        link.on("disconnection", lambda _: self.unlinked(link))

    def unlinked(self, link):
        if self.link is link:
            self.link = None

    def build(self):
        pass


class Ears(Thing):
    """Headphones, with a microphone if `mic`."""

    def __init__(self, name, kind=HEADPHONES, mic=False, wide=True, battery=None, volume=True, **k):
        super().__init__(name, kind, uuids=[0x110B, 0x110E] + [0x111E] * mic, **k)
        self.mic, self.wide, self.battery, self.has_volume = mic, wide, battery, volume
        self.music, self.voice, self.playing = bytearray(), bytearray(), False
        self.packets, self.lost, self.last = 0, 0, None
        self.hf = self.call = self.avrcp = None
        self.silent = False

    def build(self):
        d = self.d
        d.sdp_service_records = {1: a2dp.make_audio_sink_service_sdp_records(1)}
        if self.has_volume:
            d.sdp_service_records |= {2: avrcp.TargetServiceSdpRecord(2).to_service_attributes(), 3: avrcp.ControllerServiceSdpRecord(3).to_service_attributes()}
            self.volume = Volume(self)
            self.avrcp = avrcp.Protocol(self.volume)
            self.avrcp.listen(d)
        self.listener = avdtp.Listener.for_device(d)
        self.listener.on("connection", self.stream)
        if self.mic:
            H = hfp.HfFeature
            self.how = hfp.HfConfiguration(
                supported_hf_features=[H.REMOTE_VOLUME_CONTROL, H.CODEC_NEGOTIATION] + [H.HF_INDICATORS] * (self.battery is not None),
                supported_hf_indicators=[hfp.HfIndicator.BATTERY_LEVEL] * (self.battery is not None),
                supported_audio_codecs=[hfp.AudioCodec.CVSD] + [hfp.AudioCodec.MSBC] * self.wide)
            channel = rfcomm.Server(d).listen(self.telephone, 7)
            d.sdp_service_records[4] = hfp.make_hf_sdp_records(4, channel, self.how)
            d.on("sco_request", lambda link, kind: asyncio.ensure_future(self.accept(link, kind)))
            d.on("sco_connection", self.ring)

    # music

    def stream(self, server):
        s = a2dp.SbcMediaCodecInformation
        sink = server.add_sink(avdtp.MediaCodecCapabilities(
            media_type=avdtp.AVDTP_AUDIO_MEDIA_TYPE, media_codec_type=a2dp.CodecType.SBC,
            media_codec_information=s(sampling_frequency=s.SamplingFrequency(15), channel_mode=s.ChannelMode(15), block_length=s.BlockLength(15), subbands=s.Subbands(3),
                                      allocation_method=s.AllocationMethod(3), minimum_bitpool_value=2, maximum_bitpool_value=53)))
        sink.on("rtp_packet", self.packet)
        sink.on("start", lambda: self.set_playing(True))
        sink.on("suspend", lambda: self.set_playing(False))
        sink.on("close", lambda: self.set_playing(False))

    def set_playing(self, on):
        self.playing, self.last = on, None
        self.log.append((time.time(), "plays" if on else "stops"))

    def packet(self, p):
        if self.last is not None:
            self.lost += (p.sequence_number - self.last - 1) & 0xFFFF
        self.last = p.sequence_number
        self.packets += 1
        self.music += p.payload[1:]

    async def press(self, key):
        """A button on the headphones."""
        k = getattr(avc.PassThroughFrame.OperationId, key)
        await self.avrcp.send_key_event(k, True)
        await self.avrcp.send_key_event(k, False)

    async def turn(self, volume):
        """The volume wheel on the headphones."""
        self.volume.volume = volume
        self.avrcp.notify_volume_changed(volume)

    # calls

    def telephone(self, dlc):
        self.hf = hfp.HfProtocol(dlc, self.how)
        self.hf.on("codec_negotiation", lambda c: self.log.append((time.time(), c.name)))
        asyncio.ensure_future(self.talk())

    async def talk(self):
        await self.hf.initiate_slc()
        if self.battery is not None:
            await self.hf.execute_command(f"AT+BIEV=2,{self.battery}")
        await self.hf.run()

    async def accept(self, link, kind):
        wide = self.hf and self.hf.active_codec == hfp.AudioCodec.MSBC
        await self.d.send_async_command(hci.HCI_Accept_Synchronous_Connection_Request_Command(
            bd_addr=link.peer_address, transmit_bandwidth=8000, receive_bandwidth=8000, max_latency=13 if wide else 10, voice_setting=3 if wide else 0x60,
            retransmission_effort=2 if wide else 1, packet_type=0x380))

    def ring(self, call):
        self.call = call
        self.log.append((time.time(), "call"))
        call.sink = self.hears
        call.on("disconnection", lambda _: setattr(self, "call", None))
        asyncio.ensure_future(self.speak(call))

    def hears(self, p):
        self.voice += p.data

    async def speak(self, call):
        """Sends the hum, in pieces of 60 bytes every 7.5 ms, or of 48 every 3."""
        wide = self.hf and self.hf.active_codec == hfp.AudioCodec.MSBC
        size, t, hum = (60, 0.0075, HUM) if wide else (48, 0.003, PLAIN_HUM)
        due, i = time.time(), 0
        while self.call is call:
            while due < time.time():
                if not self.silent:
                    self.d.host.send_sco_sdu(call.handle, hum[i:i + size])
                    i = (i + size) % len(hum)
                due += t
            await asyncio.sleep(0.004)


class Volume(avrcp.Delegate):
    def __init__(self, ears):
        super().__init__([avrcp.EventId.VOLUME_CHANGED])
        self.ears, self.volume = ears, 60

    async def set_absolute_volume(self, volume):
        self.volume = volume
        self.ears.log.append((time.time(), f"volume {volume}"))


# What a headset's microphone hears here: a hum of 500 Hz. Once as mSBC, packed
# by the encoder that comes from BlueZ, with the counters that go around it, and
# once as bare samples. Both fit together at their ends.
HUM = b"".join(bytes([1, n]) + bytes.fromhex(h) + b"\0" for n, h in (
    (0x08, "ad000066d2000000b403da337d5794bf8208c81a71b403da337d5794bf8208c81a71b403da337d5794bf8208c81a71b403da337d5794bf8208"),
    (0x38, "ad000066d200000032069c6d00f68cdf55e52fe08232069c6d00f68cdf55e52fe08232069c6d00f68cdf55e52fe08232069c6d00f68cdf55e4"),
    (0xC8, "ad000066d20000004bf8208c81a71b403da337d5794bf8208c81a71b403da337d5794bf8208c81a71b403da337d5794bf8208c81a71b403da0"),
    (0xF8, "ad000066d2000000cdf55e52fe08232069c6d00f68cdf55e52fe08232069c6d00f68cdf55e52fe08232069c6d00f68cdf55e52fe08232069c4"),
))
PLAIN_HUM = struct.pack("<48h", *(round(12000 * math.sin(math.pi * i / 8)) for i in range(48)))

KEYS = bytes.fromhex("05010906a1018501050719e029e71500250175019508810295017508810195067508150025650507190029658100c0")
POINTS = bytes.fromhex("05010902a10185020901a1000509190129031500250195037501810295017505810105010930093109381581257f750895038106c0c0")


class Hands(Thing):
    """A keyboard or a mouse."""

    def __init__(self, name, kind=KEYBOARD, **k):
        able = PairingDelegate.KEYBOARD_INPUT_ONLY if kind == KEYBOARD else PairingDelegate.NO_OUTPUT_NO_INPUT
        super().__init__(name, kind, able=k.pop("able", able), uuids=[0x1124], **k)

    def build(self):
        E, i8, i16, b, u = sdp.DataElement, sdp.DataElement.unsigned_integer_8, sdp.DataElement.unsigned_integer_16, sdp.DataElement.boolean, lambda n: sdp.DataElement.uuid(UUID.from_16_bits(n))
        words = KEYS if self.kind == KEYBOARD else POINTS
        what = {
            0x0000: E.unsigned_integer_32(1), 0x0001: E.sequence([u(0x1124)]),
            0x0004: E.sequence([E.sequence([u(0x0100), i16(17)]), E.sequence([u(0x0011)])]), 0x0005: E.sequence([u(0x1002)]),
            0x0006: E.sequence([i16(0x656E), i16(0x6A), i16(0x100)]), 0x0009: E.sequence([E.sequence([u(0x1124), i16(0x101)])]),
            0x000D: E.sequence([E.sequence([E.sequence([u(0x0100), i16(19)]), E.sequence([u(0x0011)])])]), 0x0100: E.text_string(self.name.encode()),
            0x0201: i16(0x111), 0x0202: i8(0x40 if self.kind == KEYBOARD else 0x80), 0x0203: i8(33), 0x0204: b(True), 0x0205: b(True),
            0x0206: E.sequence([E.sequence([i8(0x22), E.text_string(words)])]), 0x0207: E.sequence([E.sequence([i16(0x409), i16(0x100)])]),
            0x020B: i16(0x100), 0x020C: i16(0xC80), 0x020D: b(True), 0x020E: b(False),
        }
        self.d.sdp_service_records = {1: [sdp.ServiceAttribute(k, v) for k, v in what.items()]}
        self.hid = hid.Device(self.d)

    async def type_code(self, dongle, code):
        self.typed = code
        return dongle.typed(self.id, code)

    async def type(self, codes):
        """Codes of keys as USB has them, one after the other."""
        for c in codes:
            for r in (c, 0):
                self.hid.send_data(bytes([1, 0, 0, r, 0, 0, 0, 0, 0]))
                await asyncio.sleep(0.03)

    async def move(self, x, y, buttons=0):
        self.hid.send_data(bytes([2, buttons, x & 255, y & 255, 0]))

    async def wake(self, pc):
        """Used again after it was switched off: it is the one that calls."""
        await self.around(True, False)
        for left in range(10, -1, -1):
            try:
                self.link = await self.d.connect(pc, transport=PhysicalTransport.BR_EDR)
                break
            except ConnectionError as e:
                # over real air, it calls for five seconds before it gives up
                if not left or "PAGE_TIMEOUT" not in str(e):
                    raise
                await asyncio.sleep(0.5)
        for step in (self.link.authenticate, self.link.encrypt, lambda: asyncio.sleep(0)):
            await asyncio.sleep(0.3)  # real air is not that quick, and events have to arrive before what they are about
            await step()
        await self.hid.connect_control_channel()
        await self.hid.connect_interrupt_channel()


class LowMouse(Thing):
    """A mouse the way most are made now: with Bluetooth Low Energy, which works
    in another way from the first byte to the last."""

    def __init__(self, name, battery=66):
        super().__init__(name, MOUSE)
        self.battery = battery

    async def start(self, air):
        self.t = t = await open_transport(f"unix:{air}")
        self.d = d = Device.from_config_with_hci(DeviceConfiguration(name=self.name, le_enabled=True, classic_enabled=False, keystore=None), t.source, t.sink)
        d.keystore = MemoryKeyStore()
        d.pairing_config_factory = lambda _: PairingConfig(sc=True, mitm=False, bonding=True, delegate=Person(self, self.able))
        d.on("connection", self.linked)
        u, P, R, W = UUID.from_16_bits, Characteristic.Properties, Characteristic.READABLE, Characteristic.WRITEABLE
        # nothing about it can be read before it is paired, as the rules demand
        secret = R | Characteristic.READ_REQUIRES_ENCRYPTION
        self.moved = Characteristic(u(0x2A4D), P.READ | P.NOTIFY, secret, bytes(4), [Descriptor(u(0x2908), R, bytes([2, 1]))])
        d.add_services([
            Service(u(0x180A), [Characteristic(u(0x2A50), P.READ, R, bytes.fromhex("026d0435b01000"))]),
            Service(u(0x1812), [
                Characteristic(u(0x2A4A), P.READ, secret, bytes.fromhex("11010003")), Characteristic(u(0x2A4C), P.WRITE_WITHOUT_RESPONSE, W, b"\0"),
                Characteristic(u(0x2A4B), P.READ, secret, POINTS), self.moved]),
            Service(u(0x180F), [Characteristic(u(0x2A19), P.READ | P.NOTIFY, R, bytes([self.battery]))]),
        ])
        await d.power_on()
        self.id = str(d.random_address).split("/")[0]
        await self.around(True)

    async def around(self, on, seen=None):
        flags = 6 if on and seen is not False else 4
        ad = AdvertisingData([(AdvertisingData.FLAGS, bytes([flags])), (AdvertisingData.APPEARANCE, struct.pack("<H", 0x03C2)),
                              (AdvertisingData.COMPLETE_LIST_OF_16_BIT_SERVICE_CLASS_UUIDS, struct.pack("<H", 0x1812)), (AdvertisingData.COMPLETE_LOCAL_NAME, self.name.encode())])
        if self.d.is_advertising:
            await self.d.stop_advertising()
        if on:
            await self.d.start_advertising(advertising_data=bytes(ad))

    async def move(self, x, y, buttons=0):
        await self.d.notify_subscribers(self.moved, bytes([buttons, x & 255, y & 255, 0]))


class Room:
    """All of them, the air between them, and the PC's adapter. The devices live
    in a thread of their own; `do` has one of them do something."""

    def __init__(self, folder, tool, qemu):
        self.air, self.qemu = f"{folder}/air", qemu
        self.p = subprocess.Popen(["setpriv", "--pdeathsig", "KILL", tool, self.air])
        while not os.path.exists(self.air):
            time.sleep(0.05)
        self.loop = asyncio.new_event_loop()
        threading.Thread(target=self.loop.run_forever, daemon=True).start()
        self.dongle = None

    def do(self, what, seconds=20):
        return asyncio.run_coroutine_threadsafe(what, self.loop).result(seconds)

    def plug(self):
        self.dongle = Dongle()
        self.do(self.dongle.plug(self.qemu, self.air))

    def pull(self):
        self.loop.call_soon_threadsafe(self.dongle.pull)

    def add(self, thing):
        self.do(thing.start(self.air))
        return thing
