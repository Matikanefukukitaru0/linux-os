//! The kernel's side of sound: opening devices, writing and reading samples,
//! and the switches and sliders that a sound chip has. Straight ioctls on
//! /dev/snd, laid out as in the kernel's `sound/asound.h` for 64-bit PCs.

use candor_core::pulse::{End, Format};
use std::ffi::CString;
use std::io::{Error, Result};

fn open(path: &str) -> Result<i32> {
    let p = CString::new(path).unwrap();
    match unsafe { libc::open(p.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC) } {
        -1 => Err(Error::last_os_error()),
        fd => Ok(fd),
    }
}

/// # Safety
/// `T` has to be what the kernel expects for `what`.
unsafe fn ioctl<T>(fd: i32, what: u64, arg: *mut T) -> Result<()> {
    match libc::ioctl(fd, what as _, arg) {
        r if r < 0 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}

fn text(b: &[u8]) -> String {
    let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).trim().to_string()
}

// ---- playing and recording ----

#[repr(C)]
#[derive(Clone, Copy)]
struct Interval {
    min: u32,
    max: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Clone)]
struct HwParams {
    flags: u32,
    masks: [[u32; 8]; 8],
    intervals: [Interval; 21],
    asked: u32,
    changed: u32,
    info: u32,
    bits: u32,
    rate: [u32; 2],
    fifo: u64,
    rest: [u64; 8],
}

const ACCESS: usize = 0;
const FORMAT: usize = 1;
const SUBFORMAT: usize = 2;
const CHANNELS: usize = 2;
const RATE: usize = 3;
const PERIOD: usize = 5;
const BUFFER: usize = 9;

impl HwParams {
    fn any() -> HwParams {
        let all = Interval { min: 0, max: u32::MAX, flags: 0 };
        let mut h = HwParams {
            flags: 0,
            masks: [[0; 8]; 8],
            intervals: [Interval { min: 0, max: 0, flags: 0 }; 21],
            asked: u32::MAX,
            changed: 0,
            info: u32::MAX,
            bits: 0,
            rate: [0; 2],
            fifo: 0,
            rest: [0; 8],
        };
        h.masks[..3].fill([u32::MAX; 8]);
        h.intervals[..12].fill(all);
        // plain reading and writing, left and right taking turns
        h.masks[ACCESS] = [1 << 3, 0, 0, 0, 0, 0, 0, 0];
        h.masks[SUBFORMAT] = [1, 0, 0, 0, 0, 0, 0, 0];
        h
    }

    fn set(&mut self, what: usize, min: u32, max: u32) {
        self.intervals[what] = Interval { min, max, flags: 4 };
    }
}

#[repr(C)]
#[derive(Default)]
struct SwParams {
    stamps: i32,
    step: u32,
    sleep: u32,
    _pad: u32,
    wake: u64,
    align: u64,
    start: u64,
    stop: u64,
    silence_from: u64,
    silence: u64,
    boundary: u64,
    version: u32,
    stamp_kind: u32,
    rest: [u64; 7],
}

#[repr(C)]
struct SyncPtr {
    flags: u32,
    _pad: u32,
    state: i32,
    _pad2: u32,
    hw: u64,
    rest: [u64; 6],
    app: u64,
    wake: u64,
    rest2: [u64; 6],
}

#[repr(C)]
struct Transfer {
    done: i64,
    data: *mut u8,
    frames: u64,
}

const HW_REFINE: u64 = 0xc260_4110;
const HW_PARAMS: u64 = 0xc260_4111;
const SW_PARAMS: u64 = 0xc088_4113;
const DELAY: u64 = 0x8008_4121;
const SYNC_PTR: u64 = 0xc088_4123;
const PREPARE: u64 = 0x4140;
const START: u64 = 0x4142;
const DROP: u64 = 0x4143;
const WRITE: u64 = 0x4018_4150;
const READ: u64 = 0x8018_4151;

