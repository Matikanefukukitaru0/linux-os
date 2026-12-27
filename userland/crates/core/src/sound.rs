//! What there is to know about sound, what a person can ask of it, and the
//! reasoning behind "why do I hear nothing?". The sound server measures;
//! nothing in here is a guess.

use crate::proto::Act;
use crate::why::{Finding, Fix, Level};
use crate::words;
use serde::{Deserialize, Serialize};

/// Where the steward talks to the sound server.
pub const SOCKET: &str = "/run/candor/sound.sock";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Ask {
    /// 0 to 100
    Volume(u8),
    /// The volume keys and the wheel: this much more or less.
    Nudge(i8),
    Mute(bool),
    ToggleMute,
    MicVolume(u8),
    MicMute(bool),
    ToggleMicMute,
    /// Play here from now on, or listen here. By the port's key.
    Use(String),
    /// One program, by its key.
    ProgramVolume(String, u8),
    ProgramMute(String, bool),
    /// Whether this program may listen through the microphone.
    Listen(String, bool),
    /// Yes, play on the speakers although the headphones were pulled out.
    PlayAnyway,
    /// A sound on the left, then one on the right.
    Test,
    /// Somebody is looking at the meters.
    Meters(bool),
}

/// The keys for music that many keyboards and headsets have.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum Key {
    PlayPause,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
}

/// From the steward to the sound server.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToSound {
    /// Something was plugged in or out, or a driver has arrived.
    Look,
    /// Who is behind a running app, such as "program-4": the name to go by
    /// and a key that stays the same every time it is opened.
    Program { id: String, key: String, name: String },
    Ask(Ask),
    /// Headphones and the like that are connected through the air right now.
    Air(Vec<Air>),
    /// The way to one of them is open, or why it is not. If it is, a file
    /// came along with this message.
    Line { id: String, what: Use, mtu: usize, wide: bool, error: Option<String> },
    /// Somebody turned the wheel on the headphones themselves. 0 to 127
    AirVolume { id: String, volume: u8 },
}

/// Something that sound reaches by Bluetooth.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Air {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// How music has to be packed for it, in the words of the standard. None
    /// while that is not agreed on, or if it only does calls.
    pub music: Option<Vec<u8>>,
    /// It has a microphone.
    pub mic: bool,
    /// It turns itself up and down, when told to.
    pub own_volume: bool,
    /// Milliseconds until something that it was sent can be heard.
    pub late: u32,
}

/// What the way to such a thing is used for. It can only be one at a time.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Use {
    Nothing,
    /// In good quality, and in one direction.
    Music,
    /// As on the phone, in both directions.
    Call,
}

/// And back.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum FromSound {
    Who(String),
    State(Box<Sound>),
    Meters(Meters),
    /// The headphones went away while something was playing.
    Pulled { what: String, to: String },
    /// Open the way to these headphones for this, or close it.
    Line { id: String, what: Use },
    AirVolume { id: String, volume: u8 },
}

/// How loud it is right now, 0 to 1.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Meters {
    pub out: f32,
    pub mic: f32,
    /// By program key.
    pub programs: Vec<(String, f32)>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Kind {
    Speakers,
    Headphones,
    Headset,
    /// The green socket of a desktop PC.
    LineOut,
    Monitor,
    Digital,
    Microphone,
    LineIn,
}

impl Kind {
    pub fn icon(self) -> &'static str {
        match self {
            Kind::Speakers | Kind::LineOut | Kind::Digital => "volume-2",
            Kind::Headphones => "headphones",
            Kind::Headset => "headset",
            Kind::Monitor => "monitor",
            Kind::Microphone | Kind::LineIn => "mic",
        }
    }

    /// Worn on the head, so that nobody else hears it.
    pub fn private(self) -> bool {
        matches!(self, Kind::Headphones | Kind::Headset)
    }
}

/// A place where sound comes out or goes in.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Port {
    pub key: String,
    pub name: String,
    pub kind: Kind,
    /// It is the one in use.
    pub used: bool,
    /// Something is plugged in there. None where the PC cannot tell.
    pub plugged: Option<bool>,
    /// Why nothing can be heard there, if that is known.
    pub problem: Option<String>,
    /// It is connected by Bluetooth.
    #[serde(default)]
    pub air: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Doing {
    Playing,
    /// It is playing, but has sent nothing but silence for so many seconds.
    Silence(u32),
    /// It has something open, and has stopped or paused it.
    Paused,
}

