//! The sound server: takes what programs play, mixes it, and hands it to the
//! sound chip; takes what the microphone hears and hands it to those who may
//! have it. It is the only one who can open either, so what it says about
//! who is playing and who is listening is the whole truth.
//!
//! Programs speak PulseAudio's language with it (`client`). It runs with
//! priority over everything else, so that music plays on while the PC is
//! busy, and therefore never waits for anything: not for a disk, not for a
//! program that has stopped reading.

mod air;
mod alsa;
mod cards;
mod client;
mod device;
mod queue;
mod resample;
mod stream;

use candor_core::proto::Link;
use candor_core::pulse::{command, Out, Packet, Spec, Wire};
use candor_core::pulse::{prop, End, Format};
use candor_core::sound::*;
use candor_core::{clock, settings};
use cards::{Card, Way};
use client::{about, Client};
use device::Device;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// What programs call the one output and the one input there are.
const OUTPUT: &str = "candor";
const INPUT: &str = "candor.microphone";
/// Seconds of sound kept ready when nobody is in a hurry, and at least.
const RELAXED: f64 = 0.15;
const SOON: f64 = 0.024;
const MOST_CLIENTS: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Program {
    name: String,
    volume: u8,
    muted: bool,
    listen: Option<bool>,
}

impl Default for Program {
    fn default() -> Self {
        Program { name: String::new(), volume: 100, muted: false, listen: None }
    }
}

/// What is remembered from one day to the next.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// How loud each port is, and whether it is muted.
    ports: BTreeMap<String, (u8, bool)>,
    /// Ports by how much they are wanted.
    order: Vec<String>,
    programs: BTreeMap<String, Program>,
}

/// A running app that has a connection.
struct App {
    id: String,
    /// None until the steward has said who it is.
    key: Option<String>,
    met: Instant,
}

/// A sound of our own, in pairs of samples.
struct Voice {
    pairs: Vec<f32>,
    at: usize,
}

/// Something that is connected through the air.
struct Aired {
    who: Air,
    /// So that two of them can be told apart.
    number: u32,
    /// What the steward was asked to open the way for.
    asked: Use,
    since: Instant,
    line: Option<Line>,
    /// Not before this, after it went wrong.
    again: Instant,
    /// How loud it was told to be, from 0 to 127.
    volume: Option<u8>,
}

#[derive(Clone)]
enum Line {
    Music(Rc<RefCell<air::Music>>),
    Call(Rc<RefCell<air::Call>>),
}

/// The volume as headphones count it. The way back gives the same again.
fn of_127(percent: u8) -> u8 {
    ((percent as u32 * 127 + 50) / 100) as u8
}

impl Aired {
    fn key(&self) -> String {
        format!("air-{}", self.who.id)
    }

    fn way(&self, out: bool) -> Way {
        let kind = if out { self.who.kind } else { Kind::Microphone };
        let key = if out { self.key() } else { format!("{}/mic", self.key()) };
        Way {
            port: Port { key, name: self.who.name.clone(), kind, used: false, plugged: Some(true), problem: None, air: true },
            place: cards::Place { card: u32::MAX, device: self.number, usb: false, air: true },
            select: None,
            // A microphone that spoils the music is the last one to pick.
            rank: if out { 90 } else { 0 },
        }
    }
}

pub struct Server {
    listener: UnixListener,
    control: Option<UnixListener>,
    steward: Option<Link>,
    clients: Vec<Client>,
    apps: Vec<App>,
    /// The last number given to a client or a stream.
    next: u32,

    cards: Vec<Card>,
    airs: Vec<Aired>,
    /// Which of them the microphone is needed of.
    air_mic: Option<u32>,
    /// Something is to be played, or was a moment ago.
    in_use: bool,
    outputs: Vec<Way>,
    inputs: Vec<Way>,
    out_key: Option<String>,
    in_key: Option<String>,
    looked: bool,
    hushed: Option<String>,

    out: Option<Device>,
    /// Where that device is, and the rate that was asked of it.
    place: Option<cards::Place>,
    asked_rate: u32,
    /// The device is playing, not only open.
    running: bool,
    /// Nobody has played anything since then.
    idle: Instant,
    /// Seconds that turned out to be needed to keep up.
    floor: f64,
    /// It could not be opened, and why.
    trouble: Option<String>,
    /// Outputs that could not be opened, and why. Sound goes elsewhere until
    /// something is plugged in or out.
    broken: Vec<(String, String)>,
    doing: Vec<(usize, usize, usize)>,
    retry: Instant,
    gain: f32,
    limit: f32,
    mix: Vec<f32>,
    voices: Vec<Voice>,
    peak: f32,

    mic: Option<Device>,
    /// It is a real one, not a stand-in that hears nothing.
    mic_real: bool,
    heard: Vec<f32>,
    mic_peak: f32,

    saved: Saved,
    file: PathBuf,
    save_at: Option<Instant>,
    noises: Vec<(Noise, Instant)>,
    meters: Option<Instant>,
    told: Option<Sound>,
    tell_at: Instant,
    /// For tests: write down what would be played instead of playing it.
    keep: Option<std::fs::File>,
}

/// Started by the steward, with the sockets already open.
pub fn run() -> ! {
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        // Being paged out would be heard. Only what is used counts, not the
        // whole program file.
        const ON_FAULT: i32 = 4;
        libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE | ON_FAULT);
    }
    let [listener, control] = [3, 4].map(|fd| unsafe {
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        UnixListener::from_raw_fd(fd)
    });
    let mut s = Server::new(listener, Some(control), "/data/sound/settings.json".into());
    s.look();
    loop {
        s.turn();
    }
}

/// Without the steward, for trying things out: `candor sound-test SOCKET [FILE]`
pub fn try_out(args: &[String]) -> ! {
    let path = args.first().expect("a path for the socket");
    let _ = std::fs::remove_file(path);
    let mut s = Server::new(UnixListener::bind(path).expect("socket"), None, format!("{path}.json").into());
    s.keep = args.get(1).map(|p| std::fs::File::create(p).expect("file"));
    loop {
        s.turn();
    }
}

/// The app that a process belongs to.
fn app_of(pid: i32) -> String {
    let g = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
    let id = g.lines().find_map(|l| l.split("/apps/").nth(1)).and_then(|l| l.split('/').next());
    id.unwrap_or("candor").trim().to_string()
}

fn peer(fd: i32) -> i32 {
    let mut u = libc::ucred { pid: 0, uid: u32::MAX, gid: 0 };
    let mut n = size_of::<libc::ucred>() as libc::socklen_t;
    unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut u).cast(), &mut n) };
    u.pid
}

fn poll(fds: &mut [libc::pollfd], wait: Duration) {
    let t = libc::timespec { tv_sec: wait.as_secs() as _, tv_nsec: wait.subsec_nanos() as _ };
    unsafe { libc::ppoll(fds.as_mut_ptr(), fds.len() as _, &t, std::ptr::null()) };
}

