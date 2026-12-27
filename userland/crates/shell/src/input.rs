//! Mice, touchpads and keyboards, straight from the kernel.

use candor_core::settings::Settings;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// How far the pointer goes, and how far the mouse or finger really went.
    Move((f32, f32), (f32, f32)),
    /// Position as a fraction of the screen (drawing tablets, virtual machines).
    MoveTo(f32, f32),
    Button(u16, bool),
    /// Lines; positive is down.
    Scroll(f32),
    /// 0 up, 1 down, 2 repeating
    Key(u16, i32),
    /// The laptop was closed, or opened.
    Lid(bool),
}

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const EV_SW: u16 = 5;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_TOUCH: u16 = 0x14a;
const BTN_TOOL_FINGER: u16 = 0x145;
const BTN_TOOL_DOUBLETAP: u16 = 0x14d;
const BTN_TOOL_TRIPLETAP: u16 = 0x14e;
const BTN_JOYSTICK: usize = 0x120;
const BTN_GAMEPAD: usize = 0x130;
const INPUT_PROP_ACCELEROMETER: usize = 6;
const INPUT_PROP_BUTTONPAD: usize = 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Raw {
    sec: i64,
    usec: i64,
    kind: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AbsInfo {
    value: i32,
    min: i32,
    max: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

const fn ior(nr: u64, size: u64) -> u64 {
    2 << 30 | size << 16 | (b'E' as u64) << 8 | nr
}

/// One finger's worth of touchpad.
#[derive(Default)]
struct Pad {
    /// Units per millimetre, so that speed does not depend on the model.
    res: (f32, f32),
    size: (AbsInfo, AbsInfo),
    /// The whole pad is the button; its lower right corner is the right one.
    clickpad: bool,
    x: i32,
    y: i32,
    last: Option<(i32, i32)>,
    fingers: u32,
    down_at: Option<Instant>,
    travelled: f32,
    most: u32,
    scroll: f32,
    pressed: Option<u16>,
}

enum Kind {
    Plain { abs: Option<(AbsInfo, AbsInfo)>, x: i32, y: i32, moved: bool, rel: (i32, i32) },
    Pad(Box<Pad>),
}

struct Device {
    file: File,
    kind: Kind,
}

pub struct Inputs {
    devices: HashMap<PathBuf, Device>,
    watch: RawFd,
    pub settings: Settings,
}

fn has(bits: &[u8], n: usize) -> bool {
    bits.get(n / 8).is_some_and(|b| b & (1 << (n % 8)) != 0)
}

impl Inputs {
    pub fn open(settings: Settings) -> Inputs {
        let watch = unsafe {
            let fd = libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK);
            // the steward changes a new device's owner once it is there, hence IN_ATTRIB
            libc::inotify_add_watch(fd, c"/dev/input".as_ptr(), libc::IN_CREATE | libc::IN_ATTRIB | libc::IN_DELETE);
            fd
        };
        let mut i = Inputs { devices: HashMap::new(), watch, settings };
        i.scan();
        i
    }

    pub fn fds(&self) -> impl Iterator<Item = RawFd> + '_ {
        std::iter::once(self.watch).chain(self.devices.values().map(|d| d.file.as_raw_fd()))
    }

    /// The laptop is closed, says its switch.
    pub fn shut(&self) -> bool {
        self.devices.values().any(|d| {
            let (mut on, mut has) = ([0u8; 4], [0u8; 4]);
            let fd = d.file.as_raw_fd();
            unsafe {
                libc::ioctl(fd, ior(0x20 + EV_SW as u64, 4) as _, has.as_mut_ptr());
                libc::ioctl(fd, ior(0x1b, 4) as _, on.as_mut_ptr());
            }
            has[0] & on[0] & 1 != 0
        })
    }

    fn scan(&mut self) {
        let Ok(dir) = std::fs::read_dir("/dev/input") else { return };
        for e in dir.flatten() {
            let p = e.path();
            if !e.file_name().to_string_lossy().starts_with("event") || self.devices.contains_key(&p) {
                continue;
            }
            if let Some(d) = Device::open(&p) {
                self.devices.insert(p, d);
            }
        }
    }

    /// Everything that happened since last time.
    pub fn read(&mut self) -> Vec<Input> {
        let mut b = [0u8; 4096];
        let mut news = false;
        while unsafe { libc::read(self.watch, b.as_mut_ptr().cast(), b.len()) } > 0 {
            news = true;
        }
        let mut out = Vec::new();
        let s = &self.settings;
        let before = self.devices.len();
        self.devices.retain(|_, d| d.read(s, &mut out));
        // Unplugged and back at once, a device may have the same name again,
        // so look after letting go of the old one.
        if news || self.devices.len() < before {
            self.scan();
        }
        out
    }
}

