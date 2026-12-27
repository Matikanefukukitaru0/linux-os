//! Wi-Fi: loads the card's driver, keeps the saved networks, and has
//! wpa_supplicant do the talking.
//!
//! All of it happens on one thread of its own, because cards, drivers and
//! routers take their time. The main loop asks (`Ask`) and gets the whole
//! picture back (`Done::Wifi`) whenever it changes.
//!
//! wpa_supplicant reads what strangers send through the air, so it runs as a
//! user of its own that owns nothing, with just the rights to run a network
//! card.

use crate::sys::{self, names, read};
use crate::{Bell, Done};
use candor_core::net::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Networks and their passwords. Only root can read it.
pub const SAVED: &str = "/data/wifi.json";
const LOG: &str = "/run/log/wifi.log";
/// wpa_supplicant's own user, and where it listens.
const ITS_USER: u32 = 900;
const ITS_DIR: &str = "/run/wifi";
const OUR_DIR: &str = "/run/wifi-steward";

pub enum Ask {
    /// Hardware came or went.
    Look,
    Ended(i32),
    User(WifiAsk),
}

pub struct Wifi {
    tx: mpsc::Sender<Ask>,
    fd: i32,
}

impl Wifi {
    pub fn start(bell: Bell) -> Wifi {
        let (tx, rx) = mpsc::channel();
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        std::thread::spawn(move || {
            let saved = std::fs::read(SAVED).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            Worker {
                bell,
                saved,
                view: Default::default(),
                sent: Default::default(),
                tried: HashSet::new(),
                loaded: Instant::now(),
                card: None,
                supplicant: None,
                numbers: vec![],
                attempt: None,
                watched: None,
                next_scan: None,
                thorough: false,
                next_look: None,
                restart: None,
            }
            .run(rx, fd)
        });
        Wifi { tx, fd }
    }

