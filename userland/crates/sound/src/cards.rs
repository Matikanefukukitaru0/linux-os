//! What sound hardware there is, in words a person would use: which sockets
//! have something in them, which monitor has speakers, what the USB thing is
//! called. Everything here comes from the chip itself.

use crate::alsa::{self, Control, Ctl, What};
use candor_core::sound::{Kind, Port};
use std::path::{Path, PathBuf};

/// Which device to open for a port.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub card: u32,
    pub device: u32,
    pub usb: bool,
    /// Not a card at all: `device` says which of those connected by Bluetooth.
    pub air: bool,
}

/// A port, and what it takes to use it.
#[derive(Clone, Debug, PartialEq)]
pub struct Way {
    pub port: Port,
    pub place: Place,
    /// For microphones: what to set the card's selector to.
    pub select: Option<(u32, i64)>,
    /// How well it fits when nobody has chosen. The higher the better.
    pub rank: u8,
}

pub struct Card {
    pub number: u32,
    pub ctl: Ctl,
    controls: Vec<Control>,
    usb: bool,
    /// Stays the same when the PC is started again.
    key: String,
    /// What the maker calls it.
    pub name: String,
    play: Vec<(u32, String)>,
    record: Vec<(u32, String)>,
}

fn read(p: PathBuf) -> String {
    std::fs::read_to_string(p).unwrap_or_default().trim().to_string()
}