impl Server {
    pub fn new(listener: UnixListener, control: Option<UnixListener>, file: PathBuf) -> Server {
        let _ = listener.set_nonblocking(true);
        if let Some(c) = &control {
            let _ = c.set_nonblocking(true);
        }
        let now = Instant::now();
        Server {
            listener,
            control,
            steward: None,
            clients: vec![],
            apps: vec![],
            next: 0,
            cards: vec![],
            airs: vec![],
            air_mic: None,
            in_use: false,
            outputs: vec![],
            inputs: vec![],
            out_key: None,
            in_key: None,
            looked: false,
            hushed: None,
            out: None,
            place: None,
            asked_rate: 0,
            running: false,
            idle: now,
            floor: SOON,
            trouble: None,
            broken: vec![],
            doing: vec![],
            retry: now,
            gain: 0.0,
            limit: 1.0,
            mix: vec![],
            voices: vec![],
            peak: 0.0,
            mic: None,
            mic_real: false,
            heard: vec![],
            mic_peak: 0.0,
            saved: std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(),
            file,
            save_at: None,
            noises: vec![],
            meters: None,
            told: None,
            tell_at: now,
            keep: None,
        }
    }

    /// Wait for something to do, and do it.
    pub fn turn(&mut self) {
        self.calls();
        let mut wait = self.play().min(self.listen());
        if self.tune() {
            wait = Duration::ZERO;
        }
        let wait = wait.min(self.housekeeping());
        let f = |fd: i32, events| libc::pollfd { fd, events, revents: 0 };
        let (i, o) = (libc::POLLIN, libc::POLLOUT);
        let mut fds = vec![
            f(self.listener.as_raw_fd(), if self.clients.len() < MOST_CLIENTS { i } else { 0 }),
            f(self.control.as_ref().map_or(-1, |c| c.as_raw_fd()), i),
            f(self.steward.as_ref().map_or(-1, |s| s.fd()), i | if self.steward.as_ref().is_some_and(|s| s.wants_write()) { o } else { 0 }),
        ];
        let cards_at = fds.len();
        fds.extend(self.cards.iter().map(|c| f(c.ctl.fd, i)));
        let calls_at = fds.len();
        fds.extend(self.airs.iter().filter_map(|a| if let Some(Line::Call(c)) = &a.line { Some(f(c.borrow().fd(), i)) } else { None }));
        let clients_at = fds.len();
        let now = Instant::now();
        fds.extend(self.clients.iter().map(|c| f(if c.rest.is_some_and(|r| r > now) { -1 } else { c.wire.fd() }, i | if c.wire.waiting() > 0 { o } else { 0 })));
        poll(&mut fds, wait);

        for (k, p) in fds[clients_at..].iter().enumerate() {
            if p.revents & o != 0 {
                self.clients[k].wire.flush();
            }
            if p.revents & !o != 0 {
                self.hear(k);
            }
        }
        self.farewells();
        let mut look = false;
        for (k, p) in fds[cards_at..calls_at].iter().enumerate() {
            if p.revents != 0 {
                match self.cards[k].ctl.changes() {
                    Some(c) => look |= self.cards[k].concerns(&c),
                    None => look = true,
                }
            }
        }
        if look {
            self.look();
        }
        if fds[0].revents != 0 {
            while let Ok((stream, _)) = self.listener.accept() {
                let app = app_of(peer(stream.as_raw_fd()));
                if let Ok(wire) = Wire::new(stream) {
                    self.next += 1;
                    self.clients.push(Client::new(wire, self.next, app));
                }
                if self.clients.len() >= MOST_CLIENTS {
                    break;
                }
            }
        }
        if fds[1].revents != 0 {
            if let Some(Ok((stream, _))) = self.control.as_ref().map(|c| c.accept()) {
                self.steward = Link::new(stream).ok();
                self.told = None;
                self.tell_at = Instant::now();
                // it does not know who anybody is
                for a in 0..self.apps.len() {
                    let id = self.apps[a].id.clone();
                    self.say(&FromSound::Who(id));
                }
            }
        }
        if fds[2].revents != 0 {
            self.from_steward();
        }
    }

    // ---- programs ----

    fn hear(&mut self, k: usize) {
        self.clients[k].wire.fill(64 << 10);
        // One that never stops talking must not take the processor away from
        // everybody else, as we go before them.
        for _ in 0..64 {
            let Some(p) = self.clients[k].wire.next() else { return };
            match p {
                Packet::Message(m) => {
                    if !self.message(k, &m) {
                        self.clients[k].wire.closed = true;
                        return;
                    }
                }
                Packet::Sound { stream, offset, seek, data } => self.clients[k].sound(stream, offset, seek, &data),
            }
        }
        self.clients[k].rest = Some(Instant::now() + Duration::from_millis(5));
    }

    /// Clean up after clients that have left, or that do not read.
    fn farewells(&mut self) {
        let mut k = 0;
        while k < self.clients.len() {
            let c = &self.clients[k];
            if !c.wire.closed && c.wire.waiting() < 8 << 20 {
                k += 1;
                continue;
            }
            for s in c.playing.iter().map(|s| (about::SINK_INPUT, s.input)).chain(c.recording.iter().map(|r| (about::SOURCE_OUTPUT, r.output))).collect::<Vec<_>>() {
                self.tell(s.0 | about::REMOVE, s.1, Some(k));
            }
            let index = self.clients[k].index;
            self.tell(about::CLIENT | about::REMOVE, index, Some(k));
            self.clients.remove(k);
        }
        let clients = &self.clients;
        self.apps.retain(|a| clients.iter().any(|c| c.app == a.id));
    }

    /// Somebody wants to play or listen. Find out who that is.
    fn meet(&mut self, id: &str) {
        if self.apps.iter().any(|a| a.id == id) {
            return;
        }
        let alone = self.steward.is_none();
        self.apps.push(App { id: id.into(), key: alone.then(|| id.to_string()), met: Instant::now() });
        self.say(&FromSound::Who(id.into()));
    }

    /// The key of a running app, once it is known or known not to come.
    fn key(&self, id: &str) -> Option<String> {
        let a = self.apps.iter().find(|a| a.id == id)?;
        a.key.clone().or_else(|| (a.met.elapsed() > Duration::from_millis(500)).then(|| id.to_string()))
    }

    fn program(&self, key: &str) -> Program {
        self.saved.programs.get(key).cloned().unwrap_or_default()
    }

    fn set_program(&mut self, key: String, f: impl FnOnce(&mut Program)) {
        f(self.saved.programs.entry(key).or_default());
        self.save_soon();
    }

    // ---- the steward ----

    fn say(&mut self, m: &FromSound) {
        if let Some(s) = &mut self.steward {
            s.send(m);
        }
    }