const _: () = assert!(size_of::<HwParams>() == 608 && size_of::<SwParams>() == 136 && size_of::<SyncPtr>() == 136);

const RUNNING: i32 = 3;
const XRUN: i32 = 4;

/// The kernel's numbers for the formats we can use, the best first.
const FORMATS: [(u32, Format); 4] =
    [(10, Format::S32(End::Little)), (6, Format::S24In32(End::Little)), (32, Format::S24(End::Little)), (2, Format::S16(End::Little))];

/// An open device.
pub struct Pcm {
    fd: i32,
    pub rate: u32,
    pub channels: usize,
    pub format: Format,
    /// Frames that fit.
    pub buffer: usize,
    play: bool,
    bytes: Vec<u8>,
}

impl Drop for Pcm {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

impl Pcm {
    /// `rate` is a wish; the nearest one the device can do is used.
    pub fn open(card: u32, device: u32, play: bool, rate: u32) -> Result<Pcm> {
        let fd = open(&format!("/dev/snd/pcmC{card}D{device}{}", if play { 'p' } else { 'c' }))?;
        let mut p = Pcm { fd, rate, channels: 2, format: FORMATS[3].1, buffer: 0, play, bytes: vec![] };
        let refine = |h: &HwParams| {
            let mut h = h.clone();
            unsafe { ioctl(fd, HW_REFINE, &mut h) }.map(|_| h)
        };
        let any = refine(&HwParams::any())?;
        let formats: Vec<_> = FORMATS.iter().filter(|f| any.masks[FORMAT][f.0 as usize / 32] & 1 << (f.0 % 32) != 0).collect();
        if formats.is_empty() {
            return Err(Error::other("It wants a kind of samples Candor cannot make."));
        }
        // Some drivers, above all that for USB, agree to things they then
        // refuse. So nothing counts until it is really set.
        let mut done = Err(Error::from_raw_os_error(libc::EINVAL));
        'all: for (number, format) in formats {
            let mut h = any.clone();
            h.masks[FORMAT] = [0; 8];
            h.masks[FORMAT][*number as usize / 32] = 1 << (number % 32);
            let Ok(mut h) = refine(&h) else { continue };
            // two channels, or as few as it takes
            let c = h.intervals[CHANNELS];
            let channels = 2u32.clamp(c.min, c.max.max(c.min));
            h.set(CHANNELS, channels, channels);
            let Ok(h) = refine(&h) else { continue };
            // The rate asked for, or the usual ones, or whatever is nearest.
            let i = h.intervals[RATE];
            let near = 48_000u32.clamp(i.min, i.max.max(i.min));
            for (from, to) in [(rate, rate), (48_000, 48_000), (44_100, 44_100), (near, i.max), (i.min, near)] {
                let mut t = h.clone();
                t.set(RATE, from, to);
                let Ok(t) = refine(&t) else { continue };
                let r = t.intervals[RATE].min;
                // The device interrupts once per period. We go by the clock, so
                // there is no use for many of them, only for a buffer with some
                // reserve.
                for (period, buffer) in [((r / 100, r / 20), (r / 5, r / 2)), ((r / 200, r / 10), (r / 10, r)), ((1, u32::MAX), (r / 25, u32::MAX)), ((1, u32::MAX), (1, u32::MAX))] {
                    let mut t = t.clone();
                    t.set(RATE, r, r);
                    t.set(PERIOD, period.0, period.1);
                    t.set(BUFFER, buffer.0, buffer.1);
                    match unsafe { ioctl(fd, HW_PARAMS, &mut t) } {
                        Ok(()) => {
                            done = Ok((t, channels, *format));
                            break 'all;
                        }
                        Err(e) if e.raw_os_error() == Some(libc::EINVAL) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        let (t, channels, format) = done?;
        (p.rate, p.channels, p.format, p.buffer) = (t.intervals[RATE].min, channels as usize, format, t.intervals[BUFFER].min as usize);
        let boundary = {
            let mut b = p.buffer as u64;
            while b * 2 <= i64::MAX as u64 - p.buffer as u64 {
                b *= 2;
            }
            b
        };
        // Playing starts when we say so, recording at once. Both stop by
        // themselves when we have not kept up.
        let start = if play { boundary } else { 1 };
        let mut s = SwParams { step: 1, wake: p.buffer as u64 / 4, align: 1, start, stop: p.buffer as u64, boundary, version: 0x2_0012, stamp_kind: 1, ..Default::default() };
        unsafe { ioctl(fd, SW_PARAMS, &mut s) }?;
        p.prepare()?;
        Ok(p)
    }

    fn plain(&self, what: u64) -> Result<()> {
        unsafe { ioctl(self.fd, what, std::ptr::null_mut::<u8>()) }
    }

    pub fn prepare(&mut self) -> Result<()> {
        self.plain(PREPARE)
    }

    pub fn start(&mut self) -> Result<()> {
        self.plain(START)
    }

    /// Silence, now.
    pub fn stop(&mut self) {
        let _ = self.plain(DROP);
        let _ = self.prepare();
    }

    /// Frames between us and the device: written and not yet played, or
    /// recorded and not yet read. An error if it has stopped.
    pub fn queued(&self) -> Result<usize> {
        // flags: ask the hardware, and leave our side as the kernel has it
        let mut s: SyncPtr = unsafe { std::mem::zeroed() };
        s.flags = 1 | 2 | 4;
        unsafe { ioctl(self.fd, SYNC_PTR, &mut s) }?;
        match s.state {
            RUNNING => {}
            XRUN => return Err(Error::from_raw_os_error(libc::EPIPE)),
            _ if self.play => {}
            _ => return Ok(0),
        }
        Ok(if self.play { s.app.wrapping_sub(s.hw) } else { s.hw.wrapping_sub(s.app) }.min(self.buffer as u64) as usize)
    }

    /// The same, with everything that is on its way inside the device.
    pub fn delay(&self) -> usize {
        let mut d = 0i64;
        let _ = unsafe { ioctl(self.fd, DELAY, &mut d) };
        d.clamp(0, 10 * self.rate as i64) as usize
    }

    /// Write pairs of samples. What does not fit is lost; the caller has
    /// asked before how much does.
    pub fn write(&mut self, pairs: &[f32]) -> Result<()> {
        self.bytes.clear();
        let f = self.format;
        for p in pairs.chunks_exact(2) {
            match self.channels {
                1 => f.write((p[0] + p[1]) * 0.5, &mut self.bytes),
                n => {
                    f.write(p[0], &mut self.bytes);
                    f.write(p[1], &mut self.bytes);
                    (2..n).for_each(|_| f.write(0.0, &mut self.bytes));
                }
            }
        }
        let mut t = Transfer { done: 0, data: self.bytes.as_mut_ptr(), frames: (pairs.len() / 2) as u64 };
        match unsafe { ioctl(self.fd, WRITE, &mut t) } {
            Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => Ok(()),
            r => r,
        }
    }

    /// Append what has been recorded to `out`, as pairs.
    pub fn read(&mut self, out: &mut Vec<f32>) -> Result<()> {
        let size = self.format.bytes();
        let frame = size * self.channels;
        self.bytes.resize(4096 * frame, 0);
        loop {
            let mut t = Transfer { done: 0, data: self.bytes.as_mut_ptr(), frames: 4096 };
            match unsafe { ioctl(self.fd, READ, &mut t) } {
                Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => return Ok(()),
                r => r?,
            }
            let n = (t.done.max(0) as usize).min(4096);
            for f in self.bytes[..n * frame].chunks_exact(frame) {
                let l = self.format.read(f);
                out.extend([l, if self.channels > 1 { self.format.read(&f[size..]) } else { l }]);
            }
            if n < 4096 {
                return Ok(());
            }
        }
    }
}

// ---- switches and sliders ----

#[repr(C)]
#[derive(Clone, Copy)]
struct ElemId {
    number: u32,
    iface: i32,
    device: u32,
    sub: u32,
    name: [u8; 44],
    index: u32,
}

#[repr(C)]
struct ElemInfo {
    id: ElemId,
    kind: i32,
    access: u32,
    count: u32,
    owner: i32,
    /// min, max, step - or how many items, which one, and its name
    value: [u8; 128],
    rest: [u8; 64],
}

#[repr(C, align(8))]
struct ElemValue {
    id: ElemId,
    indirect: u64,
    value: [u8; 1024],
    rest: [u8; 128],
}

#[repr(C)]
struct ElemList {
    offset: u32,
    space: u32,
    used: u32,
    count: u32,
    ids: *mut ElemId,
    rest: [u64; 7],
}

const _: () = assert!(size_of::<ElemInfo>() == 272 && size_of::<ElemValue>() == 1224 && size_of::<ElemList>() == 80 && size_of::<ElemId>() == 64);

const CARD_INFO: u64 = 0x8178_5501;
const ELEM_LIST: u64 = 0xc050_5510;
const ELEM_INFO: u64 = 0xc110_5511;
const ELEM_READ: u64 = 0xc4c8_5512;
const ELEM_WRITE: u64 = 0xc4c8_5513;
const SUBSCRIBE: u64 = 0xc004_5516;
const TLV_READ: u64 = 0xc008_551a;
const NEXT_DEVICE: u64 = 0x8004_5530;
const PCM_INFO: u64 = 0xc120_5531;

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Switch,
    /// From, to, and what they mean in hundredths of a decibel if it says so.
    Slider { min: i64, max: i64, scale: Vec<u32> },
    Choice(Vec<String>),
    Bytes,
    Other,
}

/// One switch, slider or socket of a card.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub number: u32,
    /// Belongs to the mixer, to the card (sockets), or to a device.
    pub iface: i32,
    pub device: u32,
    pub name: String,
    pub index: u32,
    pub count: u32,
    pub what: What,
    pub writable: bool,
}

pub const CARD: i32 = 0;
pub const MIXER: i32 = 2;
pub const DEVICE: i32 = 3;

pub struct Ctl {
    pub fd: i32,
    /// The card's names: short, and long with where it sits.
    pub id: String,
    pub name: String,
    pub driver: String,
}

impl Drop for Ctl {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

impl Ctl {
    pub fn open(card: u32) -> Result<Ctl> {
        let mut c = Ctl { fd: open(&format!("/dev/snd/controlC{card}"))?, id: String::new(), name: String::new(), driver: String::new() };
        let mut b = [0u8; 376];
        unsafe { ioctl(c.fd, CARD_INFO, b.as_mut_ptr()) }?;
        (c.id, c.driver, c.name) = (text(&b[8..24]), text(&b[24..40]), text(&b[40..72]));
        let mut on = 1i32;
        unsafe { ioctl(c.fd, SUBSCRIBE, &mut on) }?;
        Ok(c)
    }

