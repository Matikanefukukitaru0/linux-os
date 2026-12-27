//! The conversation between the steward (which looks after the machine), the
//! desktop and the apps: one JSON message per line over a Unix socket.

use crate::net::{Reach, Wifi, WifiAsk};
use crate::why::{Finding, Level};
use serde::{Deserialize, Serialize};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;

pub const SOCKET: &str = "/run/candor/steward.sock";

/// Something a person can ask to be done.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Act {
    /// Stop an app in its tracks, keeping everything it has open.
    Pause(String),
    Resume(String),
    /// Leave it running on a small share of the processor.
    Slow(String),
    FullSpeed(String),
    /// Put its window in front.
    Show(String),
    /// Ask it to close, as its X button does.
    Close(String),
    /// End it now, unsaved work and all.
    End(String),
    /// Let an app that was held for using too much memory carry on.
    AllowMemory(String),
    Open { app: String, args: Vec<String> },
    /// Show the Wi-Fi networks.
    ShowNetworks,
    /// Something about sound, and the panel for it.
    Sound(crate::sound::Ask),
    ShowSound,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ToSteward {
    /// The desktop introduces itself, and gets `State` messages from then on.
    IAmTheDesktop,
    /// An app that wants `State` messages too.
    Watch,
    Do(Act),
    /// Which app is in front, which have a window on screen, and which have
    /// one at all.
    Focus { front: Option<String>, visible: Vec<String>, open: Vec<String> },
    /// An app has not answered for this many seconds (0: it answers again).
    NotAnswering { app: String, seconds: f32 },
    History,
    Diary,
    Disks,
    Install { disk: String },
    PowerOff,
    Restart,
    Sleep,
    Brightness(f32),
    Wifi(WifiAsk),
    Sound(crate::sound::Ask),
    /// One of the keys for music was pressed.
    Music(crate::sound::Key),
    /// Open the AppImage that this app has open as this file.
    OpenImage { fd: i32 },
    /// The clock is wrong. Ask the internet for the time.
    SetClock,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum FromSteward {
    State(Box<State>),
    /// Something happened that is worth a word on screen.
    Note(Entry),
    History(Vec<Span>),
    Diary(Vec<Entry>),
    Disks(Vec<Disk>),
    InstallStep { done: f32, text: String },
    InstallEnd { error: Option<String> },
    /// Please close this app's windows politely.
    CloseWindows(String),
    /// Put this app's window in front.
    ShowWindow(String),
    ShowNetworks,
    ShowSound,
    /// How loud everything is, while somebody wants to know.
    Meters(crate::sound::Meters),
    /// For whoever plays music.
    Music(crate::sound::Key),
    /// The folder where the image is open now, or why it is not.
    Image(Result<String, String>),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum RunState {
    #[default]
    Running,
    /// Paused to make room; wakes when looked at.
    Napping,
    /// Paused because the user asked.
    Paused,
    /// Paused because it was about to use up all memory.
    Held,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AppState {
    /// Unique per running copy, such as "notepad-3".
    pub id: String,
    /// Which app this is a copy of, such as "notepad".
    pub app: String,
    pub name: String,
    /// For programs from elsewhere: which one, and its picture if it has one.
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    pub run: RunState,
    /// Its window is the one in use.
    pub front: bool,
    /// It has a window, even if that is hidden or minimized.
    #[serde(default)]
    pub open: bool,
    /// Was opened a while ago, and has not shown a window yet.
    #[serde(default)]
    pub starting: bool,
    pub slowed: bool,
    /// Processor use, in cores.
    pub cpu: f32,
    pub memory: u64,
    /// Memory squeezed away while napping.
    pub packed: u64,
    pub disk: f64,
}

impl AppState {
    /// What to draw for it: the name of one of our apps, or a picture's path.
    pub fn sign(&self) -> &str {
        self.icon.as_deref().unwrap_or(&self.app)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum DriveState {
    /// Everything is on the drive. Pull it out whenever you like.
    Safe,
    /// This many bytes are still on their way.
    Writing { left: u64, file: Option<String> },
    ReadOnly,
    /// We cannot open what is on it.
    Unreadable,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Drive {
    pub device: String,
    pub name: String,
    pub path: String,
    pub total: u64,
    pub free: u64,
    pub state: DriveState,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct State {
    pub level: Level,
    /// One or two words for the taskbar.
    pub mood: String,
    pub findings: Vec<Finding>,
    pub apps: Vec<AppState>,
    pub drives: Vec<Drive>,
    pub cores: u32,
    /// 0 to 1
    pub cpu: f32,
    pub memory_total: u64,
    pub memory_free: u64,
    pub disk_total: u64,
    pub disk_free: u64,
    pub temperature: Option<f32>,
    pub battery: Option<Battery>,
    pub cable: Network,
    pub wifi: Wifi,
    pub wifi_address: Option<String>,
    pub reach: Reach,
    /// None where the screen's brightness cannot be set.
    pub brightness: Option<f32>,
    pub sound: crate::sound::Sound,
    /// Running from the stick or disc, with nothing kept after switching off.
    pub trying: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Battery {
    pub percent: f32,
    pub charging: bool,
    pub minutes_left: Option<f32>,
}

/// The network at the end of a cable.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum Network {
    #[default]
    NoAdapter,
    NoCable,
    Connecting,
    Connected {
        address: String,
    },
}

/// A line in the diary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub time: i64,
    pub level: Level,
    pub title: String,
    pub text: String,
    /// A thing to do about it, if there is one.
    pub fix: Option<crate::why::Fix>,
    /// Worth interrupting for.
    pub show: bool,
}

/// A stretch of time during which the same thing was going on.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Span {
    pub from: i64,
    pub to: i64,
    pub level: Level,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Disk {
    pub device: String,
    pub name: String,
    pub size: u64,
    pub removable: bool,
    /// What is on it now, in words.
    pub contents: Vec<String>,
    /// Why Candor cannot go here, if it cannot.
    pub problem: Option<String>,
}

/// One end of the conversation. Never blocks on reading; writes give up on a
/// peer that has stopped listening rather than wait for it.
pub struct Link {
    stream: UnixStream,
    inbox: Vec<u8>,
    outbox: Vec<u8>,
    pub closed: bool,
}

impl Link {
    pub fn connect() -> std::io::Result<Link> {
        let path = std::env::var("CANDOR_STEWARD").unwrap_or_else(|_| SOCKET.into());
        Link::new(UnixStream::connect(path)?)
    }

    pub fn new(stream: UnixStream) -> std::io::Result<Link> {
        stream.set_nonblocking(true)?;
        Ok(Link { stream, inbox: Vec::new(), outbox: Vec::new(), closed: false })
    }

    pub fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    pub fn wants_write(&self) -> bool {
        !self.outbox.is_empty()
    }

    pub fn send<T: Serialize>(&mut self, msg: &T) {
        if self.closed {
            return;
        }
        // A peer that is paused must not make us grow without end.
        if self.outbox.len() > 4 << 20 {
            self.closed = true;
            return;
        }
        serde_json::to_writer(&mut self.outbox, msg).expect("message");
        self.outbox.push(b'\n');
        self.flush();
    }

    pub fn flush(&mut self) {
        while !self.outbox.is_empty() {
            match self.stream.write(&self.outbox) {
                Ok(0) => return self.closed = true,
                Ok(n) => drop(self.outbox.drain(..n)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return self.closed = true,
            }
        }
    }

    /// Every complete message that has arrived. Unknown ones are skipped, so
    /// old and new programs can still talk.
    pub fn receive<T: for<'a> Deserialize<'a>>(&mut self) -> Vec<T> {
        let mut buf = [0u8; 16384];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    self.closed = true;
                    break;
                }
                Ok(n) => self.inbox.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.closed = true;
                    break;
                }
            }
            if self.inbox.len() > 16 << 20 {
                self.closed = true;
                break;
            }
        }
        let Some(end) = self.inbox.iter().rposition(|b| *b == b'\n') else { return Vec::new() };
        let ready: Vec<u8> = self.inbox.drain(..=end).collect();
        ready.split(|b| *b == b'\n').filter(|l| !l.is_empty()).filter_map(|l| serde_json::from_slice(l).ok()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_cross_and_junk_is_skipped() {
        let (a, b) = UnixStream::pair().unwrap();
        let mut raw = a.try_clone().unwrap();
        let (mut a, mut b) = (Link::new(a).unwrap(), Link::new(b).unwrap());
        a.send(&ToSteward::Watch);
        raw.write_all(b"{\"SomethingNew\":3}\n").unwrap();
        a.send(&ToSteward::Do(Act::Pause("x".into())));
        let got: Vec<ToSteward> = b.receive();
        assert_eq!(got.len(), 2);
        assert!(matches!(&got[1], ToSteward::Do(Act::Pause(x)) if x == "x"));
        drop((a, raw));
        // Another thread that is just starting a program can hold a copy of
        // the socket for an instant, so allow the news a moment to arrive.
        for _ in 0..200 {
            assert!(b.receive::<ToSteward>().is_empty());
            if b.closed {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the hang-up was not noticed");
    }
}