    fn from_steward(&mut self) {
        let Some(s) = &mut self.steward else { return };
        s.flush();
        let messages = s.receive::<ToSound>();
        let mut files = std::mem::take(&mut s.brought);
        if s.closed {
            self.steward = None;
        }
        for m in messages {
            match m {
                ToSound::Look => self.look(),
                ToSound::Program { id, key, name } => {
                    if let Some(a) = self.apps.iter_mut().find(|a| a.id == id) {
                        a.key = Some(key.clone());
                        self.tell_at = Instant::now();
                    }
                    if self.program(&key).name != name {
                        self.set_program(key, |p| p.name = name);
                    }
                }
                ToSound::Ask(a) => self.asked(a),
                ToSound::Air(list) => self.air(list),
                ToSound::Line { id, what, mtu, wide, error } => {
                    let file = if error.is_none() { files.pop_front() } else { None };
                    self.line(&id, what, mtu, wide, file, error);
                }
                ToSound::AirVolume { id, volume } => self.turned(&id, volume),
            }
        }
    }

    // ---- through the air ----

    /// Who is connected now.
    fn air(&mut self, list: Vec<Air>) {
        self.airs.retain(|a| list.iter().any(|w| w.id == a.who.id));
        for who in list {
            match self.airs.iter_mut().find(|a| a.who.id == who.id) {
                Some(a) => a.who = who,
                None => {
                    self.next += 1;
                    let now = Instant::now();
                    self.airs.push(Aired { who, number: self.next, asked: Use::Nothing, since: now, line: None, again: now, volume: None });
                }
            }
        }
        self.look();
    }

    /// Ask for the way to be opened that is needed now, and for others to be
    /// closed. True if that changes something for us.
    fn tune(&mut self) -> bool {
        let now = Instant::now();
        let mut say = vec![];
        let mut changed = false;
        for a in &mut self.airs {
            let playing = self.in_use && self.out_key.as_deref() == Some(&*a.key());
            let mut want = match (self.air_mic == Some(a.number), playing) {
                (true, _) => Use::Call,
                (_, true) if a.who.music.is_some() => Use::Music,
                (_, true) if a.who.mic => Use::Call,
                _ => Use::Nothing,
            };
            if want == a.asked && want != Use::Nothing && a.line.is_none() && a.since.elapsed() > Duration::from_secs(12) {
                a.again = now + Duration::from_secs(2);
                self.trouble = Some("It is connected, but does not take any sound.".into());
                want = Use::Nothing;
            }
            if want == a.asked || want != Use::Nothing && a.again > now {
                continue;
            }
            (a.asked, a.since, a.line) = (want, now, None);
            say.push(FromSound::Line { id: a.who.id.clone(), what: want });
            if self.place.is_some_and(|p| p.air && p.device == a.number) {
                self.out = None;
                self.running = false;
                self.retry = now;
                changed = true;
            }
            if matches!(self.mic, Some(Device::Call(_))) {
                self.mic = None;
                changed = true;
            }
        }
        // how loud, for those that see to it themselves
        let v = of_127(self.volume());
        if let Some(k) = &self.out_key {
            for a in self.airs.iter_mut().filter(|a| a.key() == *k && a.who.own_volume && a.volume.is_some_and(|o| o != v)) {
                a.volume = Some(v);
                say.push(FromSound::AirVolume { id: a.who.id.clone(), volume: v });
            }
        }
        if !say.is_empty() {
            self.tell_at = now;
        }
        say.iter().for_each(|m| self.say(m));
        changed
    }

    /// The way is open, or it could not be opened.
    fn line(&mut self, id: &str, what: Use, mtu: usize, wide: bool, file: Option<std::os::fd::OwnedFd>, error: Option<String>) {
        let Some(a) = self.airs.iter_mut().find(|a| a.who.id == id && a.asked == what) else { return };
        let now = Instant::now();
        // a way that was open is over, so nobody may go on listening to it
        let (old, number) = (a.line.is_some(), a.number);
        let setup = a.who.music.as_ref().and_then(|m| candor_core::sbc::Setup::from_config(m));
        a.line = match (what, file, setup) {
            (Use::Music, Some(f), Some(s)) => Some(Line::Music(Rc::new(RefCell::new(air::Music::new(f, s, mtu, a.who.late))))),
            (Use::Call, Some(f), _) => Some(Line::Call(Rc::new(RefCell::new(air::Call::new(f, wide))))),
            _ => None,
        };
        if a.line.is_none() {
            // not again and again, as that keeps it from doing anything else
            (a.asked, a.again) = (Use::Nothing, now + Duration::from_secs(3));
            self.trouble = Some(error.unwrap_or("It is connected, but does not take any sound.".into()));
        } else {
            self.trouble = None;
        }
        if old && matches!(self.mic, Some(Device::Call(_))) {
            self.mic = None;
        }
        if old && self.place.is_some_and(|p| p.air && p.device == number) {
            self.out = None;
            self.running = false;
        }
        self.retry = now;
        self.tell_at = now;
    }

    /// Keep calls going, whether or not anybody plays or listens this moment.
    fn calls(&mut self) {
        let mut over = vec![];
        for a in &mut self.airs {
            if let Some(Line::Call(c)) = &a.line {
                if c.borrow_mut().pump().is_err() {
                    over.push(a.number);
                }
            }
        }
        over.into_iter().for_each(|n| self.hung_up(n));
    }

    /// The other end closed the way.
    fn hung_up(&mut self, number: u32) {
        let Some(a) = self.airs.iter_mut().find(|a| a.number == number) else { return };
        (a.line, a.asked, a.again) = (None, Use::Nothing, Instant::now() + Duration::from_secs(1));
        let m = FromSound::Line { id: a.who.id.clone(), what: Use::Nothing };
        if self.place.is_some_and(|p| p.air && p.device == number) {
            self.out = None;
            self.running = false;
            self.retry = Instant::now() + Duration::from_millis(200);
        }
        if matches!(self.mic, Some(Device::Call(_))) {
            self.mic = None;
        }
        self.say(&m);
    }

    /// Somebody turned the wheel on the headphones, or they have just said
    /// how loud they are.
    fn turned(&mut self, id: &str, v: u8) {
        let known = |s: &Server, k: &str| s.saved.ports.get(k).copied();
        let Some(i) = self.airs.iter().position(|a| a.who.id == id) else { return };
        let (key, first) = (self.airs[i].key(), self.airs[i].volume.is_none());
        let mut p = ((v as u32 * 100 + 63) / 127).min(100) as u8;
        let muted = known(self, &key).is_some_and(|k| k.1);
        if first {
            // As loud as last time. Somebody new should not get a fright.
            p = known(self, &key).map_or(p.min(40), |k| k.0);
            self.airs[i].volume = Some(v);
        } else {
            self.airs[i].volume = Some(of_127(p));
        }
        self.saved.ports.insert(key, (p, muted && first));
        self.save_soon();
        self.tell_at = Instant::now();
        self.tell(about::SINK | about::CHANGE, 0, None);
    }