/// A program with sound open.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Playing {
    /// The running app, such as "program-4".
    pub id: String,
    pub key: String,
    pub name: String,
    /// What it says it is playing.
    pub title: Option<String>,
    pub doing: Doing,
    /// What the user set for it here.
    pub volume: u8,
    pub muted: bool,
    /// What it has set for itself.
    pub own: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Listening {
    pub id: String,
    pub key: String,
    pub name: String,
    /// None: the user has not been asked yet. It hears silence until then.
    pub allowed: Option<bool>,
    pub since: i64,
}

/// A sound that was heard, for "what was that noise?".
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Noise {
    pub key: String,
    pub name: String,
    pub title: Option<String>,
    pub began: i64,
    /// Seconds. None: it is still going on.
    pub lasted: Option<f32>,
    /// It was turned down so far that nobody heard it.
    pub unheard: bool,
    /// The program is muted by now.
    pub muted: bool,
}

/// What was decided about a program and the microphone.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Trusted {
    pub key: String,
    pub name: String,
    pub allowed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Sound {
    /// The sound server is there.
    pub ready: bool,
    pub outputs: Vec<Port>,
    pub inputs: Vec<Port>,
    pub volume: u8,
    pub muted: bool,
    /// Silent because the headphones were pulled out or went away: which of both.
    pub hushed: Option<String>,
    pub mic_volume: u8,
    pub mic_muted: bool,
    pub playing: Vec<Playing>,
    pub listening: Vec<Listening>,
    pub trusted: Vec<Trusted>,
    /// The latest first.
    pub noises: Vec<Noise>,
    /// What we know about a sound chip that does not work.
    pub no_driver: Option<String>,
    /// Bluetooth headphones whose connection is so bad that sound gets lost.
    #[serde(default)]
    pub weak: Option<String>,
    /// Bluetooth headphones that sound like a phone, because their microphone
    /// is in use.
    #[serde(default)]
    pub like_a_phone: Option<String>,
}

/// One link of the chain from a program to the ear.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub ok: bool,
    pub text: String,
    pub fix: Option<Fix>,
}

fn fix(label: &str, ask: Ask) -> Option<Fix> {
    Some(Fix { label: label.into(), act: Act::Sound(ask) })
}

fn good(text: String) -> Step {
    Step { ok: true, text, fix: None }
}

fn bad(text: String, fix: Option<Fix>) -> Step {
    Step { ok: false, text, fix }
}

impl Sound {
    pub fn output(&self) -> Option<&Port> {
        self.outputs.iter().find(|p| p.used)
    }

    pub fn input(&self) -> Option<&Port> {
        self.inputs.iter().find(|p| p.used)
    }

    /// What will be true once this has been carried out, so that nobody has
    /// to wait for the news to see it.
    pub fn expect(&mut self, a: &Ask) {
        let program = |s: &mut Sound, key: &str, f: &dyn Fn(&mut Playing)| s.playing.iter_mut().filter(|p| p.key == key).for_each(f);
        match a {
            Ask::Volume(v) => (self.volume, self.muted) = (*v, self.muted && *v == 0),
            Ask::Nudge(d) => {
                self.volume = (self.volume as i32 + *d as i32).clamp(0, 100) as u8;
                self.muted &= *d < 0;
            }
            Ask::Mute(on) => self.muted = *on,
            Ask::ToggleMute => self.muted = !(self.muted || self.hushed.is_some()),
            Ask::MicVolume(v) => self.mic_volume = *v,
            Ask::MicMute(on) => self.mic_muted = *on,
            Ask::ToggleMicMute => self.mic_muted = !self.mic_muted,
            Ask::ProgramVolume(k, v) => program(self, k, &|p| p.volume = *v),
            Ask::ProgramMute(k, on) => {
                program(self, k, &|p| p.muted = *on);
                self.noises.iter_mut().filter(|n| n.key == *k).for_each(|n| n.muted = *on);
            }
            Ask::Listen(k, yes) => self.listening.iter_mut().filter(|l| l.key == *k).for_each(|l| l.allowed = Some(*yes)),
            _ => {}
        }
        if matches!(a, Ask::Volume(_) | Ask::Nudge(_) | Ask::Mute(_) | Ask::ToggleMute | Ask::PlayAnyway) && !self.muted {
            self.hushed = None;
        }
    }