    /// The numbers of the controls that have changed. None if the card is gone.
    pub fn changes(&self) -> Option<Vec<u32>> {
        let mut v = vec![];
        let mut b = [0u8; 72 * 16];
        loop {
            let n = unsafe { libc::read(self.fd, b.as_mut_ptr().cast(), b.len()) };
            if n <= 0 {
                let e = Error::last_os_error().raw_os_error();
                return (n < 0 && matches!(e, Some(libc::EAGAIN | libc::EINTR))).then_some(v);
            }
            // type, what happened, then the control's id
            v.extend(b[..n as usize].chunks_exact(72).map(|e| u32::from_ne_bytes(e[8..12].try_into().unwrap())));
        }
    }

    /// The devices of the card that can play (or record): number and name.
    pub fn devices(&self, play: bool) -> Vec<(u32, String)> {
        let mut v = vec![];
        let mut d = -1i32;
        while v.len() < 64 && unsafe { ioctl(self.fd, NEXT_DEVICE, &mut d) }.is_ok() && d >= 0 {
            let mut b = [0u8; 288];
            b[0..4].copy_from_slice(&(d as u32).to_ne_bytes());
            b[8..12].copy_from_slice(&(!play as i32).to_ne_bytes());
            if unsafe { ioctl(self.fd, PCM_INFO, b.as_mut_ptr()) }.is_ok() {
                v.push((d as u32, format!("{} {}", text(&b[16..80]), text(&b[80..160]))));
            }
        }
        v
    }