    pub fn asked(&mut self, a: Ask) {
        let level = |v: u8| v.min(100);
        match a {
            Ask::Volume(v) => {
                self.set_port(true, |p| p.0 = level(v));
                if v > 0 {
                    self.set_port(true, |p| p.1 = false);
                }
                self.changed_by_hand();
            }
            Ask::Nudge(d) => {
                let v = (self.volume() as i32 + d as i32).clamp(0, 100) as u8;
                self.set_port(true, |p| *p = (v, p.1 && d < 0));
                self.changed_by_hand();
                if !self.muted() {
                    self.tick();
                }
            }
            Ask::Mute(on) => {
                self.set_port(true, |p| p.1 = on);
                self.changed_by_hand();
            }
            Ask::ToggleMute => {
                let on = !(self.muted() || self.hushed.is_some());
                self.asked(Ask::Mute(on));
            }
            Ask::MicVolume(v) => self.set_port(false, |p| p.0 = level(v)),
            Ask::MicMute(on) => self.set_port(false, |p| p.1 = on),
            Ask::ToggleMicMute => self.set_port(false, |p| p.1 = !p.1),
            Ask::Use(key) => {
                self.prefer(&key);
                self.hushed = None;
                self.choose();
            }
            Ask::ProgramVolume(key, v) => self.set_program(key, |p| p.volume = level(v)),
            Ask::ProgramMute(key, on) => self.set_program(key, |p| p.muted = on),
            Ask::Listen(key, yes) => self.set_program(key, |p| p.listen = Some(yes)),
            Ask::PlayAnyway => {
                self.hushed = None;
                self.quiet_speakers();
            }
            Ask::Test => {
                let rate = self.out.as_ref().map_or(48_000, |d| d.rate());
                self.voices = vec![Voice { pairs: test_sound(rate), at: 0 }];
            }
            Ask::Meters(on) => self.meters = on.then(Instant::now),
        }
        self.tell_at = Instant::now();
    }

    /// Whoever moves the volume wants to hear something again.
    fn changed_by_hand(&mut self) {
        if self.hushed.is_some() && !self.muted() {
            self.hushed = None;
            self.quiet_speakers();
        }
        self.tell(about::SINK | about::CHANGE, 0, None);
    }

    /// A short sound that says how loud it is now, unless something is
    /// playing that does.
    fn tick(&mut self) {
        let playing = self.clients.iter().flat_map(|c| &c.playing).any(|s| !s.corked && s.loud.is_some_and(|l| l.elapsed() < Duration::from_secs(1)));
        if !playing {
            let rate = self.out.as_ref().map_or(48_000, |d| d.rate());
            self.voices = vec![Voice { pairs: tone(rate, 880.0, 0.07, (0.25, 0.25)), at: 0 }];
        }
    }

    // ---- ports ----

    fn output(&self) -> Option<&Way> {
        let k = self.out_key.as_ref()?;
        self.outputs.iter().find(|w| w.port.key == *k)
    }

    fn input(&self) -> Option<&Way> {
        let k = self.in_key.as_ref()?;
        self.inputs.iter().find(|w| w.port.key == *k)
    }

    fn can_listen(&self) -> bool {
        self.input().is_some()
    }

    fn level(&self, way: Option<&Way>, usual: u8) -> (u8, bool) {
        way.and_then(|w| self.saved.ports.get(&w.port.key)).copied().unwrap_or((usual, false))
    }

    fn port(&self, out: bool) -> (u8, bool) {
        if !out {
            return self.level(self.input(), 50);
        }
        // what is worn on the head begins quietly
        let usual = self.output().map_or(50, |w| match w.port.kind {
            k if k.private() => 40,
            Kind::Speakers | Kind::Monitor => 60,
            _ => 50,
        });
        self.level(self.output(), usual)
    }

    fn volume(&self) -> u8 {
        self.port(true).0
    }

    fn muted(&self) -> bool {
        self.port(true).1
    }

    fn mic_volume(&self) -> u8 {
        self.port(false).0
    }

    fn mic_muted(&self) -> bool {
        self.port(false).1
    }

    fn set_port(&mut self, out: bool, f: impl FnOnce(&mut (u8, bool))) {
        let mut p = self.port(out);
        f(&mut p);
        // Without any hardware there is still something to turn.
        let key = if out { self.out_key.clone() } else { self.in_key.clone() }.unwrap_or("nowhere".into());
        self.saved.ports.insert(key, p);
        self.save_soon();
        if !out {
            self.tell(about::SOURCE | about::CHANGE, 0, None);
        }
    }

    fn save_soon(&mut self) {
        self.save_at.get_or_insert(Instant::now() + Duration::from_secs(2));
        self.tell_at = self.tell_at.min(Instant::now());
    }

    fn prefer(&mut self, key: &str) {
        self.saved.order.retain(|k| k != key);
        self.saved.order.insert(0, key.into());
        self.saved.order.truncate(50);
        self.save_soon();
    }

    /// See what sound hardware there is now.
    fn look(&mut self) {
        let numbers = cards::numbers();
        self.cards.retain(|c| {
            let there = numbers.contains(&c.number) && c.ctl.changes().is_some();
            if !there {
                eprintln!("card {} ({}) is gone", c.number, c.name);
            }
            there
        });
        for n in numbers {
            if !self.cards.iter().any(|c| c.number == n) {
                self.cards.extend(Card::open(n));
            }
        }
        // Of equals, the first is taken: what is built in, and not what
        // happened to be ready first.
        self.cards.sort_by_key(|c| c.number);
        self.cards.iter_mut().for_each(|c| c.reread());
        let airs = |out: bool| self.airs.iter().filter(move |a| if out { a.who.music.is_some() || a.who.mic } else { a.who.mic }).map(move |a| ("Bluetooth", vec![a.way(out)]));
        let outputs = cards::told_apart(self.cards.iter().map(|c| (c.name.as_str(), c.outputs())).chain(airs(true)));
        let inputs = cards::told_apart(self.cards.iter().map(|c| (c.name.as_str(), c.inputs())).chain(airs(false)));
        // Whoever plugs something in wants to use it, even if they chose
        // something else at some other time.
        if self.looked {
            let new = |old: &[Way], w: &Way| w.port.plugged == Some(true) && !old.iter().any(|o| o.port.key == w.port.key && o.port.plugged == Some(true));
            let mut wanted: Vec<String> = outputs.iter().filter(|w| new(&self.outputs, w) && (w.port.kind.private() || w.place.usb || w.place.air)).map(|w| w.port.key.clone()).collect();
            wanted.extend(inputs.iter().filter(|w| new(&self.inputs, w) && w.port.kind == Kind::Microphone && !w.place.air).map(|w| w.port.key.clone()));
            wanted.iter().for_each(|k| self.prefer(k));
        }
        self.looked |= !outputs.is_empty();
        (self.outputs, self.inputs) = (outputs, inputs);
        self.trouble = None;
        self.broken.clear();
        self.retry = Instant::now();
        self.choose();
    }

