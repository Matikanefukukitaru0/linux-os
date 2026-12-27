//! Bluetooth: has BlueZ's service do the talking, and only runs it while there
//! is something to talk to. A PC that nothing is paired with pays nothing.
//!
//! BlueZ's programs only speak to each other over a message bus. Here nobody
//! else is on it, so there is none: the steward plays the bus and everyone on
//! it. As with Wi-Fi, the service reads what strangers send through the air,
//! and so has a user of its own with just the rights it needs.
//!
//! Sound does not come through here. The steward asks for the way to the
//! headphones to be opened and hands it to the sound server.

use crate::headset::{self, Headset, News, Opening};
use crate::sys::{self, names, read};
use crate::{wifi, Bell, Done};
use candor_core::bluetooth::{self as bt, *};
use candor_core::dbus::{Message, Peer, Value, What};
use candor_core::sbc;
use candor_core::settings;
use candor_core::sound::{self, Air, ToSound, Use};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const SAVED: &str = "/data/bluetooth.json";
/// Where BlueZ keeps the keys to everything that is paired.
const KEYS: &str = "/data/lib/bluetooth";
const LOG: &str = "/run/log/bluetooth.log";
const FOLDER: &str = "/run/bluetooth";
const ITS_USER: u32 = 902;
const CAP_NET_BIND_SERVICE: u32 = 10;

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const TRANSPORT: &str = "org.bluez.MediaTransport1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// What we are called, where BlueZ wants something of us.
const AGENT: &str = "/candor/agent";
const MUSIC: &str = "/candor/music";
const HANDSFREE: &str = "/candor/handsfree";
const HEADSET: &str = "/candor/headset";

/// Services, by the first part of their number.
const PLAYS_MUSIC: &str = "0000110b";
const OLD_HEADSET: &str = "00001108";
const HANDS_FREE: &str = "0000111e";
/// Keyboards and mice, of the older and the newer kind.
const TYPES: [&str; 2] = ["00001124", "00001812"];
const REST: &str = "-0000-1000-8000-00805f9b34fb";

/// How long connecting may take before we say that it does not work.
const PATIENCE: Duration = Duration::from_secs(40);

pub enum Ask {
    /// Hardware came or went.
    Look,
    Ended(i32),
    User(bt::Ask),
    /// From the sound server.
    Line { id: String, what: Use },
    Volume { id: String, volume: u8 },
    /// The sound server was started again and knows nothing.
    Again,
}

pub struct Service {
    tx: mpsc::Sender<Ask>,
    fd: i32,
}

impl Service {
    pub fn start(bell: Bell) -> Service {
        let (tx, rx) = mpsc::channel();
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        std::thread::spawn(move || {
            let saved = std::fs::read(SAVED).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            Worker {
                bell,
                saved,
                view: Default::default(),
                sent: Default::default(),
                there: false,
                bluez: None,
                crashes: 0,
                restart: None,
                things: BTreeMap::new(),
                waiting: HashMap::new(),
                registered: HashSet::new(),
                asked: false,
                seen: vec![],
                watched: None,
                linger: None,
                settled: None,
                forgotten: HashSet::new(),
                attempt: None,
                leaving: None,
                question: None,
                failed: None,
                headsets: vec![],
                batteries: HashMap::new(),
                lines: HashMap::new(),
                closing: HashSet::new(),
                opening: None,
                airs: vec![],
                volumes: HashMap::new(),
            }
            .run(rx, fd)
        });
        Service { tx, fd }
    }

    pub fn ask(&self, a: Ask) {
        let _ = self.tx.send(a);
        unsafe { libc::write(self.fd, 1u64.to_ne_bytes().as_ptr().cast(), 8) };
    }
}