impl Device {
    fn open(path: &PathBuf) -> Option<Device> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(path).ok()?;
        let fd = file.as_raw_fd();
        let bits = |ev: u64, n: usize| {
            let mut v = vec![0u8; n];
            unsafe { libc::ioctl(fd, ior(0x20 + ev, n as u64) as _, v.as_mut_ptr()) };
            v
        };
        let abs = |axis: u64| {
            let mut a = AbsInfo::default();
            unsafe { libc::ioctl(fd, ior(0x40 + axis, 24) as _, &mut a) };
            a
        };
        let keys = bits(EV_KEY as u64, 96);
        let axes = bits(EV_ABS as u64, 8);
        let mut props = [0u8; 4];
        unsafe { libc::ioctl(fd, ior(0x09, 4) as _, props.as_mut_ptr()) };
        let two = has(&axes, 0) && has(&axes, 1);
        let kind = if two && has(&keys, BTN_TOOL_FINGER as usize) {
            let size = (abs(0), abs(1));
            let r = |a: AbsInfo| if a.resolution > 0 { a.resolution as f32 } else { (a.max - a.min).max(1) as f32 / 90.0 };
            Kind::Pad(Box::new(Pad {
                res: (r(size.0), r(size.1)),
                size,
                clickpad: has(&props, INPUT_PROP_BUTTONPAD),
                ..Default::default()
            }))
        } else {
            // the sticks of a game controller, and what feels a laptop being tilted, do not point at anything
            let points = two && !has(&keys, BTN_JOYSTICK) && !has(&keys, BTN_GAMEPAD) && !has(&props, INPUT_PROP_ACCELEROMETER);
            let abs = points.then(|| (abs(0), abs(1)));
            let (x, y) = abs.map_or((0, 0), |a| (a.0.value, a.1.value));
            Kind::Plain { abs, x, y, moved: false, rel: (0, 0) }
        };
        Some(Device { file, kind })
    }

    /// False once the device is gone.
    fn read(&mut self, s: &Settings, out: &mut Vec<Input>) -> bool {
        let mut buf = [0u8; 24 * 64];
        loop {
            let n = match self.file.read(&mut buf) {
                Ok(0) => return false,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return false,
            };
            for c in buf[..n].chunks_exact(24) {
                let r: Raw = unsafe { std::ptr::read_unaligned(c.as_ptr().cast()) };
                match &mut self.kind {
                    Kind::Pad(p) => p.event(r, s, out),
                    Kind::Plain { abs, x, y, moved, rel } => match (r.kind, r.code) {
                        (EV_REL, 0) => rel.0 += r.value,
                        (EV_REL, 1) => rel.1 += r.value,
                        (EV_REL, 8) => out.push(Input::Scroll(r.value as f32 * if s.natural_scroll { 3.0 } else { -3.0 })),
                        (EV_ABS, 0) => (*x, *moved) = (r.value, true),
                        (EV_ABS, 1) => (*y, *moved) = (r.value, true),
                        // Linux does not repeat a place that is the same as last time, though a mouse
                        // may have moved the pointer since: say it again with every press
                        (EV_KEY, BTN_TOUCH) => {
                            *moved |= r.value != 0;
                            out.push(Input::Button(BTN_LEFT, r.value != 0));
                        }
                        (EV_KEY, 0x110..=0x117) => {
                            *moved |= r.value != 0;
                            out.push(Input::Button(r.code, r.value != 0));
                        }
                        (EV_KEY, c) => out.push(Input::Key(c, r.value)),
                        (EV_SW, 0) => out.push(Input::Lid(r.value == 1)),
                        (EV_SYN, 0) => {
                            if *rel != (0, 0) {
                                let raw = (rel.0 as f32, rel.1 as f32);
                                // before any button in the same report
                                out.push(Input::Move(accelerate(raw.0, raw.1, s.pointer_speed), raw));
                                *rel = (0, 0);
                            }
                            if let (true, Some((ax, ay))) = (std::mem::take(moved), abs) {
                                let f = |v: i32, a: &AbsInfo| (v - a.min) as f32 / (a.max - a.min).max(1) as f32;
                                let at = Input::MoveTo(f(*x, ax), f(*y, ay));
                                // a tap reports where and that at once: move there first
                                let i = out.iter().rposition(|i| !matches!(i, Input::Button(..))).map_or(0, |i| i + 1);
                                out.insert(i, at);
                            }
                        }
                        _ => {}
                    },
                }
            }
        }
    }
}