    /// Decide where sound goes and where it comes from.
    fn choose(&mut self) {
        let best = |ways: &[Way], order: &[String]| -> Option<String> {
            let works = |w: &&Way| w.port.problem.is_none() && w.port.plugged != Some(false) && !self.broken.iter().any(|b| b.0 == w.port.key);
            let wanted = order.iter().find_map(|k| ways.iter().filter(works).find(|w| w.port.key == *k));
            // the first of equals
            let first = |f: &dyn Fn(&&Way) -> bool| ways.iter().rev().filter(f).max_by_key(|w| w.rank);
            wanted.or_else(|| first(&works)).or_else(|| first(&|_| true)).map(|w| w.port.key.clone())
        };
        let (out, mic) = (best(&self.outputs, &self.saved.order), best(&self.inputs, &self.saved.order));
        if out != self.out_key {
            self.move_to(out);
        }
        if mic != self.in_key {
            let had = self.in_key.is_some();
            self.in_key = mic;
            self.mic = None;
            if let Some((w, s)) = self.input().and_then(|w| Some((w, w.select?))) {
                self.cards.iter().filter(|c| c.number == w.place.card).for_each(|c| c.select(s));
            }
            let event = match (had, self.in_key.is_some()) {
                (false, _) => about::NEW,
                (_, false) => about::REMOVE,
                _ => about::CHANGE,
            };
            self.tell(about::SOURCE | event, 0, None);
        }
        self.quiet_speakers();
        self.tell_at = Instant::now();
    }

    fn move_to(&mut self, key: Option<String>) {
        let was = self.told.as_ref().and_then(|s| s.output().cloned());
        // (the device itself may have stopped already: Bluetooth headphones hang up before they are gone)
        let playing = self.clients.iter().flat_map(|c| &c.playing).any(|s| !s.corked && s.loud.is_some_and(|l| l.elapsed() < Duration::from_secs(5)));
        self.out_key = key;
        let now = self.output().map(|w| w.port.clone());
        let here = |p: &Port| self.outputs.iter().any(|w| w.port.key == p.key && w.port.plugged != Some(false)) && !self.broken.iter().any(|b| b.0 == p.key);
        match (&was, &now) {
            // The whole bus was about to hear it. Playing may fail a moment before
            // it is known that the headphones are gone.
            (Some(was), Some(now)) if was.kind.private() && !now.kind.private() && playing && !here(was) => {
                let what = if was.air { format!("“{}” went away", was.name) } else { format!("{} came out", was.name) };
                self.hushed = Some(what.clone());
                self.gain = 0.0;
                if let Some(d) = &mut self.out {
                    d.stop();
                }
                self.running = false;
                let m = FromSound::Pulled { what, to: now.name.clone() };
                self.say(&m);
            }
            (_, Some(now)) if now.kind.private() => self.hushed = None,
            _ => {}
        }
        // Headphones and speakers of the same chip are the same device.
        if self.output().map(|w| w.place) != self.place || self.out.is_none() {
            self.out = None;
            self.running = false;
            self.floor = SOON;
        }
        self.tell(about::SINK | about::CHANGE, 0, None);
        self.tell(about::SERVER | about::CHANGE, 0, None);
    }

    /// The speakers inside a laptop are off for as long as nobody should hear
    /// them, so that not even a moment slips out when a plug is pulled.
    fn quiet_speakers(&self) {
        let Some(w) = self.output() else { return };
        let on = !w.port.kind.private() && self.hushed.is_none();
        self.cards.iter().filter(|c| c.number == w.place.card).for_each(|c| c.speakers(on));
    }

    // ---- playing ----

    /// Seconds until something that is written now can be heard.
    fn late(&self) -> f64 {
        self.out.as_ref().filter(|_| self.running).map_or(0.0, |d| d.delay() as f64 / d.rate() as f64)
    }

    /// The shape of sound that suits us best.
    fn shape(&self) -> Spec {
        Spec { format: Format::F32(End::Little), channels: 2, rate: self.out.as_ref().map_or(48_000, |d| d.rate()) }
    }

    /// Whether a client may play, which it may once we know its volume.
    fn admitted(&self) -> Vec<Option<(String, f32)>> {
        let volume = |key: String| {
            let p = self.program(&key);
            let v = if p.muted { 0.0 } else { strength(p.volume) };
            (key, v)
        };
        self.clients.iter().map(|c| if c.playing.is_empty() { None } else { self.key(&c.app).map(volume) }).collect()
    }

    /// Keep the device supplied. Returns when to come back.
    fn play(&mut self) -> Duration {
        let long = Duration::from_secs(3600);
        let now = Instant::now();
        let admitted = self.admitted();
        let pending = admitted.iter().zip(&self.clients).any(|(a, c)| a.is_none() && !c.playing.is_empty());
        let mut target = RELAXED;
        let mut rates = vec![];
        for (c, _) in self.clients.iter_mut().zip(&admitted).filter(|x| x.1.is_some()) {
            for s in &mut c.playing {
                if s.wants() {
                    // half of what the program keeps with us
                    target = target.min(s.queue.attr.target as f64 / s.spec.per_second() as f64 / 2.0);
                    rates.push(s.spec.rate);
                }
            }
        }
        let wanted = !rates.is_empty() || !self.voices.is_empty();
        self.in_use = wanted || self.out.is_some();
        target = target.max(self.floor);

        if wanted && !self.running {
            if self.retry > now {
                return self.retry - now;
            }
            // Playing at the rate of the source leaves nothing to convert.
            let rate = if !rates.is_empty() && rates.iter().all(|r| *r == 44_100) { 44_100 } else { 48_000 };
            if self.out.as_ref().is_some_and(|d| d.rate() != rate && d.rate() != rates.first().copied().unwrap_or(rate)) && self.asked_rate != rate {
                self.out = None;
            }
            if self.out.is_none() && !self.open(rate) {
                return match (&self.trouble, self.output().is_some_and(|w| w.place.air)) {
                    (Some(_), _) => Duration::from_secs(1),
                    // the way is being opened, and we wake up when it is
                    (_, true) => Duration::from_millis(200),
                    _ => Duration::ZERO,
                };
            }
            self.gain = self.wanted_gain();
        }
        if self.out.is_none() {
            return if pending { Duration::from_millis(50) } else { long };
        }
        let mut wait = long;
        if self.running {
            let d = self.out.as_mut().unwrap();
            let rate = d.rate() as f64;
            match d.queued() {
                Ok(q) if !wanted => {
                    // let it play to the end
                    wait = Duration::from_secs_f64(q as f64 / rate + 0.002);
                }
                Ok(_) => {}
                Err(e) if !wanted && e.raw_os_error() == Some(libc::EPIPE) => {
                    d.stop();
                    self.running = false;
                    self.idle = now;
                }
                Err(e) => self.stumbled(&e),
            }
        }
        if wanted && self.out.is_some() {
            let d = self.out.as_ref().unwrap();
            let rate = d.rate();
            let full = ((target * rate as f64) as usize).min(d.buffer());
            let queued = if self.running { d.queued().unwrap_or(0) } else { 0 };
            // Later than this, a gap could be heard.
            let edge = (self.floor / 4.0 * rate as f64) as usize;
            let mut again = full / 2;
            if queued <= full / 2 + 32 {
                // Take what there is. For the rest there is still time, and
                // we wake up when it arrives.
                let supply = self.clients.iter_mut().zip(&admitted).filter(|x| x.1.is_some()).flat_map(|x| &mut x.0.playing).filter_map(|s| s.supply(rate)).min();
                let n = supply.unwrap_or(usize::MAX).max(edge.saturating_sub(queued)).min(full - queued);
                if n > 0 {
                    self.write(n, &admitted);
                }
                if queued + n <= full / 2 {
                    again = edge;
                }
            }
            let left = self.out.as_ref().and_then(|d| d.queued().ok()).unwrap_or(0).saturating_sub(again);
            wait = Duration::from_secs_f64((left as f64 / rate as f64).max(0.001));
        }
        match self.out.as_mut().map(|d| d.pump()) {
            Some(Ok(w)) => wait = wait.min(w),
            Some(Err(e)) => self.stumbled(&e),
            None => {}
        }
        self.drained();
        if !self.running && !wanted {
            // the chip can go to sleep
            let quiet = self.idle.elapsed();
            if quiet > Duration::from_secs(5) {
                self.out = None;
            } else {
                wait = Duration::from_secs(5) - quiet + Duration::from_millis(1);
            }
        }
        for s in self.clients.iter().flat_map(|c| &c.playing) {
            if let Some((_, Some(at))) = s.drain {
                wait = wait.min(at.saturating_duration_since(now));
            }
        }
        if pending { wait.min(Duration::from_millis(20)) } else { wait }
    }

