//! New versions of Candor. The disk has two places for the system. A new
//! version is written into the one that is not in use, and gets its chance at
//! the next start. If it does not work, the boot loader returns to the other.

use crate::why::Fix;
use crate::proto::Act;
use crate::words;
use serde::{Deserialize, Serialize};

/// Where new versions come from, and whose signature they need.
pub const SOURCE: &str = "/usr/share/candor/updates.json";
/// Which version this is.
pub const ABOUT: &str = "/usr/share/candor/version.json";
/// The disk or stick that Candor was started from.
pub const MEDIUM: &str = "/run/medium/candor";
/// What makes up a version, in the order in which it is described.
pub const FILES: [&str; 4] = ["linux", "start.img", "system.img", "menu.cfg"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Version {
    pub name: String,
    /// The day it came out, such as "2026-12-27".
    #[serde(default)]
    pub date: String,
    /// What is new in it, in plain words.
    #[serde(default)]
    pub changes: Vec<String>,
}

impl Version {
    pub fn read(path: &str) -> Option<Version> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    pub fn newer_than(&self, other: &str) -> bool {
        numbers(&self.name) > numbers(other)
    }
}

/// "0.10" comes after "0.9".
fn numbers(v: &str) -> Vec<u32> {
    let mut n: Vec<u32> = v.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    while n.last() == Some(&0) {
        n.pop();
    }
    n
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Source {
    /// The address of what describes the newest version.
    pub newest: String,
    /// The address of its files, with {version} and {file} in it.
    pub files: String,
    /// The public keys that are believed, as hexadecimal numbers.
    pub keys: Vec<String>,
}

impl Source {
    pub fn read() -> Source {
        std::fs::read(SOURCE).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Without a key, nothing could ever be believed.
    pub fn exists(&self) -> bool {
        !self.newest.is_empty() && !self.keys.is_empty()
    }
}

// ---- the note for the boot loader ----

/// The two places on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Place {
    #[default]
    A,
    B,
}

impl Place {
    pub fn name(self) -> &'static str {
        match self {
            Place::A => "a",
            Place::B => "b",
        }
    }

    pub fn other(self) -> Place {
        match self {
            Place::A => Place::B,
            Place::B => Place::A,
        }
    }

    fn parse(s: &str) -> Option<Place> {
        match s {
            "a" => Some(Place::A),
            "b" => Some(Place::B),
            _ => None,
        }
    }

    pub fn folder(self) -> String {
        format!("{MEDIUM}/{}", self.name())
    }
}

/// Which place this start came from. None if Candor is not on this disk, but
/// was started from a stick.
pub fn place(cmdline: &str) -> Option<Place> {
    cmdline.split_whitespace().find_map(|w| Place::parse(w.strip_prefix("candor.installed=")?))
}

/// Whether this start is the trial of a new version.
pub fn trial(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|w| w == "candor.trial")
}

/// What the boot loader is told, and tells. GRUB reads and writes this file
/// as well, in its own format: exactly 1024 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Boot {
    /// The version that is known to work.
    pub run: Place,
    /// The one that is to be tried.
    pub new: Option<Place>,
    /// How often that was done. After two times, it is over.
    pub tried: u8,
}

pub const TRIES: u8 = 2;
const HEAD: &str = "# GRUB Environment Block\n";

impl Boot {
    pub fn parse(b: &[u8]) -> Boot {
        let t = String::from_utf8_lossy(b);
        let get = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
        Boot { run: Place::parse(&get("run")).unwrap_or_default(), new: Place::parse(&get("new")), tried: get("tried").parse().unwrap_or(0) }
    }

    pub fn block(&self) -> Vec<u8> {
        let tried = if self.tried > 0 { self.tried.to_string() } else { String::new() };
        let mut t = format!("{HEAD}run={}\nnew={}\ntried={tried}\n", self.run.name(), self.new.map_or("", Place::name));
        t.push_str(&"#".repeat(1024 - t.len()));
        t.into_bytes()
    }

    pub fn read(at: &str) -> std::io::Result<Boot> {
        Ok(Boot::parse(&std::fs::read(at)?))
    }

    /// Over the old one, in the same place on the disk: all that changes is
    /// in one sector, and a disk writes a sector whole or not at all.
    pub fn write(&self, at: &str) -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::options().write(true).create(true).truncate(false).open(at)?;
        f.write_all(&self.block())?;
        f.sync_all()
    }
}