    pub fn ask(&self, a: Ask) {
        let _ = self.tx.send(a);
        unsafe { libc::write(self.fd, 1u64.to_ne_bytes().as_ptr().cast(), 8) };
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    #[serde(default)]
    off: bool,
    /// The last one joined comes first.
    #[serde(default)]
    networks: Vec<Known>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Known {
    id: String,
    lock: Lock,
    password: Option<String>,
    /// It does not announce itself, so it has to be called by name.
    #[serde(default)]
    hidden: bool,
}

/// The user chose a network, and it is not decided yet whether that works.
struct Attempt {
    network: Known,
    since: Instant,
    missed: u32,
}

struct Supplicant {
    pid: i32,
    commands: UnixDatagram,
    events: UnixDatagram,
}

struct Worker {
    bell: Bell,
    saved: Saved,
    view: candor_core::net::Wifi,
    sent: candor_core::net::Wifi,
    /// Devices whose drivers were looked for.
    tried: HashSet<String>,
    loaded: Instant,
    /// The network interface in use.
    card: Option<String>,
    supplicant: Option<Supplicant>,
    /// wpa_supplicant's numbers for the networks it knows.
    numbers: Vec<(u32, String)>,
    attempt: Option<Attempt>,
    /// Someone has the list of networks in front of them, until then at most.
    watched: Option<Instant>,
    next_scan: Option<Instant>,
    /// Looked everywhere since the list was opened.
    thorough: bool,
    next_look: Option<Instant>,
    restart: Option<Instant>,
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Ask>, fd: i32) {
        loop {
            let now = Instant::now();
            let wait = [self.next_scan, self.next_look, self.restart, self.watched, self.attempt.as_ref().map(|a| a.since + PATIENCE)]
                .into_iter()
                .flatten()
                .min()
                .map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(now));
            let events = self.supplicant.as_ref().map_or(-1, |s| s.events.as_raw_fd());
            sys::poll(&[(fd, libc::POLLIN), (events, libc::POLLIN)], wait);
            sys::drain(fd);
            loop {
                match rx.try_recv() {
                    Ok(a) => self.hear(a),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            self.events();
            self.clockwork();
            if self.view != self.sent {
                self.sent = self.view.clone();
                self.bell.ring(Done::Wifi(Box::new(self.view.clone())));
            }
        }
    }

    fn hear(&mut self, a: Ask) {
        match a {
            Ask::Look => self.hardware(),
            Ask::Ended(pid) => {
                if self.supplicant.as_ref().is_some_and(|s| s.pid == pid) {
                    self.supplicant = None;
                    self.view.join = Join::Idle;
                    self.restart = Some(Instant::now() + Duration::from_secs(2));
                }
            }
            Ask::User(WifiAsk::Watch(on)) => {
                self.watched = on.then(|| Instant::now() + Duration::from_secs(300));
                self.next_scan = self.watched.map(|_| Instant::now());
                self.thorough = false;
                // read, or no longer of interest
                self.view.failed.take_if(|f| !on && !f.saved);
                if on && self.view.spots.is_empty() {
                    self.say("ABORT_SCAN");
                }
            }
            Ask::User(WifiAsk::Switch(on)) => {
                self.saved.off = !on;
                self.save();
                self.hardware();
            }
            Ask::User(WifiAsk::Join { id, password, hidden }) => self.join(id, password, hidden),
            Ask::User(WifiAsk::Leave) => {
                self.attempt = None;
                self.say("DISCONNECT");
                self.view.join = Join::Idle;
            }
            Ask::User(WifiAsk::Forget(id)) => {
                self.saved.networks.retain(|k| k.id != id);
                self.save();
                self.drop_network(&id);
                self.view.failed.take_if(|f| f.id == id);
                self.attempt = None;
                self.view.join = Join::Idle;
                self.list();
                self.next_look = Some(Instant::now());
            }
        }
    }

    fn clockwork(&mut self) {
        let now = Instant::now();
        let due = |t: &mut Option<Instant>| t.is_some_and(|x| x <= now) && t.take().is_some();
        due(&mut self.watched);
        if due(&mut self.restart) {
            self.hardware();
        }
        if due(&mut self.next_scan) {
            // Listening on every channel takes several seconds, so start with
            // those that nearly everyone uses.
            let quick = !self.thorough;
            let busy = self.say(if quick { "SCAN freq=2412-2472,5180-5240,5745-5825" } else { "SCAN" }) == "FAIL-BUSY";
            self.thorough |= !busy;
            self.next_scan = match self.watched {
                _ if busy => Some(now + Duration::from_secs(1)),
                _ if quick => Some(now + Duration::from_secs(3)),
                w => w.map(|_| now + Duration::from_secs(12)),
            };
        }
        if due(&mut self.next_look) {
            self.link();
        }
        if self.attempt.as_ref().is_some_and(|a| now >= a.since + PATIENCE) {
            let far = self.attempt.as_ref().is_some_and(|a| a.missed > 0);
            self.failed(if far { Trouble::OutOfRange } else { Trouble::NoAnswer });
        }
    }

    // ---- the card ----

    fn hardware(&mut self) {
        self.load_drivers();
        let card = card();
        if card != self.card || self.saved.off {
            self.stop();
            self.card = card;
        }
        let switched_off = |what: &str| {
            names("/sys/class/rfkill").iter().map(|n| format!("/sys/class/rfkill/{n}")).any(|p| read(&format!("{p}/type")) == "wlan" && read(&format!("{p}/{what}")) == "1")
        };
        let radio = match &self.card {
            None => match unusable(self.loaded.elapsed() > Duration::from_secs(10)) {
                Some(Some(why)) => Radio::Unusable(why),
                // a driver has it and may still be waking it up
                Some(None) => Radio::Starting,
                None => Radio::NoCard,
            },
            Some(_) if switched_off("hard") => Radio::Blocked,
            Some(_) if self.saved.off => Radio::Off,
            Some(_) => Radio::On,
        };
        if radio == Radio::On && self.supplicant.is_none() {
            soft_block(false);
            if !self.start() {
                self.view.radio = Radio::Starting;
                self.restart = Some(Instant::now() + Duration::from_secs(3));
                return;
            }
        } else if radio != Radio::On {
            self.stop();
            if radio == Radio::Off {
                soft_block(true);
            }
            // neither a slow card nor a switch tells us, so look again
            if matches!(radio, Radio::Starting | Radio::Blocked) {
                self.restart = Some(Instant::now() + Duration::from_secs(3));
            }
        }
        self.view.radio = radio;
    }

    /// Everything but Wi-Fi, Bluetooth and sound is part of the kernel, so a
    /// device without a driver is one of those or something we have nothing for.
    fn load_drivers(&mut self) {
        let mut wanted = vec![];
        // some Broadcom cards are a small bus of their own
        for bus in ["pci", "usb", "sdio", "bcma", "serial", "hid"] {
            for d in names(&format!("/sys/bus/{bus}/devices")) {
                let p = format!("/sys/bus/{bus}/devices/{d}");
                let alias = read(&format!("{p}/modalias"));
                // any keyboard works somehow, and some better with a driver of their own
                let bare = bus == "hid" || !Path::new(&format!("{p}/driver")).exists();
                if !alias.is_empty() && bare && self.tried.insert(format!("{p} {alias}")) {
                    wanted.push(alias);
                }
            }
        }
        if !wanted.is_empty() {
            sys::modprobe(&wanted);
            self.loaded = Instant::now();
        }
    }

    // ---- wpa_supplicant ----

    fn start(&mut self) -> bool {
        let Some(card) = self.card.clone() else { return false };
        self.supplicant = supplicant(&card);
        if self.supplicant.is_none() {
            return false;
        }
        self.numbers.clear();
        for i in 0..self.saved.networks.len() {
            let k = self.saved.networks[i].clone();
            if let Some(n) = self.add(&k, 100 - i.min(99)) {
                self.say(&format!("ENABLE_NETWORK {n}"));
            }
        }
        if self.saved.networks.is_empty() {
            self.next_scan = Some(Instant::now()); // otherwise it looks by itself
        }
        true
    }

    fn stop(&mut self) {
        if let Some(s) = self.supplicant.take() {
            unsafe { libc::kill(s.pid, libc::SIGTERM) };
        }
        self.numbers.clear();
        self.attempt = None;
        (self.next_scan, self.next_look, self.restart) = (None, None, None);
        self.view.join = Join::Idle;
        self.view.failed = None;
        self.view.spots.clear();
    }

    /// Say something to wpa_supplicant and hear what it replies.
    fn say(&self, what: &str) -> String {
        let Some(s) = &self.supplicant else { return String::new() };
        // an answer that came too late last time is not the answer to this
        let _ = s.commands.set_nonblocking(true);
        let mut b = vec![0; 16384];
        while s.commands.recv(&mut b).is_ok() {}
        let _ = s.commands.set_nonblocking(false);
        if s.commands.send(what.as_bytes()).is_err() {
            return String::new();
        }
        let n = s.commands.recv(&mut b).unwrap_or(0);
        String::from_utf8_lossy(&b[..n]).trim_end_matches('\n').to_string()
    }

    fn add(&mut self, k: &Known, priority: usize) -> Option<u32> {
        let n: u32 = self.say("ADD_NETWORK").parse().ok()?;
        let mut set = vec![("ssid", k.id.clone()), ("priority", priority.to_string())];
        if k.hidden {
            set.push(("scan_ssid", "1".into()));
        }
        let p = k.password.as_deref().unwrap_or("");
        match k.lock {
            Lock::Password | Lock::Weak => {
                // 64 hexadecimal digits are the key itself, made from a password
                let key = p.len() == 64 && p.bytes().all(|b| b.is_ascii_hexdigit());
                if key {
                    set.push(("psk", p.into()));
                } else if (8..64).contains(&p.len()) {
                    set.push(("psk", format!("\"{p}\"")));
                }
                if k.lock == Lock::Weak || key {
                    set.push(("key_mgmt", "WPA-PSK WPA-PSK-SHA256 FT-PSK".into()));
                } else {
                    set.push(("sae_password", format!("\"{p}\"")));
                    set.push(("key_mgmt", "SAE FT-SAE WPA-PSK WPA-PSK-SHA256 FT-PSK".into()));
                }
                set.push(("ieee80211w", "1".into()));
            }
            Lock::Private => set.extend([("key_mgmt", "OWE".into()), ("ieee80211w", "2".into())]),
            _ => set.push(("key_mgmt", "NONE".into())),
        }
        for (key, value) in set {
            if self.say(&format!("SET_NETWORK {n} {key} {value}")) != "OK" {
                note(&format!("wpa_supplicant refused {key} for a network"));
            }
        }
        self.numbers.push((n, k.id.clone()));
        Some(n)
    }

    fn drop_network(&mut self, id: &str) {
        for (n, _) in self.numbers.extract_if(.., |n| n.1 == id).collect::<Vec<_>>() {
            self.say(&format!("REMOVE_NETWORK {n}"));
        }
    }

    fn join(&mut self, id: String, password: Option<Secret>, hidden: bool) {
        if self.supplicant.is_none() || unhex(&id).is_none_or(|n| n.is_empty() || n.len() > 32) {
            return;
        }
        let known = self.saved.networks.iter().find(|k| k.id == id).cloned();
        let seen = self.view.spots.iter().find(|s| s.id == id).map(|s| s.lock);
        let password = password.map(|p| p.0).filter(|p| !p.is_empty()).or_else(|| known.as_ref().and_then(|k| k.password.clone()));
        let lock = seen.or(known.as_ref().map(|k| k.lock)).unwrap_or(if password.is_some() { Lock::Password } else { Lock::Open });
        let network = Known { hidden: hidden || known.is_some_and(|k| k.hidden), id: id.clone(), lock, password };
        self.drop_network(&id);
        let Some(n) = self.add(&network, 100) else { return };
        self.view.failed = None;
        self.view.join = Join::Trying { name: self.name(&id), id };
        self.attempt = Some(Attempt { network, since: Instant::now(), missed: 0 });
        self.say(&format!("SELECT_NETWORK {n}"));
    }

    fn name(&self, id: &str) -> String {
        readable(&unhex(id).unwrap_or_default())
    }

    fn failed(&mut self, mut why: Trouble) {
        let Some(a) = self.attempt.take() else { return };
        let id = a.network.id;
        let bars = self.view.spots.iter().find(|s| s.id == id).map_or(4, |s| s.bars);
        if why == Trouble::WrongPassword && bars == 1 {
            why = Trouble::WrongOrWeak;
        }
        self.drop_network(&id);
        // back to how it was before
        let saved = self.saved.networks.iter().position(|k| k.id == id);
        if let Some(i) = saved {
            let k = self.saved.networks[i].clone();
            self.add(&k, 100 - i.min(99));
        }
        for (n, other) in &self.numbers {
            if *other != id {
                self.say(&format!("ENABLE_NETWORK {n}"));
            }
        }
        self.view.failed = Some(Failed { name: self.name(&id), id, why, saved: false });
        self.view.join = Join::Idle;
    }

    fn events(&mut self) {
        let mut b = vec![0; 4096];
        while let Some(n) = self.supplicant.as_ref().and_then(|s| s.events.recv(&mut b).ok()) {
            let line = String::from_utf8_lossy(&b[..n]).into_owned();
            match parse_event(&line) {
                Some(Event::ScanDone) => self.list(),
                Some(Event::Connected) => {
                    if let Some(a) = self.attempt.take() {
                        self.saved.networks.retain(|k| k.id != a.network.id);
                        self.saved.networks.insert(0, a.network);
                        self.save();
                        // the others may take over again when this one is gone
                        for (n, _) in &self.numbers {
                            self.say(&format!("ENABLE_NETWORK {n} no-connect"));
                        }
                    }
                    self.link();
                    self.list();
                }
                Some(Event::Disconnected) => self.next_look = Some(Instant::now() + Duration::from_millis(300)),
                Some(Event::Failed(why)) => self.trouble(why, &line),
                None => {}
            }
        }
        if let Ok(m) = std::fs::metadata(LOG) {
            if m.len() > 256 << 10 {
                let _ = std::fs::File::options().write(true).open(LOG).and_then(|f| f.set_len(0));
            }
        }
    }

    fn trouble(&mut self, why: Trouble, line: &str) {
        if let Some(a) = &mut self.attempt {
            // one look around can miss a network
            if why == Trouble::OutOfRange {
                a.missed += 1;
                if a.missed < 3 {
                    return;
                }
            }
            return self.failed(why);
        }
        // A saved network that used to work. A handshake can also fail because
        // of a bad signal, so it takes two before the password is blamed.
        let id = number_in(line, "id=").and_then(|n| self.numbers.iter().find(|x| x.0 == n as u32)).map(|x| x.1.clone());
        if let (Trouble::WrongPassword, Some(id), true) = (why, id, number_in(line, "auth_failures=") >= Some(2)) {
            self.view.failed = Some(Failed { name: self.name(&id), id, why, saved: true });
            self.view.join = Join::Idle;
        }
    }

    /// What we are connected to, and how well.
    fn link(&mut self) {
        self.next_look = None;
        let s = self.say("STATUS");
        let get = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("");
        let id = hex(&unescape(get("ssid")));
        match get("wpa_state") {
            "COMPLETED" => {
                let rssi = self.say("SIGNAL_POLL").lines().find_map(|l| l.strip_prefix("RSSI=")?.parse::<i32>().ok());
                let old = self.view.joined().filter(|j| j.0 == id).map(|j| j.2);
                let bars = match (rssi, old) {
                    // not back and forth at the edge between two
                    (Some(l), Some(o)) if (bars(l - 3)..=bars(l + 3)).contains(&o) => o,
                    (Some(l), _) => bars(l),
                    (None, o) => o.unwrap_or(3),
                };
                self.view.failed.take_if(|f| f.id == id);
                self.view.join = Join::Joined { name: self.name(&id), id, bars };
                self.next_look = Some(Instant::now() + Duration::from_secs(5));
            }
            _ if self.attempt.is_some() => {}
            "AUTHENTICATING" | "ASSOCIATING" | "ASSOCIATED" | "4WAY_HANDSHAKE" | "GROUP_HANDSHAKE" if !id.is_empty() => {
                self.view.join = Join::Trying { name: self.name(&id), id };
                self.next_look = Some(Instant::now() + Duration::from_secs(1));
            }
            _ => self.view.join = Join::Idle,
        }
    }

    fn list(&mut self) {
        let mut seen: Vec<Seen> = vec![];
        for _ in 0..200 {
            let from = seen.last().map_or(0, |s| s.number + 1);
            // number, address, strength, protection, name
            let more = parse_scan(&self.say(&format!("BSS RANGE={from}- MASK=0x1887")));
            if more.is_empty() {
                break;
            }
            seen.extend(more);
        }
        let known: Vec<&str> = self.saved.networks.iter().map(|k| k.id.as_str()).collect();
        self.view.spots = spots(&seen, &known);
    }

    fn save(&self) {
        let new = format!("{SAVED}.new");
        let _ = std::fs::remove_file(&new);
        let r = std::fs::File::options().write(true).create_new(true).mode(0o600).open(&new).and_then(|mut f| {
            f.write_all(&serde_json::to_vec_pretty(&self.saved)?)?;
            f.sync_all()?;
            std::fs::rename(&new, SAVED)
        });
        if let Err(e) = r {
            note(&format!("the list of networks could not be saved: {e}"));
        }
    }
}

/// How long joining a network may take before we say that it does not work.
const PATIENCE: Duration = Duration::from_secs(25);

fn note(s: &str) {
    if let Ok(mut f) = std::fs::File::options().append(true).create(true).open(LOG) {
        let _ = writeln!(f, "candor: {s}");
    }
}

pub fn any_saved() -> bool {
    std::fs::read(SAVED).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok()).is_some_and(|s| !s.networks.is_empty())
}

fn soft_block(on: bool) {
    for n in names("/sys/class/rfkill") {
        let p = format!("/sys/class/rfkill/{n}");
        if read(&format!("{p}/type")) == "wlan" {
            sys::set(&format!("{p}/soft"), if on { "1" } else { "0" });
        }
    }
}

/// The Wi-Fi card to use. One that was plugged in was plugged in for a reason.
fn card() -> Option<String> {
    let plugged = |n: &String| std::fs::canonicalize(format!("/sys/class/net/{n}")).is_ok_and(|p| p.to_string_lossy().contains("/usb"));
    let all: Vec<String> = names("/sys/class/net").into_iter().filter(|n| crate::net::wireless(n)).collect();
    all.iter().find(|n| plugged(n)).or(all.first()).cloned()
}

/// A Wi-Fi card that gives us nothing to work with: why, or None within if it
/// may still be starting. USB adapters do not say what they are, so only
/// built-in cards are recognised.
fn unusable(waited: bool) -> Option<Option<String>> {
    for d in names("/sys/bus/pci/devices") {
        let p = format!("/sys/bus/pci/devices/{d}");
        if !read(&format!("{p}/class")).starts_with("0x0280") {
            continue;
        }
        let vendor = read(&format!("{p}/vendor"));
        let maker = match vendor.as_str() {
            "0x8086" => "Intel",
            "0x168c" | "0x17cb" => "Qualcomm",
            "0x10ec" => "Realtek",
            "0x14c3" | "0x1814" => "MediaTek",
            "0x14e4" => "Broadcom",
            "0x11ab" | "0x1b4b" => "Marvell",
            _ => "",
        };
        let what = if maker.is_empty() { "This PC's Wi-Fi card".to_string() } else { format!("This PC's Wi-Fi card, made by {maker},") };
        let number = format!("{}:{}", vendor.trim_start_matches("0x"), read(&format!("{p}/device")).trim_start_matches("0x"));
        let driver = std::fs::read_link(format!("{p}/driver")).ok().and_then(|l| Some(l.file_name()?.to_string_lossy().into_owned()));
        return Some(match driver {
            Some(_) if !waited => None,
            Some(name) if missing_file(false).is_some() => Some(format!(
                "{what} needs a file that Candor does not have ({}). Usually that is because its maker does not allow anyone else to hand it out. A small USB Wi-Fi adapter works instead. (Card {number}, driver {name})",
                missing_file(false).unwrap_or_default()
            )),
            Some(name) => Some(format!("{what} was found, but it did not start. Shutting the PC down completely and switching it on again sometimes helps. (Card {number}, driver {name})")),
            None if maker == "Broadcom" => Some(format!(
                "{what} needs a file that Broadcom does not allow anyone else to hand out, so Candor cannot include it. A small USB Wi-Fi adapter works instead. (Card {number})"
            )),
            None => Some(format!("{what} has no driver in Candor. A small USB Wi-Fi adapter works instead. (Card {number})")),
        });
    }
    None
}

/// The last program for a card that the kernel looked for in vain, for
/// Bluetooth or for Wi-Fi.
pub fn missing_file(bluetooth: bool) -> Option<String> {
    let theirs = |n: &str| ["intel/ibt", "rtl_bt/", "brcm/BCM", "qca/", "ar3k/", "BT_RAM", "/BT", "uart"].iter().any(|w| n.contains(w));
    let mut f = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK).open("/dev/kmsg").ok()?;
    let mut last = None;
    let mut b = [0; 8192];
    loop {
        match std::io::Read::read(&mut f, &mut b) {
            Ok(0) => return last,
            Ok(n) => {
                let l = String::from_utf8_lossy(&b[..n]);
                if let Some(name) = l.split_once("Direct firmware load for ").and_then(|l| l.1.split_once(" failed")).filter(|n| theirs(n.0) == bluetooth) {
                    last = Some(name.0.rsplit('/').next().unwrap_or(name.0).to_string());
                }
            }
            // EPIPE: this line was overwritten before we could read it
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => {}
            Err(_) => return last,
        }
    }
}