    fn open(&mut self, rate: u32) -> bool {
        let place = self.output().map(|w| w.place);
        let air = place.filter(|p| p.air).and_then(|p| self.airs.iter().find(|a| a.number == p.device));
        let opened = match (self.keep.as_ref().and_then(|k| k.try_clone().ok()), air.map(|a| a.line.clone())) {
            (Some(k), _) => Ok(Device::nowhere(rate, Some(k))),
            (_, Some(Some(l))) => {
                let mut d = match l {
                    Line::Music(m) => Device::Music(m),
                    Line::Call(c) => Device::Call(c),
                };
                d.stop();
                Ok(d)
            }
            (_, Some(None)) => {
                self.place = place;
                return false;
            }
            _ => Device::open(place, true, rate),
        };
        self.asked_rate = rate;
        self.place = place;
        match opened {
            Ok(d) => {
                if place.is_some_and(|p| p.usb || p.air) {
                    // several milliseconds at a time are under way on the wire
                    self.floor = self.floor.max(0.04);
                }
                self.out = Some(d);
                self.trouble = None;
                true
            }
            Err(e) => {
                let why = match e.raw_os_error() {
                    Some(libc::EBUSY) => "Something else is using it.".to_string(),
                    Some(libc::ENODEV | libc::ENXIO | libc::ENOENT) => "It has gone away.".into(),
                    Some(n) => format!("Its driver refuses to play (error {n})."),
                    None => e.to_string(),
                };
                eprintln!("{:?} cannot be played to: {e}", self.out_key);
                self.trouble = Some(why.clone());
                self.retry = Instant::now() + Duration::from_secs(2);
                // Better from somewhere else than not at all, unless it was
                // meant for one pair of ears.
                let was = self.out_key.clone();
                if let Some(w) = self.output().filter(|w| !w.port.kind.private() && e.raw_os_error() != Some(libc::EBUSY)) {
                    self.broken.push((w.port.key.clone(), why));
                    self.choose();
                    if self.out_key != was {
                        self.trouble = None;
                        self.retry = Instant::now();
                    }
                }
                self.tell_at = Instant::now();
                false
            }
        }
    }

    /// The device stopped: we were too late, or the PC was asleep, or it was
    /// pulled out.
    fn stumbled(&mut self, e: &std::io::Error) {
        self.running = false;
        if let Some(p) = self.place.filter(|p| p.air && !matches!(e.raw_os_error(), Some(libc::EPIPE))) {
            return self.hung_up(p.device);
        }
        let Some(d) = &mut self.out else { return };
        match e.raw_os_error() {
            Some(libc::EPIPE) => {
                // whatever kept us can happen again
                self.floor = (self.floor * 1.5).min(0.1);
                d.stop();
            }
            Some(libc::ESTRPIPE) => d.stop(),
            _ => {
                self.out = None;
                self.retry = Instant::now() + Duration::from_millis(500);
            }
        }
    }

    fn wanted_gain(&self) -> f32 {
        let theirs = || matches!(self.out, Some(Device::Music(_))) && self.airs.iter().any(|a| a.who.own_volume && a.volume.is_some() && Some(a.key()) == self.out_key);
        if self.muted() || self.hushed.is_some() {
            0.0
        } else if theirs() {
            1.0
        } else {
            strength(self.volume())
        }
    }

    /// Mix this many frames and hand them over.
    fn write(&mut self, n: usize, admitted: &[Option<(String, f32)>]) {
        let Some(d) = &mut self.out else { return };
        let rate = d.rate();
        let mut mix = std::mem::take(&mut self.mix);
        mix.clear();
        mix.resize(n * 2, 0.0);
        for (c, a) in self.clients.iter_mut().zip(admitted) {
            let Some((_, volume)) = a else { continue };
            for i in 0..c.playing.len() {
                let s = &mut c.playing[i];
                if !s.wants() {
                    // It ran dry before this, and now it matters.
                    if !s.corked && !s.dry {
                        s.dry = true;
                        let (index, read, drained) = (s.index, s.queue.read, s.drain.is_some());
                        if !drained {
                            let newer = c.version >= 23;
                            c.event(command::UNDERFLOW, index, |o| if newer { o.s64(read) } else { o });
                        }
                    }
                    continue;
                }
                let begins = s.dry;
                s.mix(rate, *volume, &mut mix);
                let index = s.index;
                if begins {
                    c.event(command::STARTED, index, |o| o);
                }
            }
            c.request();
        }
        let gain = self.wanted_gain();
        let mut out = vec![0.0; n * 2];
        stream::glide(self.gain, gain, rate, &mix, &mut out);
        self.gain = gain;
        for v in &mut self.voices {
            let end = (v.at + n * 2).min(v.pairs.len());
            // at no volume at all, that is what it should say
            for (d, s) in out.iter_mut().zip(&v.pairs[v.at..end]) {
                *d += s * gain;
            }
            v.at = end;
        }
        self.voices.retain(|v| v.at < v.pairs.len());
        let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
        // Several loud programs at once are more than there is room for. Turn
        // everything down for as long as that lasts, rather than rattle.
        let limit = if peak > 1.0 { 1.0 / peak } else { 1.0 };
        let limit = if limit < self.limit { limit } else { (self.limit + n as f32 / rate as f32 * 2.0).min(limit) };
        if limit < 1.0 || self.limit < 1.0 {
            let steps = 64.min(n);
            for (i, p) in out.chunks_exact_mut(2).enumerate() {
                let g = if i < steps { self.limit + (limit - self.limit) * i as f32 / steps as f32 } else { limit };
                p.iter_mut().for_each(|v| *v = (*v * g).clamp(-1.0, 1.0));
            }
        }
        self.limit = limit;
        self.peak = self.peak.max(peak.min(1.0));
        self.mix = mix;
        self.notice(admitted);
        let Some(d) = &mut self.out else { return };
        let done = d.write(&out).and_then(|_| if self.running { Ok(()) } else { d.start() });
        match done {
            Ok(()) => self.running = true,
            Err(e) => self.stumbled(&e),
        }
    }