/// Slow movements stay exact, fast ones go further.
fn accelerate(dx: f32, dy: f32, speed: f32) -> (f32, f32) {
    let v = (dx * dx + dy * dy).sqrt();
    let k = speed * (0.85 + (v / 14.0).min(1.6));
    (dx * k, dy * k)
}

impl Pad {
    fn event(&mut self, r: Raw, s: &Settings, out: &mut Vec<Input>) {
        match (r.kind, r.code) {
            (EV_ABS, 0) => self.x = r.value,
            (EV_ABS, 1) => self.y = r.value,
            (EV_KEY, BTN_TOOL_FINGER) if r.value != 0 => self.set_fingers(1),
            (EV_KEY, BTN_TOOL_DOUBLETAP) if r.value != 0 => self.set_fingers(2),
            (EV_KEY, BTN_TOOL_TRIPLETAP) if r.value != 0 => self.set_fingers(3),
            (EV_KEY, BTN_TOUCH) if r.value != 0 => {
                self.down_at = Some(Instant::now());
                self.travelled = 0.0;
                self.most = self.fingers;
                self.last = None;
                self.scroll = 0.0;
            }
            (EV_KEY, BTN_TOUCH) => {
                let short = self.down_at.take().is_some_and(|t| t.elapsed() < Duration::from_millis(220));
                if short && self.travelled < 1.5 && s.tap_to_click && self.pressed.is_none() {
                    let b = match self.most {
                        2 => BTN_RIGHT,
                        3 => 0x112,
                        _ => BTN_LEFT,
                    };
                    out.push(Input::Button(b, true));
                    out.push(Input::Button(b, false));
                }
                self.last = None;
                self.fingers = 0;
            }
            (EV_KEY, BTN_LEFT) if r.value != 0 => {
                let (ax, ay) = &self.size;
                let corner = self.clickpad
                    && self.x > ax.min + (ax.max - ax.min) / 2
                    && self.y > ay.min + (ay.max - ay.min) * 82 / 100;
                let b = if self.fingers == 2 || corner { BTN_RIGHT } else { BTN_LEFT };
                self.pressed = Some(b);
                out.push(Input::Button(b, true));
            }
            (EV_KEY, BTN_LEFT) => {
                if let Some(b) = self.pressed.take() {
                    out.push(Input::Button(b, false));
                }
            }
            (EV_KEY, 0x111..=0x117) => out.push(Input::Button(r.code, r.value != 0)),
            (EV_SYN, 0) => {
                if self.down_at.is_none() {
                    return;
                }
                let Some((lx, ly)) = self.last.replace((self.x, self.y)) else { return };
                let (dx, dy) = ((self.x - lx) as f32 / self.res.0, (self.y - ly) as f32 / self.res.1);
                self.travelled += dx.abs() + dy.abs();
                if self.fingers >= 2 {
                    self.scroll += dy * if s.natural_scroll { 1.0 } else { -1.0 };
                    let lines = self.scroll / 5.0;
                    if lines.abs() > 0.1 {
                        out.push(Input::Scroll(-lines));
                        self.scroll = 0.0;
                    }
                } else if (dx, dy) != (0.0, 0.0) {
                    let raw = (dx * 7.0, dy * 7.0);
                    out.push(Input::Move(accelerate(raw.0, raw.1, s.pointer_speed), raw));
                }
            }
            _ => {}
        }
    }