    pub fn controls(&self) -> Vec<Control> {
        let mut l = ElemList { offset: 0, space: 0, used: 0, count: 0, ids: std::ptr::null_mut(), rest: [0; 7] };
        if unsafe { ioctl(self.fd, ELEM_LIST, &mut l) }.is_err() {
            return vec![];
        }
        let none = ElemId { number: 0, iface: 0, device: 0, sub: 0, name: [0; 44], index: 0 };
        let mut ids = vec![none; (l.count as usize).min(4096)];
        (l.space, l.ids) = (ids.len() as u32, ids.as_mut_ptr());
        if ids.is_empty() || unsafe { ioctl(self.fd, ELEM_LIST, &mut l) }.is_err() {
            return vec![];
        }
        ids.truncate(l.used as usize);
        ids.iter().filter_map(|id| self.about(id)).collect()
    }

    fn info(&self, id: &ElemId, item: u32) -> Option<ElemInfo> {
        let mut i: ElemInfo = unsafe { std::mem::zeroed() };
        i.id = *id;
        i.value[4..8].copy_from_slice(&item.to_ne_bytes());
        unsafe { ioctl(self.fd, ELEM_INFO, &mut i) }.is_ok().then_some(i)
    }

    fn about(&self, id: &ElemId) -> Option<Control> {
        let i = self.info(id, 0)?;
        let long = |n: usize| i64::from_ne_bytes(i.value[n * 8..n * 8 + 8].try_into().unwrap());
        let what = match i.kind {
            1 => What::Switch,
            2 => What::Slider { min: long(0), max: long(1), scale: if i.access & 16 != 0 { self.scale(id.number) } else { vec![] } },
            3 => {
                let n = u32::from_ne_bytes(i.value[..4].try_into().unwrap()).min(64);
                What::Choice((0..n).map(|k| self.info(id, k).map_or(String::new(), |i| text(&i.value[8..72]))).collect())
            }
            4 => What::Bytes,
            _ => What::Other,
        };
        Some(Control {
            number: id.number,
            iface: id.iface,
            device: id.device,
            name: text(&id.name),
            index: id.index,
            count: i.count,
            what,
            writable: i.access & 2 != 0 && i.access & 256 == 0,
        })
    }