    /// The part of the chain that all programs share.
    pub fn way_out(&self) -> Vec<Step> {
        if !self.ready {
            return vec![bad("Candor's sound server is not running. It should be back in a moment.".into(), None)];
        }
        let Some(o) = self.output() else {
            return vec![bad(self.no_driver.clone().unwrap_or("This PC has no sound output that Candor can find.".into()), None)];
        };
        let volume = if let Some(what) = &self.hushed {
            bad(format!("{what} while something was playing, so {} stay quiet until you say otherwise.", lower(&o.name)), fix("Play anyway", Ask::PlayAnyway))
        } else if self.muted {
            bad("The sound is muted.".into(), fix("Unmute", Ask::Mute(false)))
        } else if self.volume == 0 {
            bad("The volume is at 0.".into(), fix("Set it to 40", Ask::Volume(40)))
        } else if self.volume < 8 {
            bad(format!("The volume is at {}, which is hardly audible.", self.volume), fix("Set it to 40", Ask::Volume(40)))
        } else {
            good(format!("The volume is at {}.", self.volume))
        };
        // rather somewhere that is known to work
        let other = self.outputs.iter().filter(|p| !p.used && p.problem.is_none()).max_by_key(|p| p.plugged);
        let other = |p: &Port| other.filter(|x| x.plugged == Some(true) || p.problem.is_some()).and_then(|x| fix(&format!("Use {}", lower(&x.name)), Ask::Use(x.key.clone())));
        let place = match (&o.problem, o.plugged) {
            (Some(p), _) => bad(p.clone(), other(o)),
            (None, Some(false)) => bad(format!("Sound goes to {}, but nothing is plugged in there.", lower(&o.name)), other(o)),
            (None, Some(true)) => good(format!("It comes out of {}, which {} connected.", lower(&o.name), if plural(&o.name) { "are" } else { "is" })),
            (None, None) => good(format!("It comes out of {}. If those are silent, check their own switch, volume and cable, which a PC cannot see.", lower(&o.name))),
        };
        vec![volume, place]
    }

    /// Everything between one program and the ear, in order.
    pub fn chain(&self, p: &Playing) -> Vec<Step> {
        let what = p.title.as_ref().map_or(String::new(), |t| format!(" “{t}”"));
        let mut v = vec![match p.doing {
            Doing::Playing => good(format!("{} is playing{what}.", p.name)),
            Doing::Silence(s) => bad(
                format!("{} is playing{what}, but has sent nothing but silence for {}. Look for a volume or mute button inside it.", p.name, words::duration(s as f64)),
                None,
            ),
            Doing::Paused => bad(format!("{} has paused{what}.", p.name), None),
        }];
        if p.own < 4 {
            v.push(bad(format!("{} has turned itself down to {}. Its own volume control is inside its window.", p.name, p.own), None));
        }
        v.push(if p.muted {
            bad(format!("You have muted {}.", p.name), fix("Unmute it", Ask::ProgramMute(p.key.clone(), false)))
        } else if p.volume < 4 {
            bad(format!("You have turned {} down to {}.", p.name, p.volume), fix("Set it to 100", Ask::ProgramVolume(p.key.clone(), 100)))
        } else {
            good(format!("{} is at {} here.", p.name, p.volume))
        });
        v.extend(self.way_out());
        v
    }

    /// Why there is nothing to hear, in one step. None if there should be
    /// something, or if nobody is trying to play anything.
    pub fn silence(&self) -> Option<Step> {
        let trying: Vec<&Playing> = self.playing.iter().filter(|p| p.doing != Doing::Paused).collect();
        if trying.is_empty() || trying.iter().any(|p| self.chain(p).iter().all(|s| s.ok)) {
            return None;
        }
        // what stands in everyone's way comes first
        let shared = self.way_out().into_iter().find(|s| !s.ok);
        shared.or_else(|| self.chain(trying[0]).into_iter().find(|s| !s.ok))
    }

    /// For people who ask although nothing is playing.
    pub fn answer(&self) -> Step {
        if let Some(s) = self.silence() {
            return s;
        }
        if let Some(p) = self.playing.iter().find(|p| self.chain(p).iter().all(|s| s.ok)) {
            let o = self.output().map_or(String::new(), |o| format!(" It comes out of {}.", lower(&o.name)));
            return good(format!("{} is playing.{o}", p.name));
        }
        match self.way_out().into_iter().find(|s| !s.ok) {
            Some(s) => s,
            None if self.playing.is_empty() => good("No program is playing anything.".into()),
            None => good(format!("Nothing is playing. {} has paused.", self.playing[0].name)),
        }
    }
}