#[derive(Serialize, Deserialize, Default, PartialEq, Clone)]
struct Saved {
    #[serde(default)]
    off: bool,
    /// To show them while the service is not running, and to know that it
    /// has to.
    #[serde(default)]
    devices: Vec<Known>,
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
struct Known {
    id: String,
    name: String,
    kind: Kind,
}

/// BlueZ's service, from being started to its end.
struct Bluez {
    pid: i32,
    since: Instant,
    door: UnixListener,
    peer: Option<Peer>,
    introduced: bool,
}

/// What an answer that is still to come belongs to.
enum Waiting {
    Things,
    Pair(String),
    Connect(String),
    /// The way for music to this device.
    Way(String),
    Closed(String),
    Nothing(&'static str),
}

struct Attempt {
    id: String,
    since: Instant,
    /// They knew each other before.
    paired: bool,
    pairing: bool,
    /// There was a code to compare or to type.
    asked: bool,
}

struct Worker {
    bell: Bell,
    saved: Saved,
    view: Bluetooth,
    sent: Bluetooth,
    /// The PC has something that does Bluetooth.
    there: bool,
    bluez: Option<Bluez>,
    crashes: u32,
    restart: Option<Instant>,
    /// All that BlueZ says there is: path, interface, property.
    things: BTreeMap<String, BTreeMap<String, BTreeMap<String, Value>>>,
    waiting: HashMap<u32, Waiting>,
    /// Adapters that know what music we can send.
    registered: HashSet<String>,
    /// Whether it lets new devices in is being changed.
    asked: bool,
    /// In which order devices were found, so that the list does not jump, and
    /// when they were last heard of. Nobody listens during an attempt.
    seen: Vec<(String, Instant, u8)>,
    /// Someone has the list in front of them, until then at most.
    watched: Option<Instant>,
    /// When to stop the service if nobody needs it.
    linger: Option<Instant>,
    /// When the service has had enough time to tell of all devices it knows.
    settled: Option<Instant>,
    /// Those that do not belong to this PC any more, which BlueZ still has to learn.
    forgotten: HashSet<String>,
    attempt: Option<Attempt>,
    leaving: Option<(String, Instant)>,
    question: Option<(Question, Option<Message>)>,
    failed: Option<Failed>,
    headsets: Vec<Headset>,
    batteries: HashMap<String, u8>,
    /// What the sound server wants of each device.
    lines: HashMap<String, Use>,
    closing: HashSet<String>,
    opening: Option<Opening>,
    /// As the sound server knows them.
    airs: Vec<Air>,
    volumes: HashMap<String, u8>,
}

type Properties = BTreeMap<String, Value>;

/// The devices that belong to this PC, after a look at those that BlueZ has.
/// One that is missing there still belongs to it: when an adapter goes, be it
/// only for the moment in which the PC wakes up, its devices go one by one
/// before it does, and they are to come back with it.
fn still_known(before: &[Known], now: &[Device], forgotten: &HashSet<String>) -> Vec<Known> {
    let mut v = before.to_vec();
    v.retain(|k| now.iter().all(|d| d.id != k.id || d.paired));
    for d in now.iter().filter(|d| d.paired && !forgotten.contains(&d.id)) {
        let new = Known { id: d.id.clone(), name: d.name.clone(), kind: d.kind };
        match v.iter_mut().find(|k| k.id == d.id) {
            Some(k) => *k = new,
            None => v.push(new),
        }
    }
    v
}

fn properties(v: &Value) -> Properties {
    v.pairs().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Ask>, fd: i32) {
        loop {
            let now = Instant::now();
            let slow = self.attempt.as_ref().filter(|_| self.question.is_none()).map(|a| a.since + PATIENCE);
            let late = self.bluez.as_ref().filter(|_| self.view.radio == Radio::Starting).map(|_| now + Duration::from_secs(1));
            let opening = self.opening.as_ref().map(|o| o.since + Duration::from_secs(8));
            let leaving = self.leaving.as_ref().map(|l| l.1 + Duration::from_secs(8));
            let wait = [self.watched, self.linger, self.restart, self.settled, slow, late, opening, leaving]
                .into_iter()
                .flatten()
                .min()
                .map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(now));
            let out = |w: bool| if w { libc::POLLOUT } else { 0 };
            let door = self.bluez.as_ref().filter(|b| b.peer.is_none()).map_or(-1, |b| b.door.as_raw_fd());
            let peer = self.bluez.as_ref().and_then(|b| b.peer.as_ref()).map_or((-1, 0), |p| (p.fd(), libc::POLLIN | out(p.wants_write())));
            let mut fds = vec![(fd, libc::POLLIN), (door, libc::POLLIN), peer, (self.opening.as_ref().map_or(-1, |o| o.fd.as_raw_fd()), libc::POLLOUT)];
            fds.extend(self.headsets.iter().map(|h| (h.fd(), libc::POLLIN | out(h.wants_write()))));
            let ready = sys::poll(&fds, wait);
            sys::drain(fd);
            loop {
                match rx.try_recv() {
                    Ok(a) => self.hear(a),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            if ready[3] != 0 {
                self.opened();
            }
            self.telephones();
            self.letters();
            self.clockwork();
            self.picture();
        }
    }

    fn hear(&mut self, a: Ask) {
        match a {
            Ask::Look => self.hardware(),
            Ask::Ended(pid) => {
                if self.bluez.as_ref().is_some_and(|b| b.pid == pid) {
                    let lasted = self.bluez.as_ref().map_or(Duration::ZERO, |b| b.since.elapsed());
                    self.forget_everything();
                    self.crashes = if lasted > Duration::from_secs(60) { 1 } else { self.crashes + 1 };
                    note(&format!("BlueZ's service ended after {} s", lasted.as_secs()));
                    self.restart = Some(Instant::now() + Duration::from_secs(1 << self.crashes.min(6)));
                }
            }
            Ask::User(a) => self.user(a),
            Ask::Line { id, what } => self.line(id, what),
            Ask::Volume { id, volume } => {
                if let Some(p) = self.transport(&id) {
                    self.volumes.insert(p.clone(), volume);
                    self.set(&p, TRANSPORT, "Volume", Value::U16(volume as u16));
                }
            }
            Ask::Again => {
                self.airs.clear();
                self.volumes.clear();
                for id in self.lines.drain().map(|l| l.0).collect::<Vec<_>>() {
                    self.line(id, Use::Nothing);
                }
                self.lines.clear();
            }
        }
    }

    fn user(&mut self, a: bt::Ask) {
        match a {
            bt::Ask::Watch(on) => {
                self.watched = on.then(|| Instant::now() + Duration::from_secs(300));
                if !on {
                    // read, or no longer of interest
                    self.failed = None;
                    self.seen.clear();
                }
                self.hardware();
                self.search();
            }
            bt::Ask::Switch(on) => {
                self.saved.off = !on;
                self.save();
                self.hardware();
            }
            bt::Ask::Connect(id) => self.connect(id),
            bt::Ask::Disconnect(id) => {
                self.failed = None;
                let Some(p) = self.path(&id) else { return };
                if let Some(a) = self.attempt.take_if(|a| a.id == id) {
                    self.drop_question();
                    if a.pairing {
                        self.call(&p, DEVICE, "CancelPairing", vec![], Waiting::Nothing("CancelPairing"));
                    }
                }
                self.leaving = Some((id, Instant::now()));
                self.call(&p, DEVICE, "Disconnect", vec![], Waiting::Nothing("Disconnect"));
                self.search();
            }
            bt::Ask::Forget(id) => {
                self.failed.take_if(|f| f.id == id);
                self.attempt.take_if(|a| a.id == id);
                self.remove(&id);
            }
            bt::Ask::Answer(yes) => {
                let Some((q, m)) = self.question.take() else { return };
                if let Some(m) = m {
                    let r = if yes && !matches!(q, Question::Code { .. }) { m.reply(vec![]) } else { m.error("org.bluez.Error.Rejected", "They said no") };
                    self.post(r);
                } else if !yes {
                    // it is the other side that waits for something
                    self.user(bt::Ask::Disconnect(q.id().to_string()));
                }
            }
            bt::Ask::Code(code) => {
                let Some((Question::Code { .. }, Some(m))) = self.question.take() else { return };
                let r = match (m.member.as_str(), code.trim().parse::<u32>()) {
                    ("RequestPinCode", _) if (1..=16).contains(&code.trim().len()) => m.reply(vec![Value::str(code.trim())]),
                    ("RequestPasskey", Ok(n)) if n < 1_000_000 => m.reply(vec![Value::U32(n)]),
                    _ => m.error("org.bluez.Error.Rejected", "That is no code"),
                };
                self.post(r);
            }
        }
    }

    fn clockwork(&mut self) {
        let now = Instant::now();
        let due = |t: &mut Option<Instant>| t.is_some_and(|x| x <= now) && t.take().is_some();
        if due(&mut self.watched) {
            self.search();
            self.hardware();
        }
        if due(&mut self.restart) | due(&mut self.linger) {
            self.hardware();
        }
        if due(&mut self.settled) && self.view.radio == Radio::On {
            // by now BlueZ has told of all that it knows
            let all = self.saved.devices.len();
            let known = self.saved.devices.iter().filter(|d| self.path(&d.id).is_some()).cloned().collect();
            self.saved.devices = known;
            if self.saved.devices.len() < all {
                self.save();
            }
        }
        self.leaving.take_if(|l| l.1.elapsed() > Duration::from_secs(8));
        if self.opening.as_ref().is_some_and(|o| o.since.elapsed() > Duration::from_secs(8)) {
            let id = self.opening.take().unwrap().id;
            self.no_line(&id, Use::Call);
        }
        if self.question.is_none() && self.attempt.as_ref().is_some_and(|a| a.since.elapsed() >= PATIENCE) {
            let a = self.attempt.take().unwrap();
            if let Some(p) = self.path(&a.id) {
                if a.pairing {
                    self.call(&p, DEVICE, "CancelPairing", vec![], Waiting::Nothing("CancelPairing"));
                }
                self.call(&p, DEVICE, "Disconnect", vec![], Waiting::Nothing("Disconnect"));
            }
            self.did_not_work(&a, if a.pairing { Trouble::TooSlow } else { Trouble::Silent });
        }
    }

    // ---- the service ----

    fn hardware(&mut self) {
        self.there = names("/sys/class/bluetooth").iter().any(|n| n.starts_with("hci") && !n.contains(':'));
        let blocked = switched("hard");
        let needed = !self.saved.devices.is_empty() || self.watched.is_some() || self.attempt.is_some();
        let radio = match () {
            _ if !self.there => Radio::None,
            _ if blocked => Radio::Blocked,
            _ if self.saved.off => Radio::Off,
            _ if self.crashes > 4 => Radio::Unusable("The part of Candor that looks after Bluetooth keeps stopping. Shutting the PC down completely and switching it on again sometimes helps.".into()),
            _ => Radio::On,
        };
        if radio != Radio::On {
            self.stop();
            self.view.radio = radio.clone();
            if radio == Radio::Off {
                soft_block(true);
            }
            // a switch does not tell us, so look again
            self.restart = (radio == Radio::Blocked).then(|| Instant::now() + Duration::from_secs(3));
            self.linger = None;
            return;
        }
        soft_block(false);
        if needed {
            self.linger = None;
            if self.bluez.is_none() && self.restart.is_none() {
                self.view.radio = Radio::Starting;
                self.bluez = launch();
                self.settled = Some(Instant::now() + Duration::from_secs(20));
                if self.bluez.is_none() {
                    self.restart = Some(Instant::now() + Duration::from_secs(5));
                }
            }
        } else if self.bluez.is_some() {
            // whoever closed the list may be about to open it again
            match self.linger {
                None => self.linger = Some(Instant::now() + Duration::from_secs(60)),
                Some(t) if t <= Instant::now() + Duration::from_millis(5) => self.stop(),
                _ => {}
            }
        } else {
            self.view.radio = Radio::On;
        }
    }

    fn stop(&mut self) {
        if let Some(b) = &self.bluez {
            unsafe { libc::kill(b.pid, libc::SIGTERM) };
        }
        self.forget_everything();
        self.linger = None;
    }

    fn forget_everything(&mut self) {
        self.bluez = None;
        self.things.clear();
        self.waiting.clear();
        self.registered.clear();
        self.asked = false;
        self.seen.clear();
        self.headsets.clear();
        self.batteries.clear();
        self.closing.clear();
        self.forgotten.clear();
        self.lines.clear();
        self.volumes.clear();
        (self.attempt, self.question, self.opening, self.leaving, self.settled) = (None, None, None, None, None);
        self.view.radio = if self.there { Radio::On } else { Radio::None };
    }

    fn post(&mut self, m: Message) -> u32 {
        self.bluez.as_mut().and_then(|b| b.peer.as_mut()).map_or(0, |p| p.send(m))
    }

    fn call(&mut self, path: &str, interface: &str, member: &str, body: Vec<Value>, then: Waiting) {
        let n = self.post(Message::call(BLUEZ, path, interface, member, body));
        if n > 0 {
            self.waiting.insert(n, then);
        }
    }

    fn set(&mut self, path: &str, interface: &str, what: &'static str, to: Value) {
        let body = vec![Value::str(interface), Value::str(what), Value::Variant(Box::new(to))];
        self.call(path, PROPERTIES, "Set", body, Waiting::Nothing(what));
    }

    fn get(&self, path: &str, interface: &str, what: &str) -> Option<&Value> {
        self.things.get(path)?.get(interface)?.get(what)
    }

    fn truth(&self, path: &str, interface: &str, what: &str) -> bool {
        self.get(path, interface, what).and_then(Value::truth).unwrap_or(false)
    }

    /// Everything that BlueZ sent.
    fn letters(&mut self) {
        let Some(b) = &mut self.bluez else { return };
        if b.peer.is_none() {
            if let Ok((s, _)) = b.door.accept() {
                b.peer = Peer::new(s).ok();
            }
        }
        let Some(p) = &mut b.peer else { return };
        p.flush();
        let news = p.receive();
        if p.closed {
            b.peer = None; // it is ending
            return;
        }
        if p.named && !b.introduced {
            b.introduced = true;
            self.call("/", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", vec![], Waiting::Things);
            self.call("/org/bluez", "org.bluez.AgentManager1", "RegisterAgent", vec![Value::path(AGENT), Value::str("KeyboardDisplay")], Waiting::Nothing("RegisterAgent"));
            self.call("/org/bluez", "org.bluez.AgentManager1", "RequestDefaultAgent", vec![Value::path(AGENT)], Waiting::Nothing("RequestDefaultAgent"));
            // the telephone's side of calls. 32: with good sound
            for (path, number, version, features) in [(HANDSFREE, "0000111f", 0x107, 32), (HEADSET, "00001112", 0x102, 0)] {
                let how = Value::settings([("Name", Value::str("Candor")), ("Version", Value::U16(version)), ("Features", Value::U16(features))]);
                let body = vec![Value::path(path), Value::str(format!("{number}{REST}")), how];
                self.call("/org/bluez", "org.bluez.ProfileManager1", "RegisterProfile", body, Waiting::Nothing("RegisterProfile"));
            }
        }
        for m in news {
            match m.what {
                What::Call => self.asked(m),
                What::Signal => self.signal(&m),
                What::Reply | What::Error => {
                    if let Some(w) = self.waiting.remove(&m.answers) {
                        self.answer(w, m);
                    }
                }
            }
        }
        self.settle_adapter();
    }

    fn signal(&mut self, m: &Message) {
        let Some(v) = m.arg(1) else { return };
        match m.member.as_str() {
            // it came back by itself, and the keys of both no longer fit
            "Disconnected" if m.interface == DEVICE && m.text(0) == "org.bluez.Reason.Authentication" => {
                let id = self.get(&m.path, DEVICE, "Address").and_then(Value::text).unwrap_or_default().to_string();
                if self.attempt.is_none() && self.truth(&m.path, DEVICE, "Paired") {
                    let a = Attempt { id, since: Instant::now(), paired: true, pairing: false, asked: false };
                    self.did_not_work(&a, Trouble::Forgotten);
                }
            }
            "InterfacesAdded" => {
                let new = v.pairs().map(|(i, p)| (i.to_string(), properties(p)));
                self.things.entry(m.text(0).into()).or_default().extend(new);
            }
            "InterfacesRemoved" => {
                let path = m.text(0).to_string();
                if let Some(t) = self.things.get_mut(&path) {
                    v.list().iter().filter_map(Value::text).for_each(|i| drop(t.remove(i)));
                    if t.is_empty() {
                        self.things.remove(&path);
                    }
                }
                if !self.things.contains_key(&path) {
                    self.registered.remove(&path);
                    self.volumes.remove(&path);
                }
            }
            "PropertiesChanged" => {
                let Some(p) = self.things.get_mut(&m.path).and_then(|t| t.get_mut(m.text(0))) else { return };
                p.extend(properties(v));
                m.arg(2).iter().flat_map(|v| v.list()).filter_map(Value::text).for_each(|gone| drop(p.remove(gone)));
            }
            _ => {}
        }
    }

    fn answer(&mut self, w: Waiting, mut m: Message) {
        let error = (m.what == What::Error).then(|| (m.member.clone(), m.text(0).to_string()));
        if let Some((name, text)) = &error {
            let what = match &w {
                Waiting::Things => "GetManagedObjects",
                Waiting::Pair(_) => "Pair",
                Waiting::Connect(_) => "Connect",
                Waiting::Way(_) => "Acquire",
                Waiting::Closed(_) => "Release",
                Waiting::Nothing(n) => n,
            };
            note(&format!("{what}: {name}: {text}"));
        }
        match w {
            Waiting::Things => {
                for (path, t) in m.arg(0).iter().flat_map(|v| v.pairs()) {
                    self.things.insert(path.into(), t.pairs().map(|(i, p)| (i.to_string(), properties(p))).collect());
                }
            }
            Waiting::Pair(id) => {
                if self.attempt.as_ref().is_none_or(|a| a.id != id) {
                    return;
                }
                match error {
                    Some((name, text)) if !name.ends_with("AlreadyExists") => {
                        let a = self.attempt.take().unwrap();
                        self.did_not_work(&a, Trouble::from_error(&name, &text, false));
                    }
                    _ => {
                        let Some(p) = self.path(&id) else { return };
                        self.attempt.as_mut().unwrap().pairing = false;
                        // from now on it may come back by itself
                        self.set(&p, DEVICE, "Trusted", Value::Bool(true));
                        self.call(&p, DEVICE, "Connect", vec![], Waiting::Connect(id));
                    }
                }
                self.drop_question();
            }
            Waiting::Connect(id) => {
                let Some(a) = self.attempt.take_if(|a| a.id == id) else { return };
                let path = self.path(&id).unwrap_or_default();
                let services: Vec<String> = self.get(&path, DEVICE, "UUIDs").iter().flat_map(|v| v.list()).filter_map(|v| Some(v.text()?.to_string())).collect();
                let useful = services.iter().any(|s| [PLAYS_MUSIC, OLD_HEADSET, HANDS_FREE].iter().chain(&TYPES).any(|k| s.starts_with(k)));
                let why = match error {
                    _ if !services.is_empty() && !useful => Some(Trouble::Useless),
                    // a part of it works, which is better than nothing
                    Some(_) if self.truth(&path, DEVICE, "Connected") && a.paired => None,
                    Some((name, text)) => Some(Trouble::from_error(&name, &text, true)),
                    None => None,
                };
                if let Some(why) = why {
                    self.did_not_work(&a, why);
                    if why == Trouble::Useless && !a.paired {
                        self.remove(&id);
                    }
                }
                self.search();
            }
            Waiting::Way(id) => {
                let fd = if error.is_none() && !m.fds.is_empty() { Some(m.fds.remove(0)) } else { None };
                match fd {
                    // no longer wanted, and dropping it closes it
                    Some(_) if self.lines.get(&id) != Some(&Use::Music) => {
                        if let Some(p) = self.transport(&id) {
                            self.closing.insert(id.clone());
                            self.call(&p, TRANSPORT, "Release", vec![], Waiting::Closed(id));
                        }
                    }
                    Some(fd) => {
                        let mtu = m.arg(2).and_then(Value::number).unwrap_or(672) as usize;
                        self.sound(ToSound::Line { id, what: Use::Music, mtu, wide: false, error: None }, Some(fd));
                    }
                    None => self.no_line(&id, Use::Music),
                }
            }
            Waiting::Closed(id) => {
                self.closing.remove(&id);
                if let Some(w) = self.lines.get(&id).copied().filter(|w| *w != Use::Nothing) {
                    self.line(id, w);
                }
            }
            Waiting::Nothing(n) => self.asked &= n != "Pairable",
        }
    }

    /// BlueZ wants something of us.
    fn asked(&mut self, m: Message) {
        let id = self.get(m.text(0), DEVICE, "Address").and_then(Value::text).unwrap_or("").to_string();
        // whether a person has just said that they want this
        let ours = self.attempt.as_ref().is_some_and(|a| a.id == id);
        let friend = self.truth(m.text(0), DEVICE, "Paired");
        let no = |m: &Message| m.error("org.bluez.Error.Rejected", "Nobody here asked for that");
        let number = |n: usize| m.arg(n).and_then(Value::number).unwrap_or(0);
        let six = |n: i64| format!("{n:06}");
        let mut question = None;
        let r = match (m.path.as_str(), m.member.as_str()) {
            (AGENT, "RequestConfirmation") if ours || self.watched.is_some() => {
                question = Some(Question::Same { id, code: six(number(1)) });
                None
            }
            (AGENT, "RequestAuthorization") if ours => Some(m.reply(vec![])),
            (AGENT, "RequestAuthorization") if self.watched.is_some() => {
                question = Some(Question::Allow { id });
                None
            }
            (AGENT, "RequestPinCode" | "RequestPasskey") if ours => {
                question = Some(Question::Code { id });
                None
            }
            (AGENT, "DisplayPinCode") if ours => {
                self.question = Some((Question::Type { id, code: m.text(1).into(), typed: 0 }, None));
                Some(m.reply(vec![]))
            }
            (AGENT, "DisplayPasskey") if ours => {
                self.question = Some((Question::Type { id, code: six(number(1)), typed: number(2) as u8 }, None));
                Some(m.reply(vec![]))
            }
            (AGENT, "AuthorizeService") if ours || friend => Some(m.reply(vec![])),
            (AGENT, "Cancel" | "Release") => {
                self.question = None;
                Some(m.reply(vec![]))
            }
            (MUSIC, "SelectConfiguration") => Some(match m.arg(0).and_then(|v| sbc::Setup::choose(&v.blob())) {
                Some(c) => m.reply(vec![Value::bytes(&c)]),
                None => m.error("org.bluez.Error.InvalidArguments", "Nothing in common"),
            }),
            (MUSIC, _) => Some(m.reply(vec![])),
            (HANDSFREE | HEADSET, "NewConnection") if !m.fds.is_empty() => {
                let old = m.path == HEADSET;
                let better = self.get(m.text(0), DEVICE, "UUIDs").is_some_and(|v| v.list().iter().filter_map(Value::text).any(|s| s.starts_with(HANDS_FREE)));
                if old && better {
                    Some(no(&m)) // the same again, only worse
                } else {
                    let mut m = m;
                    self.headsets.retain(|h| h.id != id);
                    self.headsets.push(Headset::new(id, m.fds.remove(0), old));
                    self.post(m.reply(vec![]));
                    return;
                }
            }
            (HANDSFREE | HEADSET, "RequestDisconnection") => {
                self.headsets.retain(|h| h.id != id);
                Some(m.reply(vec![]))
            }
            (HANDSFREE | HEADSET, _) => Some(m.reply(vec![])),
            (AGENT, _) => Some(no(&m)),
            _ => Some(m.error("org.freedesktop.DBus.Error.UnknownObject", "Not here")),
        };
        match r {
            Some(r) => {
                if !m.no_reply {
                    self.post(r);
                }
            }
            None => self.question = question.map(|q| (q, Some(m))),
        }
    }

    // ---- the adapter ----

    /// The one in use. One that was plugged in was plugged in for a reason,
    /// and comes last.
    fn adapter(&self) -> Option<String> {
        self.things.iter().filter(|t| t.1.contains_key(ADAPTER)).map(|t| t.0).max_by_key(|p| (p.len(), p.as_str())).cloned()
    }

    fn settle_adapter(&mut self) {
        let Some(a) = self.adapter() else { return };
        let others: Vec<String> = self.things.iter().filter(|(p, t)| t.contains_key(ADAPTER) && **p != a).map(|t| t.0.clone()).collect();
        for o in others {
            if self.truth(&o, ADAPTER, "Powered") {
                self.set(&o, ADAPTER, "Powered", Value::Bool(false));
            }
        }
        if self.registered.insert(a.clone()) {
            if !self.truth(&a, ADAPTER, "Powered") {
                self.set(&a, ADAPTER, "Powered", Value::Bool(true));
            }
            let how = Value::settings([
                ("UUID", Value::str(format!("0000110a{REST}"))),
                ("Codec", Value::Byte(0)),
                ("Capabilities", Value::bytes(&sbc::ABILITIES)),
            ]);
            self.call(&a, "org.bluez.Media1", "RegisterEndpoint", vec![Value::path(MUSIC), how], Waiting::Nothing("RegisterEndpoint"));
        }
        if self.view.radio == Radio::Starting && self.truth(&a, ADAPTER, "Powered") {
            self.view.radio = Radio::On;
            self.crashes = 0;
            self.search();
        }
        // new devices only get in while somebody is looking
        let open = self.watched.is_some() || self.attempt.is_some();
        if self.view.radio == Radio::On && !self.asked && self.truth(&a, ADAPTER, "Pairable") != open {
            self.asked = true;
            self.set(&a, ADAPTER, "Pairable", Value::Bool(open));
        }
    }

    /// Listen for devices around, or no longer.
    fn search(&mut self) {
        let Some(a) = self.adapter().filter(|a| self.truth(a, ADAPTER, "Powered")) else { return };
        let on = self.watched.is_some() && self.attempt.is_none();
        if on == self.truth(&a, ADAPTER, "Discovering") {
            return;
        }
        if on {
            let how = Value::settings([("Transport", Value::str("auto")), ("DuplicateData", Value::Bool(false))]);
            self.call(&a, ADAPTER, "SetDiscoveryFilter", vec![how], Waiting::Nothing("SetDiscoveryFilter"));
            self.call(&a, ADAPTER, "StartDiscovery", vec![], Waiting::Nothing("StartDiscovery"));
        } else {
            self.call(&a, ADAPTER, "StopDiscovery", vec![], Waiting::Nothing("StopDiscovery"));
        }
    }

    // ---- devices ----

    fn path(&self, id: &str) -> Option<String> {
        let a = self.adapter()?;
        let p = format!("{a}/dev_{}", id.replace(':', "_"));
        self.things.get(&p)?.contains_key(DEVICE).then_some(p)
    }

    fn device(&self, path: &str, d: &Properties) -> Option<Device> {
        let text = |k: &str| d.get(k).and_then(Value::text);
        let truth = |k: &str| d.get(k).and_then(Value::truth).unwrap_or(false);
        let id = text("Address")?.to_string();
        let name = text("Name").map(|n| n.trim().to_string());
        let paired = truth("Paired") || truth("Bonded");
        let ours = self.attempt.as_ref().filter(|a| a.id == id);
        let last = self.seen.iter().find(|s| s.0 == id).filter(|s| self.attempt.is_some() || s.1.elapsed() < Duration::from_secs(25));
        let bars = d.get("RSSI").and_then(Value::number).map(bt::bars).or(last.map(|s| s.2));
        if !paired && ours.is_none() && (bars.is_none() || self.watched.is_none() || !worth_showing(name.as_deref(), &id)) {
            return None;
        }
        let name = name.filter(|n| !n.is_empty()).or(text("Alias").map(String::from)).unwrap_or(id.clone());
        let mut kind = Kind::from_icon(text("Icon").unwrap_or(""), &name);
        if kind == Kind::Other && d.get("UUIDs").is_some_and(|v| v.list().iter().filter_map(Value::text).any(|s| s.starts_with(PLAYS_MUSIC))) {
            kind = Kind::Headphones;
        }
        let told = self.things.get(path).and_then(|t| t.get("org.bluez.Battery1")?.get("Percentage")?.number());
        let kernel = || read(&format!("/sys/class/power_supply/hid-{}-battery/capacity", id.to_lowercase())).parse().ok();
        let connected = truth("Connected") && ours.is_none_or(|a| a.paired) && paired;
        Some(Device {
            busy: match ours {
                Some(a) if a.pairing => Some(Busy::Pairing),
                Some(_) => Some(Busy::Connecting),
                None => self.leaving.as_ref().filter(|l| l.0 == id && connected).map(|_| Busy::Leaving),
            },
            battery: told.map(|n| n as u8).or_else(|| self.batteries.get(&id).copied()).or_else(kernel).filter(|_| connected),
            bars: bars.unwrap_or(0),
            connected,
            paired,
            kind,
            name,
            id,
        })
    }

    fn connect(&mut self, id: String) {
        // it may be known from last time, and the service still be starting
        let Some(p) = self.path(&id) else { return };
        if self.attempt.is_some() {
            return;
        }
        self.failed = None;
        self.forgotten.remove(&id);
        let paired = self.truth(&p, DEVICE, "Paired");
        self.attempt = Some(Attempt { id: id.clone(), since: Instant::now(), paired, pairing: !paired, asked: false });
        self.search();
        if paired {
            self.call(&p, DEVICE, "Connect", vec![], Waiting::Connect(id));
        } else {
            self.call(&p, DEVICE, "Pair", vec![], Waiting::Pair(id));
        }
    }

    fn did_not_work(&mut self, a: &Attempt, why: Trouble) {
        // nobody can type a code wrong that was not asked for
        let why = if why == Trouble::WrongCode && !a.asked { Trouble::NoKeys } else { why };
        let d = self.path(&a.id).and_then(|p| Some((p.clone(), self.things.get(&p)?.get(DEVICE)?.clone())));
        let known = self.saved.devices.iter().find(|d| d.id == a.id).map(|d| (d.name.clone(), d.kind));
        let shown = self.view.device(&a.id).map(|d| (d.name.clone(), d.kind));
        let (name, kind) = d.and_then(|(p, d)| self.device(&p, &d)).map(|d| (d.name, d.kind)).or(known).or(shown).unwrap_or((a.id.clone(), Kind::Other));
        self.failed = Some(Failed { id: a.id.clone(), name, kind, why, paired: a.paired });
        self.drop_question();
        self.search();
    }

    fn drop_question(&mut self) {
        if let Some((_, Some(m))) = self.question.take() {
            self.post(m.error("org.bluez.Error.Canceled", "Too late"));
        }
    }

    fn remove(&mut self, id: &str) {
        if self.saved.devices.iter().any(|d| d.id == id) {
            self.saved.devices.retain(|d| d.id != id);
            self.save();
        }
        if let (Some(a), Some(p)) = (self.adapter(), self.path(id)) {
            self.forgotten.insert(id.to_string());
            self.call(&a, ADAPTER, "RemoveDevice", vec![Value::path(p)], Waiting::Nothing("RemoveDevice"));
        }
    }

    // ---- sound ----

    /// The way for music to a device, as BlueZ calls it.
    fn transport(&self, id: &str) -> Option<String> {
        let start = format!("{}/", self.path(id)?);
        self.things.range(start.clone()..).take_while(|t| t.0.starts_with(&start)).find(|t| t.1.contains_key(TRANSPORT)).map(|t| t.0.clone())
    }

    fn sound(&mut self, m: ToSound, fd: Option<OwnedFd>) {
        self.bell.ring(Done::Sound(Box::new(m), fd));
    }

    fn no_line(&mut self, id: &str, what: Use) {
        self.lines.remove(id);
        if let Some(h) = self.headsets.iter_mut().find(|h| h.id == id) {
            h.end();
        }
        let error = match what {
            Use::Call => "It is connected, but its microphone does not answer. Switching it off and on again often helps.",
            _ => "It is connected, but does not take any sound. Switching it off and on again often helps.",
        };
        self.sound(ToSound::Line { id: id.into(), what, mtu: 0, wide: false, error: Some(error.into()) }, None);
    }

    /// Open the way for sound that is asked for, and close the other. Only
    /// one of them can be open.
    fn line(&mut self, id: String, what: Use) {
        self.lines.insert(id.clone(), what);
        if self.closing.contains(&id) {
            return; // carries on when that is done
        }
        if what != Use::Call {
            self.opening.take_if(|o| o.id == id);
            if let Some(h) = self.headsets.iter_mut().find(|h| h.id == id) {
                h.end();
            }
        }
        let transport = self.transport(&id);
        let playing = transport.as_ref().is_some_and(|p| self.get(p, TRANSPORT, "State").and_then(Value::text) == Some("active"));
        match (what, transport) {
            (Use::Music, Some(p)) => self.call(&p, TRANSPORT, "Acquire", vec![], Waiting::Way(id)),
            (Use::Nothing | Use::Call, Some(p)) if playing => {
                self.closing.insert(id.clone());
                self.call(&p, TRANSPORT, "Release", vec![], Waiting::Closed(id));
            }
            (Use::Call, _) => match self.headsets.iter_mut().find(|h| h.id == id && h.ready).map(|h| h.begin(false)) {
                Some(Some(News::Open { wide })) => self.open(&id, wide),
                Some(_) => {}
                None => self.no_line(&id, what),
            },
            (Use::Music, None) => self.no_line(&id, what),
            (Use::Nothing, _) => {}
        }
    }

    fn open(&mut self, id: &str, wide: bool) {
        if self.lines.get(id) != Some(&Use::Call) {
            return;
        }
        let from = self.adapter().and_then(|a| Some(self.get(&a, ADAPTER, "Address")?.text()?.to_string())).unwrap_or_default();
        match headset::open(&from, id, wide) {
            Ok(o) => self.opening = Some(o),
            Err(e) => self.not_open(id, wide, &e),
        }
    }

    fn opened(&mut self) {
        let Some(o) = self.opening.take() else { return };
        match o.result() {
            Ok(()) => self.sound(ToSound::Line { id: o.id, what: Use::Call, mtu: 0, wide: o.wide, error: None }, Some(o.fd)),
            Err(e) => self.not_open(&o.id, o.wide, &e),
        }
    }

    fn not_open(&mut self, id: &str, wide: bool, e: &std::io::Error) {
        note(&format!("the way for a call ({}) could not be opened: {e}", if wide { "good sound" } else { "plain" }));
        match self.headsets.iter_mut().find(|h| h.id == id) {
            // not every Bluetooth chip can do that
            Some(h) if wide => drop(h.begin(true)),
            _ => self.no_line(id, Use::Call),
        }
    }

    fn telephones(&mut self) {
        let mut news = vec![];
        for h in &mut self.headsets {
            h.flush();
            news.extend(h.receive().into_iter().map(|n| (h.id.clone(), n)));
        }
        self.headsets.retain(|h| !h.closed);
        for (id, n) in news {
            match n {
                News::Battery(p) => drop(self.batteries.insert(id, p)),
                News::Volume(volume) => {
                    // those that play music say it in a better way
                    if self.transport(&id).is_none() {
                        self.sound(ToSound::AirVolume { id, volume }, None);
                    }
                }
                News::Open { wide } => self.open(&id, wide),
            }
        }
    }

    fn air(&self) -> Vec<Air> {
        let mut v = vec![];
        for d in self.view.devices.iter().filter(|d| d.connected) {
            let t = self.transport(&d.id);
            let get = |k: &str| self.get(t.as_ref()?, TRANSPORT, k);
            let music = get("Configuration").map(|v| v.blob());
            let mic = self.headsets.iter().any(|h| h.id == d.id && h.ready);
            if music.is_none() && !mic {
                continue;
            }
            v.push(Air {
                id: d.id.clone(),
                name: d.name.clone(),
                kind: match d.kind {
                    Kind::Speaker => sound::Kind::Speakers,
                    Kind::Headset => sound::Kind::Headset,
                    _ => sound::Kind::Headphones,
                },
                own_volume: get("Volume").is_some(),
                // in tenths, and most do not say
                late: get("Delay").and_then(Value::number).filter(|d| *d > 0).map_or(150, |d| d as u32 / 10),
                music,
                mic,
            });
        }
        v
    }

    // ---- what there is to say ----

    fn picture(&mut self) {
        if let Some(a) = self.attempt.as_mut().filter(|_| self.question.is_some()) {
            a.asked = true;
        }
        // a chip that never shows up
        let slow = self.view.radio == Radio::Starting && self.bluez.as_ref().is_some_and(|b| b.since.elapsed() > Duration::from_secs(15));
        if slow {
            self.view.radio = Radio::Unusable(match wifi::missing_file(true) {
                Some(f) => format!("The Bluetooth in this PC needs a file that Candor does not have ({f}). A small USB Bluetooth adapter works instead."),
                None => "The Bluetooth in this PC was found, but it did not start. Shutting the PC down completely and switching it on again sometimes helps.".into(),
            });
        }
        if let Radio::Unusable(_) = self.view.radio {
            if self.adapter().is_some_and(|a| self.truth(&a, ADAPTER, "Powered")) {
                self.view.radio = Radio::On; // late, but there
            }
        }

        let start = self.adapter().map(|a| format!("{a}/dev_"));
        let mut list: Vec<Device> = match &start {
            Some(s) => self.things.range(s.clone()..).take_while(|t| t.0.starts_with(s)).filter_map(|(p, t)| self.device(p, t.get(DEVICE)?)).collect(),
            None => vec![],
        };
        for d in &list {
            let near = self.path(&d.id).is_some_and(|p| self.get(&p, DEVICE, "RSSI").is_some());
            match self.seen.iter_mut().find(|s| s.0 == d.id) {
                Some(s) if near => (s.1, s.2) = (Instant::now(), d.bars),
                Some(_) => {}
                None => self.seen.push((d.id.clone(), Instant::now(), d.bars)),
            }
        }
        if self.leaving.as_ref().is_some_and(|l| !list.iter().any(|d| d.id == l.0 && d.connected)) {
            self.leaving = None;
        }
        if start.is_some() && self.view.radio == Radio::On {
            let gone = std::mem::take(&mut self.forgotten);
            self.forgotten = gone.into_iter().filter(|id| self.path(id).is_some()).collect();
            let known = still_known(&self.saved.devices, &list, &self.forgotten);
            if known != self.saved.devices {
                self.saved.devices = known;
                self.save();
            }
        } else {
            // as it was when they were last heard of
            list = self.saved.devices.iter().map(|k| Device { id: k.id.clone(), name: k.name.clone(), kind: k.kind, paired: true, ..Default::default() }).collect();
        }
        let place = |d: &Device| self.seen.iter().position(|s| s.0 == d.id).unwrap_or(usize::MAX);
        // what can be used comes before what cannot
        let rank = |d: &Device| match d.kind {
            k if d.paired => (!d.connected as u8, !k.sounds() as u8),
            Kind::Other => (3, 0),
            k => (2, k.refusal().is_some() as u8),
        };
        list.sort_by_key(|d| (rank(d), if d.paired { usize::MAX } else { place(d) }, d.name.to_lowercase()));
        self.view.devices = list;
        self.view.looking = self.adapter().is_some_and(|a| self.truth(&a, ADAPTER, "Discovering"));
        self.view.question = self.question.as_ref().map(|q| q.0.clone());
        self.view.failed = self.failed.clone();
        if self.view != self.sent {
            self.sent = self.view.clone();
            self.bell.ring(Done::Bluetooth(Box::new(self.view.clone())));
        }

        let airs = self.air();
        if airs != self.airs {
            for a in &self.airs {
                if !airs.iter().any(|n| n.id == a.id) {
                    self.lines.remove(&a.id);
                    self.closing.remove(&a.id);
                }
            }
            self.airs = airs.clone();
            self.sound(ToSound::Air(airs), None);
        }
        for id in self.airs.iter().filter(|a| a.own_volume).map(|a| a.id.clone()).collect::<Vec<_>>() {
            let Some(t) = self.transport(&id) else { continue };
            let Some(v) = self.get(&t, TRANSPORT, "Volume").and_then(Value::number).map(|v| v.min(127) as u8) else { continue };
            if self.volumes.insert(t, v) != Some(v) {
                self.sound(ToSound::AirVolume { id, volume: v }, None);
            }
        }
        if std::fs::metadata(LOG).is_ok_and(|m| m.len() > 256 << 10) {
            let _ = std::fs::File::options().write(true).open(LOG).and_then(|f| f.set_len(0));
        }
    }

    fn save(&self) {
        let _ = settings::write_atomically(SAVED.as_ref(), &serde_json::to_vec_pretty(&self.saved).unwrap_or_default());
    }
}

fn note(s: &str) {
    if let Ok(mut f) = std::fs::File::options().append(true).create(true).open(LOG) {
        let _ = writeln!(f, "candor: {s}");
    }
}

fn switched(what: &str) -> bool {
    names("/sys/class/rfkill").iter().map(|n| format!("/sys/class/rfkill/{n}")).any(|p| read(&format!("{p}/type")) == "bluetooth" && read(&format!("{p}/{what}")) == "1")
}

fn soft_block(on: bool) {
    for n in names("/sys/class/rfkill") {
        let p = format!("/sys/class/rfkill/{n}");
        if read(&format!("{p}/type")) == "bluetooth" && read(&format!("{p}/soft")) != (on as u8).to_string() {
            sys::set(&format!("{p}/soft"), if on { "1" } else { "0" });
        }
    }
}

/// What headphones and their apps call this PC.
fn pc_name() -> String {
    let n = read("/sys/class/dmi/id/product_name");
    // what makers leave in when they forget to fill it in
    let empty = ["o.e.m", "system product", "to be filled", "default", "not ", "invalid", "standard pc", "unknown", "none"];
    if n.is_empty() || n.len() > 60 || empty.iter().any(|e| n.to_lowercase().contains(e)) { "Candor PC".into() } else { format!("Candor ({n})") }
}

fn launch() -> Option<Bluez> {
    sys::modprobe(&["bluetooth", "rfcomm", "uhid", "uinput", "algif_hash", "algif_skcipher"]);
    for d in ["/dev/uhid", "/dev/uinput"] {
        sys::chown(d, ITS_USER);
        sys::chmod(d, 0o600);
    }
    let _ = std::fs::remove_dir_all(FOLDER);
    let _ = std::fs::create_dir_all("/data/lib"); // everyone may pass through here
    for f in [FOLDER, KEYS] {
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(f);
        sys::chown(f, ITS_USER);
    }
    let laptop = names("/sys/class/power_supply").iter().any(|n| n.starts_with("BAT"));
    let settings = format!("{FOLDER}/main.conf");
    let text = format!(
        "[General]\nName = {}\nClass = {}\nJustWorksRepairing = never\nTemporaryTimeout = 120\n[Policy]\nAutoEnable = true\n",
        pc_name(),
        if laptop { "0x00010c" } else { "0x000104" }
    );
    std::fs::write(&settings, text).ok()?;
    let bus = format!("{FOLDER}/bus");
    let door = UnixListener::bind(&bus).ok()?;
    door.set_nonblocking(true).ok()?;
    sys::chown(&bus, ITS_USER);

    let log = || std::fs::File::options().append(true).create(true).open(LOG).map_or(Stdio::null(), Stdio::from);
    let mut c = Command::new("/sbin/bluetoothd");
    c.args(["-n", "-f", &settings, "-P", "hostname,neard,fastpair,hfp"]).current_dir("/");
    c.env_clear().env("DBUS_SYSTEM_BUS_ADDRESS", format!("unix:path={bus}"));
    c.stdin(Stdio::null()).stdout(log()).stderr(log()).process_group(0);
    unsafe { c.pre_exec(|| sys::become_with(ITS_USER, &[sys::CAP_NET_ADMIN, CAP_NET_BIND_SERVICE])) };
    match c.spawn() {
        Ok(p) => Some(Bluez { pid: p.id() as i32, since: Instant::now(), door, peer: None, introduced: false }),
        Err(e) => {
            note(&format!("BlueZ's service could not be started: {e}"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_that_are_only_missing_stay_paired() {
        let k = |id: &str| Known { id: id.into(), name: format!("Thing {id}"), kind: Kind::Mouse };
        let d = |id: &str, paired| Device { id: id.into(), name: format!("Thing {id}"), kind: Kind::Mouse, paired, ..Default::default() };
        let ids = |v: Vec<Known>| v.into_iter().map(|k| k.id).collect::<Vec<_>>().join(" ");
        // the adapter goes, and takes one after the other along
        let none = HashSet::new();
        assert_eq!(ids(still_known(&[k("a"), k("b")], &[d("b", true)], &none)), "a b");
        assert_eq!(ids(still_known(&[k("a"), k("b")], &[], &none)), "a b");
        // a new one, a stranger, and one that is no longer paired
        assert_eq!(ids(still_known(&[k("a")], &[d("c", true), d("x", false), d("a", true)], &none)), "a c");
        assert_eq!(ids(still_known(&[k("a"), k("b")], &[d("a", false), d("b", true)], &none)), "b");
        // somebody has just said that it is not theirs any more
        assert_eq!(ids(still_known(&[k("a")], &[d("a", true), d("b", true)], &HashSet::from(["b".to_string()]))), "a");
        // it calls itself something else now
        let renamed = Device { name: "Mine".into(), ..d("a", true) };
        assert_eq!(still_known(&[k("a")], &[renamed], &none)[0].name, "Mine");
    }
}