/// The numbers of the sound cards there are.
pub fn numbers() -> Vec<u32> {
    let mut v: Vec<u32> = std::fs::read_dir("/dev/snd")
        .map(|d| d.flatten().filter_map(|e| e.file_name().to_str()?.strip_prefix("controlC")?.parse().ok()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Sound chips on the PCI bus that no driver has taken.
pub fn without_driver() -> Option<String> {
    let all = std::fs::read_dir("/sys/bus/pci/devices").ok()?;
    let lost = all.flatten().map(|e| e.path()).find(|p| {
        let class = read(p.join("class"));
        // 0401: sound, 0403: High Definition Audio, 0480: other multimedia
        ["0x0401", "0x0403"].iter().any(|c| class.starts_with(c)) && !p.join("driver").exists()
    })?;
    let id = |f: &str| read(lost.join(f)).trim_start_matches("0x").to_string();
    Some(format!("This PC has a sound chip that Candor has no driver for ({}:{}).", id("vendor"), id("device")))
}

/// Whole words, because a headphone is not a phone.
const NOT_FOR_LISTENING: [&str; 9] = ["mic", "cd", "aux", "video", "phone", "beep", "loopback", "capture", "mix"];
const FOR_LISTENING: [&str; 17] = [
    "master", "pcm", "front", "headphone", "headset", "speaker", "line out", "line-out", "lineout", "surround", "center", "lfe", "side", "bass", "wave", "digital", "dac",
];

/// What to do with a control when a card appears. Chips start out silent, or
/// with whatever the last system left behind.
#[derive(Debug, PartialEq)]
enum Start {
    On,
    Off,
    /// Hundredths of a decibel
    Level(i32),
    Leave,
}

fn at_start(name: &str) -> Start {
    let n = name.to_lowercase();
    let hears = |l: &[&str]| l.iter().any(|w| n.contains(w));
    if n.starts_with("iec958 playback switch") {
        return Start::On;
    }
    if n.contains("boost") {
        // microphones on PCs are faint
        return if n.contains("mic") && n.ends_with("volume") { Start::Level(2000) } else { Start::Leave };
    }
    if let Some(n) = n.strip_suffix(" playback switch").or(n.strip_suffix(" playback volume")) {
        let switch = name.ends_with("Switch");
        // a microphone that can be heard in the speakers howls
        let line_in = n == "line" || n.starts_with("line ") && !n.contains("out");
        if n.split([' ', '-']).any(|w| NOT_FOR_LISTENING.contains(&w)) || n == "pc speaker" || line_in {
            return if switch { Start::Off } else { Start::Level(-20_000) };
        }
        if hears(&FOR_LISTENING) || n.is_empty() {
            return if switch { Start::On } else { Start::Level(0) };
        }
        return Start::Leave;
    }
    match () {
        _ if n.ends_with("capture switch") => Start::On,
        _ if n.ends_with("capture volume") => Start::Level(0),
        _ if n == "external amplifier" => Start::On,
        _ if n == "loopback mixing" => Start::Off,
        _ => Start::Leave,
    }
}

/// A word a jack's name begins with, as people would say it.
fn spoken(name: &str) -> &str {
    name.trim_end_matches(" Jack").trim_end_matches(" Phantom")
}

/// What a monitor says about its ears: whether it takes plain sound, and what
/// it is called. None if nothing is connected.
fn monitor(eld: &[u8]) -> Option<(bool, String)> {
    let (name_len, sounds) = ((*eld.get(4)? & 31) as usize, *eld.get(5)? >> 4);
    if eld[0] >> 3 == 0 {
        return None;
    }
    let name: String = eld.get(20..20 + name_len)?.iter().map(|b| *b as char).filter(|c| c.is_ascii_graphic() || *c == ' ').collect();
    let plain = (0..sounds as usize).any(|i| eld.get(20 + name_len + i * 3).is_some_and(|b| b >> 3 & 15 == 1));
    Some((plain, name.trim().to_string()))
}

impl Card {
    pub fn open(number: u32) -> Option<Card> {
        let ctl = Ctl::open(number).ok()?;
        let at = std::fs::canonicalize(format!("/sys/class/sound/card{number}/device")).unwrap_or_default();
        // a USB card hangs on one part of the thing that was plugged in
        let thing = at.parent().filter(|p| p.join("idVendor").exists()).map(Path::to_path_buf);
        let (key, name) = match &thing {
            Some(t) => {
                let id = [read(t.join("idVendor")), read(t.join("idProduct")), read(t.join("serial"))].join(":");
                (format!("usb-{}", id.trim_end_matches(':')), Some(read(t.join("product"))).filter(|n| !n.is_empty()).unwrap_or(ctl.name.clone()))
            }
            None => (format!("card-{}", at.file_name().map_or(ctl.id.clone(), |n| n.to_string_lossy().into_owned())), ctl.name.clone()),
        };
        let controls = ctl.controls();
        let mut c = Card { number, usb: thing.is_some(), key, name, play: ctl.devices(true), record: ctl.devices(false), controls, ctl };
        c.wake_up();
        Some(c)
    }

    /// Bring the chip into a state in which it can be heard.
    fn wake_up(&mut self) {
        for c in self.controls.iter().filter(|c| c.iface == alsa::MIXER && c.writable) {
            let (off, on) = match &c.what {
                What::Switch => (0, 1),
                What::Choice(v) => (0, v.len() as i64 - 1),
                _ => (0, 0),
            };
            let to = match (at_start(&c.name), &c.what) {
                (Start::Leave, _) | (_, What::Bytes | What::Other) => continue,
                (Start::Level(db), What::Slider { min, max, scale }) => {
                    if db < -10_000 { *min } else { alsa::level(*min, *max, scale, db) }
                }
                (Start::Level(_), _) | (_, What::Slider { .. }) => continue,
                (Start::On, _) => on,
                (Start::Off, _) => off,
            };
            self.ctl.set(c, to);
        }
    }

    /// Something was plugged in or out, going by the controls that changed.
    pub fn concerns(&self, changed: &[u32]) -> bool {
        self.controls.iter().any(|c| c.iface != alsa::MIXER && changed.contains(&c.number))
            // a control we have never seen
            || changed.iter().any(|n| !self.controls.iter().any(|c| c.number == *n))
    }

    pub fn reread(&mut self) {
        self.controls = self.ctl.controls();
    }

    /// The sockets of this card whose name fits, and whether something is in them.
    fn jacks<'a>(&'a self, fits: impl Fn(&str) -> bool + 'a) -> impl Iterator<Item = (&'a str, bool)> + 'a {
        self.controls
            .iter()
            .filter(move |c| c.iface == alsa::CARD && c.name.ends_with(" Jack") && fits(&c.name))
            .map(|c| (c.name.as_str(), self.ctl.get(c) == Some(1)))
    }

    fn has(&self, start: &str) -> bool {
        self.controls.iter().any(|c| c.iface == alsa::MIXER && c.name.starts_with(start))
    }

    /// Whether the speakers inside the PC may be heard.
    pub fn speakers(&self, on: bool) {
        for c in self.controls.iter().filter(|c| c.iface == alsa::MIXER && c.what == What::Switch) {
            if c.name.contains("Speaker") && !c.name.starts_with("PC") && c.name.ends_with("Playback Switch") {
                self.ctl.set(c, on as i64);
            }
        }
    }

    pub fn select(&self, (number, item): (u32, i64)) {
        if let Some(c) = self.controls.iter().find(|c| c.number == number) {
            self.ctl.set(c, item);
        }
    }

    pub fn outputs(&self) -> Vec<Way> {
        let mut out = vec![];
        let port = |what: &str, name: String, kind, plugged| Port { key: format!("{}/{what}", self.key), name, kind, used: false, plugged, problem: None, air: false };
        let place = |device| Place { card: self.number, device, usb: self.usb, air: false };
        let mut plain = false;
        for (device, name) in &self.play {
            let n = name.to_lowercase();
            if n.contains("hdmi") || n.contains("displayport") {
                let in_there = self.jacks(|j| j == format!("HDMI/DP,pcm={device} Jack")).map(|j| j.1).max();
                let eld = self.controls.iter().find(|c| c.iface == alsa::DEVICE && c.name == "ELD" && c.device == *device).map(|c| self.ctl.bytes(c));
                let about = eld.as_deref().and_then(monitor);
                // PCs have several of these, and the empty ones are of no interest
                if in_there == Some(false) || (in_there.is_none() && about.is_none()) {
                    continue;
                }
                let (sound, name) = about.unwrap_or((true, String::new()));
                let name = if name.is_empty() { "Monitor".to_string() } else { name };
                let problem = (!sound).then(|| format!("The monitor {}takes no sound: it says it has no speakers.", if name == "Monitor" { String::new() } else { format!("“{name}” ") }));
                out.push(Way { port: Port { problem, ..port(&format!("hdmi{device}"), name, Kind::Monitor, Some(true)) }, place: place(*device), select: None, rank: 30 });
            } else if n.contains("digital") || n.contains("iec958") || n.contains("s/pdif") || n.contains("spdif") {
                out.push(Way { port: port(&format!("digital{device}"), "Optical output".into(), Kind::Digital, None), place: place(*device), select: None, rank: 1 });
            } else if !plain {
                // further ones are the same sockets once more, or for surround sound
                plain = true;
                out.push(self.plain_output(place(*device), port));
            }
        }
        out
    }

    fn plain_output(&self, place: Place, port: impl Fn(&str, String, Kind, Option<bool>) -> Port) -> Way {
        let way = |port, rank| Way { port, place, select: None, rank };
        if self.usb {
            let n = self.name.to_lowercase();
            let worn = ["head", "ear", "buds"].iter().any(|w| n.contains(w));
            let kind = match (worn, self.record.is_empty()) {
                (true, true) => Kind::Headphones,
                (_, false) => Kind::Headset,
                _ => Kind::Speakers,
            };
            return way(port("usb", self.name.clone(), kind, Some(true)), 60);
        }
        let real = |j: &str| !j.contains("Phantom");
        let ears: Vec<_> = self.jacks(|j| real(j) && (j.contains("Headphone") || j.starts_with("Headset"))).filter(|j| !j.0.contains("Mic")).collect();
        let line: Vec<_> = self.jacks(|j| real(j) && (j.contains("Line Out") || j.starts_with("Speaker"))).collect();
        let inside = self.jacks(|j| j.contains("Speaker") && !real(j)).next().is_some() || (self.has("Speaker ") && line.is_empty());
        if ears.iter().any(|j| j.1) {
            return way(port("headphones", "Headphones".into(), Kind::Headphones, Some(true)), 80);
        }
        if line.iter().any(|j| j.1) {
            return way(port("line", "Line out".into(), Kind::LineOut, Some(true)), 50);
        }
        if inside {
            return way(port("speakers", "Speakers".into(), Kind::Speakers, None), 40);
        }
        if !line.is_empty() {
            return way(port("line", "Line out".into(), Kind::LineOut, Some(false)), 10);
        }
        if !ears.is_empty() {
            return way(port("headphones", "Headphones".into(), Kind::Headphones, Some(false)), 10);
        }
        // this chip cannot tell what is plugged in
        way(port("speakers", "Speakers".into(), Kind::Speakers, None), 35)
    }

    pub fn inputs(&self) -> Vec<Way> {
        let Some((device, _)) = self.record.iter().find(|d| !d.1.to_lowercase().contains("digital")) else { return vec![] };
        let place = Place { card: self.number, device: *device, usb: self.usb, air: false };
        let port = |what: &str, name: String, kind, plugged| Port { key: format!("{}/in-{what}", self.key), name, kind, used: false, plugged, problem: None, air: false };
        if self.usb {
            return vec![Way { port: port("usb", self.name.clone(), Kind::Microphone, Some(true)), place, select: None, rank: 60 }];
        }
        let real = |j: &str| !j.contains("Phantom");
        let selector = self.controls.iter().find(|c| c.iface == alsa::MIXER && ["Input Source", "Capture Source"].contains(&c.name.as_str()));
        let mut v = vec![];
        if let Some(Control { number, what: What::Choice(items), .. }) = selector {
            for (i, item) in items.iter().enumerate() {
                let n = item.to_lowercase();
                let kind = match () {
                    _ if n.contains("mic") => Kind::Microphone,
                    _ if n == "line" || n.contains("line in") => Kind::LineIn,
                    _ => continue,
                };
                let built_in = n.contains("internal") || n.contains("dmic");
                let plugged = self.jacks(|j| real(j) && spoken(j) == item).map(|j| j.1).next();
                let rank = match (kind, plugged, built_in) {
                    (Kind::LineIn, ..) => 5,
                    (_, Some(true), _) => 50,
                    (_, _, true) => 40,
                    (_, None, _) => 30,
                    _ => 10,
                };
                let name = match item.as_str() {
                    "Mic" => "Microphone".to_string(),
                    "Line" => "Line in".into(),
                    i => i.replace("Mic", "microphone"),
                };
                v.push(Way { port: port(item, name, kind, plugged.or(built_in.then_some(true))), place, select: Some((*number, i as i64)), rank });
            }
        }
        if v.is_empty() {
            // the chip decides by itself which one it uses
            let jacks: Vec<_> = self.jacks(|j| j.contains("Mic")).map(|j| (real(j.0), j.1)).collect();
            let plugged = if jacks.is_empty() || jacks.iter().any(|j| !j.0) { None } else { Some(jacks.iter().any(|j| j.1)) };
            v.push(Way { port: port("mic", "Microphone".into(), Kind::Microphone, plugged), place, select: None, rank: if plugged == Some(false) { 10 } else { 35 } });
        }
        v
    }
}

/// All the ways of all the cards. Where two have the same name, it says which
/// card each belongs to.
pub fn told_apart<'a>(cards: impl Iterator<Item = (&'a str, Vec<Way>)>) -> Vec<Way> {
    let all: Vec<(&str, Way)> = cards.flat_map(|(card, ways)| ways.into_iter().map(move |w| (card, w))).collect();
    let mut names: Vec<String> = all.iter().map(|(_, w)| w.port.name.clone()).collect();
    for longer in [|n: &str, card: &str, _: usize| format!("{n} ({card})"), |n: &str, _: &str, i: usize| format!("{n}, {i}")] {
        let before = names.clone();
        for (i, n) in names.iter_mut().enumerate() {
            let same = |upto: usize| before[..upto].iter().filter(|o| **o == before[i]).count();
            if same(before.len()) > 1 {
                *n = longer(&before[i], all[i].0, same(i) + 1);
            }
        }
    }
    all.into_iter().zip(names).map(|((_, w), name)| Way { port: Port { name, ..w.port }, ..w }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_of_a_name_are_told_apart() {
        let way = |name: &str| Way {
            port: Port { key: name.into(), name: name.into(), kind: Kind::Speakers, used: false, plugged: None, problem: None, air: false },
            place: Place { card: 0, device: 0, usb: false, air: false },
            select: None,
            rank: 1,
        };
        let names = |cards: Vec<(&str, Vec<&str>)>| told_apart(cards.into_iter().map(|(c, w)| (c, w.into_iter().map(way).collect()))).into_iter().map(|w| w.port.name).collect::<Vec<_>>();
        assert_eq!(names(vec![("Intel", vec!["Speakers", "Headphones"]), ("Xonar", vec!["Speakers"])]), ["Speakers (Intel)", "Headphones", "Speakers (Xonar)"]);
        assert_eq!(names(vec![("USB", vec!["USB"]), ("USB", vec!["USB"])]), ["USB (USB), 1", "USB (USB), 2"]);
    }

    #[test]
    fn chips_wake_up_audible_and_without_howling() {
        for n in ["Master Playback Switch", "Speaker Playback Switch", "Bass Speaker Playback Switch", "Headphone Playback Switch", "Front Playback Switch", "Line Out Playback Switch", "PCM Playback Switch", "Capture Switch", "IEC958 Playback Switch", "External Amplifier", "Headset Playback Switch"] {
            assert_eq!(at_start(n), Start::On, "{n}");
        }
        for n in ["Mic Playback Switch", "Front Mic Playback Switch", "Rear Mic Playback Switch", "Line Playback Switch", "CD Playback Switch", "Beep Playback Switch", "PC Speaker Playback Switch", "Headset Mic Playback Switch", "Internal Mic Playback Switch"] {
            assert_eq!(at_start(n), Start::Off, "{n}");
        }
        for n in ["Master Playback Volume", "Headphone Playback Volume", "PCM Playback Volume", "Capture Volume", "Mic Capture Volume"] {
            assert_eq!(at_start(n), Start::Level(0), "{n}");
        }
        assert_eq!(at_start("Internal Mic Boost Volume"), Start::Level(2000));
        assert_eq!(at_start("Front Mic Playback Volume"), Start::Level(-20_000));
        for n in ["Auto-Mute Mode", "Channel Mode", "3D Control - Switch", "Mic Boost (+20dB)", "Input Source"] {
            assert_eq!(at_start(n), Start::Leave, "{n}");
        }
    }

    #[test]
    fn monitors_say_whether_they_have_speakers() {
        let eld = |sounds: &[[u8; 3]]| {
            let name = b"DELL U2415";
            let mut e = vec![0x10, 0, 8, 0, 0x60 | name.len() as u8, (sounds.len() as u8) << 4, 0, 1];
            e.resize(20, 0);
            e.extend(name);
            e.extend(sounds.iter().flatten());
            e.resize(96, 0);
            e
        };
        assert_eq!(monitor(&eld(&[[0x09, 7, 7]])), Some((true, "DELL U2415".into())));
        assert_eq!(monitor(&eld(&[])), Some((false, "DELL U2415".into())));
        // only squeezed sound, which is not what we send
        assert_eq!(monitor(&eld(&[[0x15, 7, 7]])).unwrap().0, false);
        assert_eq!(monitor(&[0; 96]), None);
        assert_eq!(monitor(&[]), None);
        assert_eq!(monitor(&[0x10, 0, 0, 0, 31, 0xff]), None);
    }
}