    fn scale(&self, number: u32) -> Vec<u32> {
        let mut b = [0u32; 130];
        (b[0], b[1]) = (number, 512);
        match unsafe { ioctl(self.fd, TLV_READ, b.as_mut_ptr()) } {
            Ok(()) => b[2..].to_vec(),
            Err(_) => vec![],
        }
    }

    fn value(&self, number: u32) -> Option<ElemValue> {
        let mut v: ElemValue = unsafe { std::mem::zeroed() };
        v.id.number = number;
        unsafe { ioctl(self.fd, ELEM_READ, &mut v) }.is_ok().then_some(v)
    }

    /// The first value of a control.
    pub fn get(&self, c: &Control) -> Option<i64> {
        let v = self.value(c.number)?;
        Some(match c.what {
            What::Choice(_) => u32::from_ne_bytes(v.value[..4].try_into().unwrap()) as i64,
            _ => i64::from_ne_bytes(v.value[..8].try_into().unwrap()),
        })
    }

    pub fn bytes(&self, c: &Control) -> Vec<u8> {
        self.value(c.number).map_or(vec![], |v| v.value[..(c.count as usize).min(512)].to_vec())
    }

    /// Set all channels of a control to this.
    pub fn set(&self, c: &Control, to: i64) -> bool {
        if !c.writable {
            return false;
        }
        let mut v: ElemValue = unsafe { std::mem::zeroed() };
        v.id.number = c.number;
        let n = (c.count as usize).min(128);
        for i in 0..n {
            match c.what {
                What::Choice(_) => v.value[i * 4..i * 4 + 4].copy_from_slice(&(to as u32).to_ne_bytes()),
                _ => v.value[i * 8..i * 8 + 8].copy_from_slice(&to.to_ne_bytes()),
            }
        }
        unsafe { ioctl(self.fd, ELEM_WRITE, &mut v) }.is_ok()
    }
}

/// The setting of a slider that comes closest to `db` hundredths of a decibel
/// without going above it. A slider that does not say what it means goes to
/// its top, which is as loud as the maker thought right.
pub fn level(min: i64, max: i64, scale: &[u32], db: i32) -> i64 {
    fn inner(min: i64, max: i64, t: &[u32], db: i32, depth: u8) -> Option<i64> {
        let (kind, len) = (*t.first()?, *t.get(1)? as usize / 4);
        let d = t.get(2..2 + len)?;
        let v = |i: usize| d.get(i).map(|v| *v as i32);
        Some(match kind {
            0 if depth < 3 => inner(min, max, d, db, depth + 1)?,
            1 => {
                let step = (v(1)? & 0xffff) as i64;
                if step == 0 { max } else { min + (db as i64 - v(0)? as i64).div_euclid(step) }
            }
            4 | 5 => {
                let (lo, hi) = (v(0)? as i64, v(1)? as i64);
                if hi <= lo { max } else { min + ((db as i64 - lo) * (max - min)).div_euclid(hi - lo) }
            }
            3 if depth < 3 => {
                // ranges: from, to, and a scale of their own
                let (mut rest, mut best) = (d, None);
                while let (Some(from), Some(to), Some(len)) = (rest.first(), rest.get(1), rest.get(3)) {
                    let end = (4 + *len as usize / 4).min(rest.len());
                    let l = inner(*from as i64, *to as i64, &rest[2..end], db, depth + 1)?;
                    if best.is_none() || l >= *from as i64 {
                        best = Some(l.clamp(*from as i64, *to as i64));
                    }
                    rest = &rest[end..];
                }
                best?
            }
            _ => return None,
        })
    }
    inner(min, max, scale, db, 0).unwrap_or(max).clamp(min, max.max(min))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliders_go_to_the_right_place() {
        let db = |v: i32| v as u32;
        // the usual Realtek output: 0 to 87 in steps of 0.75 dB, ending at 0 dB
        let out = [1, 8, db(-6525), 75];
        assert_eq!(level(0, 87, &out, 0), 87);
        assert_eq!(level(0, 87, &out, -1000), 73);
        // its input: -17.25 dB to +30 dB
        let input = [1, 8, db(-1725), 75];
        assert_eq!(level(0, 63, &input, 0), 23);
        // the microphone's extra strength: 0, 10, 20, 30 dB
        assert_eq!(level(0, 3, &[1, 8, 0, 1000], 2000), 2);
        // from the least to the most, as USB devices have it
        assert_eq!(level(0, 100, &[4, 8, db(-5000), 0], 0), 100);
        assert_eq!(level(0, 151, &[4, 8, db(-2837), db(950)], 0), 113);
        // two ranges
        let two = [3, 48, 0, 10, 1, 8, db(-4000), 200, 11, 20, 1, 8, db(-1900), 200];
        assert_eq!(level(0, 20, &two, 0), 20);
        assert_eq!(level(0, 20, &two, -1000), 15);
        assert_eq!(level(0, 20, &two, -3000), 5);
        // nothing known, or nonsense
        for t in [&[][..], &[1], &[1, 8, 5], &[9, 8, 1, 1], &[4, 8, 0, 0], &[0, 400, 1, 2], &[1, 8, 0, 0]] {
            assert_eq!(level(3, 31, t, 0), 31, "{t:?}");
        }
    }
}