    /// Tell those who wait for the end of their sound that it was heard.
    fn drained(&mut self) {
        let late = Duration::from_secs_f64(self.late());
        let (now, stopped) = (Instant::now(), !self.running);
        for c in &mut self.clients {
            for i in 0..c.playing.len() {
                let s = &mut c.playing[i];
                let Some((tag, at)) = s.drain else { continue };
                if s.queue.len() >= s.spec.frame() && !s.corked {
                    s.drain = Some((tag, None));
                    continue;
                }
                let at = at.unwrap_or(now + late);
                s.drain = Some((tag, Some(at)));
                if at <= now || stopped {
                    s.drain = None;
                    c.wire.send(Out::new(command::REPLY, tag));
                }
            }
        }
    }

    /// Remember who made a noise.
    fn notice(&mut self, admitted: &[Option<(String, f32)>]) {
        let audible = self.gain > 0.0005;
        for (c, a) in self.clients.iter().zip(admitted) {
            let Some((key, volume)) = a else { continue };
            for s in c.playing.iter().filter(|s| s.loud.is_some_and(|l| l.elapsed() < Duration::from_millis(400))) {
                let unheard = !audible || *volume < 0.0005;
                let title = prop(&s.props, "media.name").map(title);
                match self.noises.iter_mut().find(|n| n.0.key == *key && n.0.lasted.is_none()) {
                    Some((n, last)) => {
                        *last = Instant::now();
                        n.unheard &= unheard;
                        n.title = title.or(n.title.take());
                    }
                    None => {
                        let name = self.saved.programs.get(key).map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or(key.clone());
                        self.noises.insert(0, (Noise { key: key.clone(), name, title, began: clock::now(), lasted: None, unheard, muted: false }, Instant::now()));
                        self.noises.truncate(40);
                    }
                }
            }
        }
    }

    // ---- the microphone ----

    /// Hand out what the microphone hears. Returns when to come back.
    fn listen(&mut self) -> Duration {
        let active = |r: &stream::Recording| !r.corked;
        if !self.clients.iter().flat_map(|c| &c.recording).any(active) {
            // nobody listens, so it is off
            self.mic = None;
            self.air_mic = None;
            return Duration::from_secs(3600);
        }
        let muted = self.mic_muted();
        let may: Vec<bool> = self.clients.iter().map(|c| self.key(&c.app).is_some_and(|k| self.program(&k).listen == Some(true))).collect();
        let real = !muted && may.iter().zip(&self.clients).any(|(m, c)| *m && c.recording.iter().any(active)) && self.keep.is_none();
        let place = self.input().map(|w| w.place).filter(|_| real);
        self.air_mic = place.filter(|p| p.air).map(|p| p.device);
        // through the air it takes a moment to get there
        let line = self.air_mic.and_then(|n| self.airs.iter().find(|a| a.number == n)).and_then(|a| if let Some(Line::Call(c)) = &a.line { Some(c.clone()) } else { None });
        let real = real && (self.air_mic.is_none() || line.is_some());
        if self.mic.is_none() || real != self.mic_real {
            let opened = match line {
                Some(c) => Ok(Device::Call(c)),
                None => Device::open(place.filter(|_| real), false, 48_000),
            };
            self.mic = match opened {
                Ok(d) => Some(d),
                Err(e) => {
                    eprintln!("microphone: {e}");
                    Some(Device::nowhere(48_000, None))
                }
            };
            self.mic_real = real;
            if let Some(Err(e)) = self.mic.as_mut().filter(|m| !matches!(m, Device::Call(_))).map(|m| m.start()) {
                eprintln!("microphone: {e}");
            }
        }
        let Some(mic) = &mut self.mic else { return Duration::from_secs(1) };
        self.heard.clear();
        if let Err(e) = mic.read(&mut self.heard) {
            // asleep, too slow, or gone
            mic.stop();
            if !matches!(e.raw_os_error(), Some(libc::EPIPE | libc::ESTRPIPE)) || mic.start().is_err() {
                self.mic = None;
                return Duration::from_millis(200);
            }
        }
        let rate = self.mic.as_ref().map_or(48_000, |m| m.rate());
        // The middle of the slider is as the chip hears it.
        let gain = strength(self.port(false).0) * 8.0;
        let mut peak = 0f32;
        for v in &mut self.heard {
            *v = (*v * gain).clamp(-1.0, 1.0);
            peak = peak.max(v.abs());
        }
        self.mic_peak = self.mic_peak.max(peak);
        let mut soon = 0.1f64;
        for (c, may) in self.clients.iter_mut().zip(may) {
            for i in 0..c.recording.len() {
                let r = &mut c.recording[i];
                if r.corked {
                    continue;
                }
                r.hear(rate, &self.heard, !may || muted);
                soon = soon.min(r.piece as f64 / r.spec.per_second() as f64 / 2.0);
                let whole = r.ready.len() / r.piece as usize * r.piece as usize;
                if whole > 0 {
                    let data: Vec<u8> = r.ready.drain(..whole).collect();
                    let index = r.index;
                    r.sent += whole as i64;
                    // one that does not read loses it
                    if c.wire.waiting() < 1 << 20 {
                        c.wire.send_sound(index, &data);
                    }
                }
            }
        }
        Duration::from_secs_f64(soon.max(0.005))
    }

    // ---- what there is to say ----