    fn set_fingers(&mut self, n: u32) {
        self.fingers = n;
        self.most = self.most.max(n);
        // the reported position may jump to another finger
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: u16, code: u16, value: i32) -> Raw {
        Raw { kind, code, value, ..Default::default() }
    }

    #[test]
    fn a_tap_where_the_last_one_was_is_still_there() {
        let file = |evs: &[(u16, u16, i32)]| {
            use std::io::{Seek, Write};
            let fd = unsafe { libc::memfd_create(c"events".as_ptr(), 0) };
            let mut f: File = unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) };
            for e in evs {
                let r = ev(e.0, e.1, e.2);
                f.write_all(unsafe { std::slice::from_raw_parts((&raw const r).cast(), 24) }).unwrap();
            }
            f.rewind().unwrap();
            f
        };
        let a = AbsInfo { max: 1000, ..Default::default() };
        let kind = Kind::Plain { abs: Some((a, a)), x: 250, y: 500, moved: false, rel: (0, 0) };
        // nothing but the press: Linux keeps quiet about a place that is the same
        let mut d = Device { file: file(&[(EV_KEY, BTN_TOUCH, 1), (EV_SYN, 0, 0), (EV_KEY, BTN_TOUCH, 0), (EV_SYN, 0, 0)]), kind };
        let mut out = Vec::new();
        d.read(&Settings::default(), &mut out);
        assert!(matches!(out[..], [Input::MoveTo(0.25, 0.5), Input::Button(BTN_LEFT, true), Input::Button(BTN_LEFT, false)]));
    }

    fn pad() -> Pad {
        let a = AbsInfo { max: 1000, resolution: 10, ..Default::default() };
        Pad { res: (10.0, 10.0), size: (a, a), clickpad: true, ..Default::default() }
    }

    fn play(p: &mut Pad, evs: &[(u16, u16, i32)]) -> Vec<Input> {
        let mut out = Vec::new();
        for e in evs {
            p.event(ev(e.0, e.1, e.2), &Settings::default(), &mut out);
        }
        out
    }

    #[test]
    fn tapping_clicks_and_two_fingers_right_click() {
        let tap = |tool| {
            play(&mut pad(), &[(1, tool, 1), (1, BTN_TOUCH, 1), (3, 0, 500), (3, 1, 500), (0, 0, 0), (1, BTN_TOUCH, 0), (0, 0, 0)])
        };
        assert_eq!(tap(BTN_TOOL_FINGER), [Input::Button(BTN_LEFT, true), Input::Button(BTN_LEFT, false)]);
        assert_eq!(tap(BTN_TOOL_DOUBLETAP), [Input::Button(BTN_RIGHT, true), Input::Button(BTN_RIGHT, false)]);
    }

    #[test]
    fn sliding_moves_and_does_not_click() {
        let out = play(
            &mut pad(),
            &[(1, BTN_TOOL_FINGER, 1), (1, BTN_TOUCH, 1), (3, 0, 100), (3, 1, 100), (0, 0, 0), (3, 0, 200), (0, 0, 0), (1, BTN_TOUCH, 0)],
        );
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], Input::Move((x, y), _) if x > 50.0 && y == 0.0), "{out:?}");
    }

    #[test]
    fn the_corner_of_a_clickpad_is_the_right_button() {
        let out = play(&mut pad(), &[(1, BTN_TOOL_FINGER, 1), (1, BTN_TOUCH, 1), (3, 0, 900), (3, 1, 950), (1, BTN_LEFT, 1), (1, BTN_LEFT, 0)]);
        assert_eq!(out, [Input::Button(BTN_RIGHT, true), Input::Button(BTN_RIGHT, false)]);
    }
}