/// What a person should know without asking.
pub fn findings(s: &Sound) -> Vec<Finding> {
    s.weak
        .iter()
        .map(|name| Finding {
            key: "weak-air".into(),
            level: Level::Busy,
            short: "Weak Bluetooth".into(),
            title: format!("The connection to “{name}” is weak"),
            text: "Sound gets lost on the way, so it stutters. Come closer, and mind what is in between: a body is enough. An adapter does better in a socket at the front than behind the PC, and away from USB 3 sticks.".into(),
            facts: vec!["Candor already sends less detail, so that less has to get through.".into()],
            fixes: vec![],
        })
        .collect()
}

/// "Speakers" in the middle of a sentence: "the speakers".
pub fn lower(name: &str) -> String {
    let own = ["Speakers", "Headphones", "Headset", "Line out", "Microphone", "Optical output", "Internal", "Front", "Rear", "Line in"];
    match name.chars().next() {
        Some(c) if own.iter().any(|o| name.starts_with(o)) => format!("the {}{}", c.to_lowercase(), &name[c.len_utf8()..]),
        _ => format!("“{name}”"),
    }
}

fn plural(name: &str) -> bool {
    name.starts_with("Speakers") || name.starts_with("Headphones")
}

/// Full volume is 1. Ears judge by ratios, so half the slider has to be much
/// less than half the pressure. The same curve as PulseAudio's.
pub fn strength(percent: u8) -> f32 {
    (percent.min(100) as f32 / 100.0).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc() -> Sound {
        let port = |key: &str, name: &str, used, plugged| Port { key: key.into(), name: name.into(), kind: Kind::Speakers, used, plugged, problem: None, air: false };
        let p = Playing { id: "program-1".into(), key: "/x/firefox".into(), name: "Firefox".into(), title: Some("A song".into()), doing: Doing::Playing, volume: 100, muted: false, own: 100 };
        Sound {
            ready: true,
            outputs: vec![port("a", "Speakers", true, None), port("b", "DELL U2415", false, Some(true))],
            volume: 50,
            playing: vec![p],
            ..Default::default()
        }
    }

    #[test]
    fn silence_has_a_reason() {
        let s = pc();
        assert_eq!(s.silence(), None);
        assert!(s.answer().text.contains("Firefox is playing. It comes out of the speakers"));
        let why = |f: &dyn Fn(&mut Sound)| {
            let mut s = pc();
            f(&mut s);
            let w = s.silence().expect("a reason");
            assert!(!w.ok);
            (w.text, w.fix.map(|f| f.act))
        };
        let act = |a| Some(Act::Sound(a));
        assert_eq!(why(&|s| s.muted = true), ("The sound is muted.".into(), act(Ask::Mute(false))));
        assert_eq!(why(&|s| s.volume = 0).1, act(Ask::Volume(40)));
        assert_eq!(why(&|s| s.playing[0].muted = true).1, act(Ask::ProgramMute("/x/firefox".into(), false)));
        assert!(why(&|s| s.playing[0].own = 0).0.contains("turned itself down"));
        assert!(why(&|s| s.playing[0].doing = Doing::Silence(20)).0.contains("nothing but silence for 20 seconds"));
        assert_eq!(why(&|s| s.outputs[0].plugged = Some(false)), ("Sound goes to the speakers, but nothing is plugged in there.".into(), act(Ask::Use("b".into()))));
        assert_eq!(why(&|s| s.hushed = Some("The headphones came out".into())).1, act(Ask::PlayAnyway));
        assert!(why(&|s| s.outputs.clear()).0.contains("no sound output"));
        assert!(why(&|s| s.ready = false).0.contains("not running"));
        // several reasons: the one that would silence everybody
        assert!(why(&|s| (s.muted, s.playing[0].muted) = (true, true)).0.contains("sound is muted"));
    }

    #[test]
    fn nobody_playing_is_not_a_problem() {
        let mut s = pc();
        s.playing[0].doing = Doing::Paused;
        assert_eq!(s.silence(), None);
        assert!(s.answer().text.contains("Firefox has paused"));
        s.playing.clear();
        assert!(s.answer().text.contains("No program"));
        s.muted = true;
        assert!(s.answer().text.contains("muted"));
    }

    #[test]
    fn one_silent_program_does_not_matter_when_another_plays() {
        let mut s = pc();
        s.playing.push(Playing { muted: true, name: "Game".into(), key: "g".into(), ..s.playing[0].clone() });
        assert_eq!(s.silence(), None);
        s.playing[0].doing = Doing::Paused;
        assert!(s.silence().unwrap().text.contains("muted Game"));
    }
}