    fn housekeeping(&mut self) -> Duration {
        let now = Instant::now();
        let mut wait = Duration::from_secs(3600);
        for n in &mut self.noises {
            if n.0.lasted.is_none() {
                let quiet = n.1.elapsed();
                // pauses between words do not end it
                if quiet > Duration::from_secs(4) {
                    n.0.lasted = Some(((clock::now() - n.0.began) as f32 - quiet.as_secs_f32()).max(0.5));
                    self.tell_at = now;
                } else {
                    wait = wait.min(Duration::from_millis(4050) - quiet);
                }
            }
        }
        if let Some(at) = self.save_at {
            if at <= now {
                self.save_at = None;
                let (file, data) = (self.file.clone(), serde_json::to_vec_pretty(&self.saved).unwrap_or_default());
                // the disk may take its time
                std::thread::spawn(move || settings::write_atomically(&file, &data));
            } else {
                wait = wait.min(at - now);
            }
        }
        if self.steward.is_none() {
            return wait;
        }
        if let Some(at) = self.meters {
            if at.elapsed() > Duration::from_millis(60) {
                self.meters = Some(now);
                let m = self.measure();
                self.say(&FromSound::Meters(m));
            }
            if self.running || self.mic.is_some() {
                wait = wait.min(Duration::from_millis(60));
            }
        }
        // who has something open, and what they do with it
        let doing: Vec<(usize, usize, usize)> = self.clients.iter().map(|c| (c.playing.len(), c.recording.len(), c.playing.iter().filter(|s| s.corked).count() + c.recording.iter().filter(|r| r.corked).count())).collect();
        if doing != self.doing {
            self.doing = doing;
            self.tell_at = now;
        }
        if self.tell_at <= now {
            let s = self.state();
            if self.told.as_ref() != Some(&s) {
                self.say(&FromSound::State(Box::new(s.clone())));
                self.told = Some(s);
            }
            // what changes by itself: who plays, and since when it is silent
            let any = self.clients.iter().any(|c| !c.playing.is_empty() || !c.recording.is_empty()) || self.told.as_ref().is_some_and(|t| !t.playing.is_empty() || !t.listening.is_empty());
            self.tell_at = now + if any { Duration::from_millis(500) } else { Duration::from_secs(3600) };
        }
        wait.min(self.tell_at.saturating_duration_since(now))
    }

    fn measure(&mut self) -> Meters {
        let mut programs: Vec<(String, f32)> = vec![];
        for k in 0..self.clients.len() {
            let peak = self.clients[k].playing.iter_mut().map(|s| std::mem::take(&mut s.peak)).fold(0f32, f32::max);
            if self.clients[k].playing.is_empty() {
                continue;
            }
            let Some(key) = self.key(&self.clients[k].app) else { continue };
            match programs.iter_mut().find(|p| p.0 == key) {
                Some(p) => p.1 = p.1.max(peak),
                None => programs.push((key, peak)),
            }
        }
        Meters { out: std::mem::take(&mut self.peak), mic: std::mem::take(&mut self.mic_peak), programs }
    }

    fn state(&self) -> Sound {
        let list = |ways: &[Way], used: &Option<String>| -> Vec<Port> { ways.iter().map(|w| Port { used: Some(&w.port.key) == used.as_ref(), ..w.port.clone() }).collect() };
        let mut outputs = list(&self.outputs, &self.out_key);
        for (key, why) in &self.broken {
            outputs.iter_mut().filter(|p| p.key == *key).for_each(|p| p.problem = Some(why.clone()));
        }
        if let (Some(t), Some(o)) = (&self.trouble, outputs.iter_mut().find(|p| p.used)) {
            o.problem = Some(t.clone());
        }
        let mut playing: Vec<Playing> = vec![];
        let mut listening: Vec<Listening> = vec![];
        for c in &self.clients {
            let Some(key) = self.key(&c.app) else { continue };
            let p = self.program(&key);
            let name = if p.name.is_empty() { prop(&c.props, "application.name").unwrap_or("A program").to_string() } else { p.name.clone() };
            for s in &c.playing {
                let quiet = s.loud.unwrap_or(s.began).elapsed().as_secs();
                let doing = match quiet {
                    _ if s.corked => Doing::Paused,
                    0..5 => Doing::Playing,
                    // in steps, so as not to be news every second
                    q => Doing::Silence([5, 10, 20, 30].into_iter().rev().find(|s| *s <= q.min(59)).filter(|_| q < 60).unwrap_or(q / 60 * 60) as u32),
                };
                let one = Playing {
                    id: c.app.clone(),
                    key: key.clone(),
                    name: name.clone(),
                    title: prop(&s.props, "media.name").map(title),
                    doing,
                    volume: p.volume,
                    muted: p.muted,
                    own: s.own_percent(),
                };
                match playing.iter_mut().find(|x| x.id == c.app) {
                    // of several, the one that is doing the most
                    Some(x) => {
                        if busy(&one.doing) > busy(&x.doing) {
                            *x = one;
                        }
                    }
                    None => playing.push(one),
                }
            }
            for r in c.recording.iter().filter(|r| !r.corked) {
                if !listening.iter().any(|l| l.id == c.app) {
                    listening.push(Listening { id: c.app.clone(), key: key.clone(), name: name.clone(), allowed: p.listen, since: r.since });
                }
            }
        }
        let weak = |a: &&Aired| if let Some(Line::Music(m)) = &a.line { m.borrow_mut().weak() } else { false };
        let phone = |a: &&Aired| a.asked == Use::Call && a.who.music.is_some() && self.out_key.as_deref() == Some(&*a.key());
        Sound {
            ready: true,
            weak: self.airs.iter().find(weak).map(|a| a.who.name.clone()),
            like_a_phone: self.airs.iter().find(phone).map(|a| a.who.name.clone()),
            outputs,
            inputs: list(&self.inputs, &self.in_key),
            volume: self.volume(),
            muted: self.muted(),
            hushed: self.hushed.clone(),
            mic_volume: self.mic_volume(),
            mic_muted: self.mic_muted(),
            playing,
            listening,
            trusted: self.saved.programs.iter().filter_map(|(k, p)| Some(Trusted { key: k.clone(), name: p.name.clone(), allowed: p.listen? })).collect(),
            noises: self.noises.iter().map(|n| Noise { muted: self.program(&n.0.key).muted, ..n.0.clone() }).collect(),
            no_driver: if self.outputs.is_empty() { cards::without_driver() } else { None },
        }
    }
}

/// Which of a program's streams stands for it.
fn busy(d: &Doing) -> u32 {
    match d {
        Doing::Playing => u32::MAX,
        Doing::Silence(s) => u32::MAX - 1 - s,
        Doing::Paused => 0,
    }
}

/// What a program says it plays, short enough to show.
fn title(t: &str) -> String {
    let t: String = t.chars().filter(|c| !c.is_control()).take(100).collect();
    t.trim().to_string()
}

fn tone(rate: u32, hz: f32, seconds: f32, (l, r): (f32, f32)) -> Vec<f32> {
    let n = (rate as f32 * seconds) as usize;
    let mut v = Vec::with_capacity(n * 2);
    for i in 0..n {
        let t = i as f32 / rate as f32;
        // begin softly, ring out
        let shape = (t / 0.004).min(1.0) * (1.0 - i as f32 / n as f32).powi(2);
        let s = (std::f32::consts::TAU * hz * t).sin() * shape;
        v.extend([s * l, s * r]);
    }
    v
}

/// Left, then right, then both.
fn test_sound(rate: u32) -> Vec<f32> {
    let mut v = tone(rate, 440.0, 0.7, (0.5, 0.0));
    v.extend(tone(rate, 554.4, 0.7, (0.0, 0.5)));
    v.extend(tone(rate, 659.3, 0.9, (0.5, 0.5)));
    v
}