/// Start wpa_supplicant for one card, and connect to it.
fn supplicant(card: &str) -> Option<Supplicant> {
    let _ = std::fs::remove_dir_all(ITS_DIR);
    let _ = std::fs::remove_dir_all(OUR_DIR);
    std::fs::DirBuilder::new().mode(0o700).create(ITS_DIR).ok()?;
    sys::chown(ITS_DIR, ITS_USER);
    std::fs::DirBuilder::new().mode(0o711).create(OUR_DIR).ok()?;
    let settings = format!("{OUR_DIR}/settings");
    std::fs::write(&settings, "p2p_disabled=1\npmf=1\nsae_pwe=2\nautoscan=exponential:3:60\n").ok()?;
    let log = || std::fs::File::options().append(true).create(true).open(LOG).map_or(Stdio::null(), Stdio::from);

    let mut c = Command::new("/sbin/wpa_supplicant");
    c.args(["-i", card, "-D", "nl80211", "-C", ITS_DIR, "-c", &settings]);
    c.stdin(Stdio::null()).stdout(log()).stderr(log()).process_group(0);
    unsafe { c.pre_exec(|| sys::become_with(ITS_USER, &[sys::CAP_NET_ADMIN, sys::CAP_NET_RAW])) };
    let pid = c.spawn().ok()?.id() as i32;

    let theirs = format!("{ITS_DIR}/{card}");
    let connect = |name: &str| -> Option<UnixDatagram> {
        let ours = format!("{OUR_DIR}/{name}");
        let s = UnixDatagram::bind(&ours).ok()?;
        sys::chmod(&ours, 0o666);
        s.connect(&theirs).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
        Some(s)
    };
    for i in 0..150 {
        std::thread::sleep(Duration::from_millis(20));
        if !Path::new(&theirs).exists() {
            continue;
        }
        // it may exist a moment before anyone listens
        let _ = std::fs::remove_file(format!("{OUR_DIR}/commands"));
        let _ = std::fs::remove_file(format!("{OUR_DIR}/events"));
        if let (Some(commands), Some(events)) = (connect("commands"), connect("events")) {
            let mut b = [0; 64];
            if events.send(b"ATTACH").is_ok() && events.recv(&mut b).is_ok() {
                let _ = events.set_nonblocking(true);
                return Some(Supplicant { pid, commands, events });
            }
        }
        if i > 100 {
            break;
        }
    }
    note("wpa_supplicant did not start");
    unsafe { libc::kill(pid, libc::SIGTERM) };
    None
}