// ---- how things stand ----

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum Stage {
    #[default]
    Nothing,
    Looking,
    /// There is one, and it waits for a word: so many bytes to fetch.
    Found { version: Version, bytes: u64, why: Wait },
    Fetching { version: Version, done: u64, of: u64, waiting: bool },
    Writing { version: Version, done: f32 },
    /// It takes over at the next start.
    Ready { version: Version },
    /// The older one takes over at the next start.
    GoingBack { version: Version },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum Wait {
    /// They want to be asked.
    Asked,
    /// The internet comes from a phone, where every megabyte may cost money.
    Phone,
    /// It was here before, and did not start, or they went back from it.
    Left,
}

/// Why this Candor cannot get new versions.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum Cannot {
    /// It runs from a stick or disc.
    Stick,
    /// Whoever made this image did not say where they would come from.
    NoSource,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Updates {
    pub now: Version,
    pub cannot: Option<Cannot>,
    /// The version in the other place, that one can go back to.
    pub other: Option<Version>,
    pub stage: Stage,
    /// When it was last known that there is nothing newer.
    pub looked: Option<i64>,
    /// Why the last attempt came to nothing.
    pub trouble: Option<String>,
    /// How this version does on this PC, next to the one before.
    pub compared: Vec<Compared>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Ask {
    Look,
    /// Fetch what was found.
    Fetch,
    /// Return to the version before at the next start.
    Back,
    /// No, stay with the one that runs.
    Stay,
}

impl Updates {
    /// Something will be different after a restart.
    pub fn after_restart(&self) -> Option<&Version> {
        match &self.stage {
            Stage::Ready { version } | Stage::GoingBack { version } => Some(version),
            _ => None,
        }
    }

    pub fn words(&self) -> String {
        match self.cannot {
            Some(Cannot::Stick) => return "Candor runs from a stick or disc, which stays as it is. Once it is installed on this PC, it keeps itself up to date.".into(),
            Some(Cannot::NoSource) => return "Whoever built this Candor did not say where new versions come from, so it stays as it is.".into(),
            None => {}
        }
        match &self.stage {
            Stage::Nothing => match self.looked {
                Some(_) if self.other.as_ref().is_some_and(|o| o.newer_than(&self.now.name)) => {
                    format!("There is none that you have not seen: Candor {} is still here, and you went back from it.", self.other.as_ref().unwrap().name)
                }
                Some(_) => "This is the newest version.".into(),
                None => "Candor has not looked for a newer version yet.".into(),
            },
            Stage::Looking => "Looking for a newer version…".into(),
            Stage::Found { version, bytes, why } => {
                let more = match why {
                    Wait::Asked => "",
                    Wait::Phone => " The internet comes from a phone at the moment, so Candor asks first.",
                    Wait::Left => " But it did not start on this PC, or you went back from it. The one after it comes by itself again.",
                };
                format!("Candor {} is there: {} to fetch.{more}", version.name, words::size(*bytes))
            }
            Stage::Fetching { version, done, of, waiting: false } => format!("Fetching Candor {}: {} of {}. You can go on working.", version.name, words::size(*done), words::size(*of)),
            Stage::Fetching { version, .. } => format!("The connection broke off while Candor {} was coming. It goes on by itself when the internet is back.", version.name),
            Stage::Writing { version, .. } => format!("Putting Candor {} next to this one. You can go on working, or switch off.", version.name),
            Stage::Ready { version } => format!("Candor {} is ready, and takes over the next time this PC starts. That takes no longer than any other start.", version.name),
            Stage::GoingBack { version } => format!("The next time this PC starts, it is Candor {} again. Your files stay as they are.", version.name),
        }
    }
}

/// What the two processes that do the work tell the steward.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Step {
    /// There is a newer one.
    Newest(Version),
    /// So many bytes of it are not on this PC yet.
    Size(u64),
    Got { done: u64, of: u64 },
    /// The connection is broken, and it tries again by itself.
    Waiting,
    /// 0 to 1
    Wrote(f32),
    /// `clock`: nobody could prove who they are, because this PC's clock is wrong.
    End { error: Option<String>, clock: bool },
}

// ---- before and after ----

/// How a version did on this PC. Measured, not promised.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Record {
    pub version: String,
    /// When it ran for the first time.
    pub since: i64,
    /// From switching on to the desktop, in seconds: the last few.
    pub starts: Vec<f32>,
    /// Memory in use a minute later, in MB.
    pub memory: Vec<u32>,
}

const KEEP: usize = 15;
/// One start says little: the disk may have been busy, or checked.
const ENOUGH: usize = 3;

impl Record {
    pub fn started(&mut self, seconds: f32) {
        self.starts.push(seconds);
        self.starts.drain(..self.starts.len().saturating_sub(KEEP));
    }

    pub fn weighed(&mut self, mb: u32) {
        self.memory.push(mb);
        self.memory.drain(..self.memory.len().saturating_sub(KEEP));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Compared {
    pub what: String,
    pub now: String,
    pub before: String,
    pub verdict: Verdict,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum Verdict {
    Same,
    Better,
    Worse,
}

fn middle(v: &[f32]) -> f32 {
    let mut v = v.to_vec();
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// What this version costs and gives, as far as it can be said.
pub fn compare(now: &Record, before: &Record) -> Vec<Compared> {
    let mut out = vec![];
    let mut add = |what: &str, a: &[f32], b: &[f32], say: &dyn Fn(f32) -> String, least: f32| {
        if a.len() < ENOUGH || b.len() < ENOUGH {
            return;
        }
        let (a, b) = (middle(a), middle(b));
        // a difference that nobody would notice is none
        let verdict = if (a - b).abs() < least.max(b * 0.1) {
            Verdict::Same
        } else if a < b {
            Verdict::Better
        } else {
            Verdict::Worse
        };
        out.push(Compared { what: what.into(), now: say(a), before: say(b), verdict });
    };
    add("Time to start", &now.starts, &before.starts, &|s| words::duration(s as f64), 1.0);
    let mb = |v: &[u32]| v.iter().map(|m| *m as f32).collect::<Vec<_>>();
    add("Memory at the desktop", &mb(&now.memory), &mb(&before.memory), &|m| format!("{m:.0} MB"), 5.0);
    out
}

/// If it got worse, that is worth a word without being asked: a title and a text.
pub fn worse(u: &Updates) -> Option<(String, String)> {
    let before = u.other.as_ref()?;
    let facts: Vec<String> = u.compared.iter().filter(|c| c.verdict == Verdict::Worse).map(|c| format!("{}: {}, and {} before.", c.what, c.now, c.before)).collect();
    (!facts.is_empty()).then(|| {
        (
            format!("Candor {} does less well here than {} did", u.now.name, before.name),
            format!("{} That was measured on this PC, and need not be the fault of the new version. You can go back, and keep all your files.", facts.join(" ")),
        )
    })
}

/// The button that leads to all of this.
pub fn show(label: &str) -> Fix {
    Fix { label: label.into(), act: Act::Open { app: "settings".into(), args: vec!["updates".into()] } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_in_order() {
        let v = |n: &str| Version { name: n.into(), ..Default::default() };
        assert!(v("0.10").newer_than("0.9"));
        assert!(v("1.0").newer_than("0.99.7"));
        assert!(v("0.2.1").newer_than("0.2"));
        assert!(!v("0.2").newer_than("0.2.0") && !v("0.2.0").newer_than("0.2"));
        assert!(!v("0.1").newer_than("0.2"));
        // nonsense is never newer
        assert!(!v("latest").newer_than("0.1") && !v("").newer_than("0.1"));
    }

    #[test]
    fn the_note_for_the_boot_loader() {
        for b in [Boot::default(), Boot { run: Place::B, new: Some(Place::A), tried: 1 }, Boot { run: Place::A, new: Some(Place::B), tried: 0 }] {
            let block = b.block();
            assert_eq!(block.len(), 1024);
            assert!(block.starts_with(HEAD.as_bytes()) && block.ends_with(b"#"));
            assert_eq!(Boot::parse(&block), b);
            // whatever changes lies in the first sector
            assert!(block[512..].iter().all(|c| *c == b'#'));
        }
        // as GRUB leaves it behind
        assert_eq!(Boot::parse(b"# GRUB Environment Block\nrun=a\nnew=b\ntried=2\n####"), Boot { run: Place::A, new: Some(Place::B), tried: 2 });
        assert_eq!(Boot::parse(b"nonsense"), Boot::default());
    }

    #[test]
    fn where_it_was_started_from() {
        assert_eq!(place("quiet candor.installed=b candor.trial panic=10"), Some(Place::B));
        assert!(trial("quiet candor.installed=b candor.trial panic=10"));
        assert_eq!(place("quiet loglevel=3"), None);
        assert_eq!(place("candor.installed=../x"), None);
    }

    #[test]
    fn before_and_after() {
        let r = |s: &[f32], m: &[u32]| Record { starts: s.to_vec(), memory: m.to_vec(), ..Default::default() };
        let old = r(&[9.0, 9.4, 30.0], &[28, 28, 29]);
        // too early to say
        assert!(compare(&r(&[20.0, 20.0], &[]), &old).is_empty());
        let c = compare(&r(&[9.9, 9.5, 9.8, 60.0], &[40, 41, 40]), &old);
        assert_eq!(c.iter().map(|c| c.verdict).collect::<Vec<_>>(), [Verdict::Same, Verdict::Worse]);
        assert_eq!((c[1].now.as_str(), c[1].before.as_str()), ("40 MB", "28 MB"));
        let mut u = Updates { compared: c, other: Some(Version::default()), ..Default::default() };
        assert!(worse(&u).unwrap().1.contains("40 MB, and 28 MB before"));
        u.compared.pop();
        assert!(worse(&u).is_none());
        let mut r = Record::default();
        (0..50).for_each(|i| r.started(i as f32));
        assert_eq!((r.starts.len(), r.starts[0]), (KEEP, 35.0));
    }
}
