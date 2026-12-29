//! The steward: the one part of Candor that runs as root and keeps an eye on
//! the machine. It starts apps, measures what they cost, decides who gets the
//! processor and who takes a nap, looks after USB sticks, and explains.

mod apps;
mod bluetooth;
mod bus;
mod diary;
mod drives;
mod headset;
mod images;
mod install;
mod measure;
mod net;
mod sound;
mod sys;
mod update;
mod wifi;

use apps::Apps;
use candor_core::proto::{Act, Entry, FromSteward, Link, RunState, State, ToSteward};
use candor_core::screens::Screen;
use candor_core::settings::Settings;
use candor_core::sound::{Ask, FromSound, ToSound};
use candor_core::why::{self, Finding, Fix, Level};
use candor_core::{clock, words};
use diary::Diary;
use drives::Drives;
use measure::Meter;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub use install::worker as install_worker;

pub const USER: u32 = 1000;
pub const HOME: &str = "/home/you";
const SETTINGS: &str = "/home/you/.config/candor/settings.json";

/// The user's settings, not root's.
pub fn users_settings() -> Settings {
    Settings::load_from(SETTINGS.as_ref())
}

/// News from helper threads, which do whatever might take a while.
pub enum Done {
    Mounted(Box<drives::Volume>),
    Synced { dev: String, began: Instant, ok: bool, leftover: u64 },
    Reclaimed,
    Wifi(Box<candor_core::net::Wifi>),
    Bluetooth(Box<candor_core::bluetooth::Bluetooth>),
    /// For the sound server, perhaps with the way to a pair of headphones.
    Sound(Box<ToSound>, Option<std::os::fd::OwnedFd>),
    Reached { round: u32, reach: candor_core::net::Reach },
    Image { app: String, folder: Result<String, String> },
    /// The note for the boot loader as it is now, and whether changing it worked.
    Boot(candor_core::update::Boot, bool),
}

/// How helper threads reach the main loop.
#[derive(Clone)]
pub struct Bell {
    tx: mpsc::Sender<Done>,
    fd: i32,
}

impl Bell {
    pub fn ring(&self, d: Done) {
        let _ = self.tx.send(d);
        unsafe { libc::write(self.fd, 1u64.to_ne_bytes().as_ptr().cast(), 8) };
    }
}

struct Client {
    link: Link,
    /// The running app it belongs to.
    app: Option<String>,
    desktop: bool,
    watching: bool,
    /// Whether it wants to know what Wi-Fi and what Bluetooth is around.
    looks: [bool; 2],
}

const WIFI: usize = 0;
const BLUETOOTH: usize = 1;

/// A finding, with how many looks in a row it was there and then was not, so
/// that the taskbar does not flicker.
struct Steady {
    f: Finding,
    seen: u32,
    missed: u32,
}

struct Steward {
    clients: Vec<Client>,
    bell: Bell,
    apps: Apps,
    bus: bus::Bus,
    drives: Drives,
    meter: Meter,
    net: net::Net,
    radio: wifi::Wifi,
    wifi: candor_core::net::Wifi,
    bluez: bluetooth::Service,
    bluetooth: candor_core::bluetooth::Bluetooth,
    /// Somebody is looking at what there is around.
    choosing: bool,
    sound: sound::Server,
    /// Pointed out that there are networks to choose from.
    offered: bool,
    diary: Diary,
    install: Option<install::Running>,
    settings: Settings,
    settings_time: Option<std::time::SystemTime>,
    steady: Vec<Steady>,
    sent: Option<(State, Instant)>,
    trying: bool,
    napped_before: bool,
    updates: update::Updates,
    screens: Vec<Screen>,
}

pub fn run() -> ! {
    sys::catch_signals();
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    let _ = std::fs::create_dir_all("/run/candor");
    let _ = std::fs::create_dir_all("/run/log/apps");
    let path = candor_core::proto::SOCKET;
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).expect("steward socket");
    listener.set_nonblocking(true).expect("steward socket");
    sys::chown(path, USER);
    sys::chmod(path, 0o600);

    let (tx, rx) = mpsc::channel();
    let bell = Bell { tx, fd: unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) } };
    let uevents = sys::uevent_socket();
    let squeeze = sys::psi_trigger("/proc/pressure/memory", "some 70000 1000000");
    let high = std::fs::File::open(format!("{}/memory.events", apps::GROUP)).ok();

    let mut s = Steward {
        clients: Vec::new(),
        bell: bell.clone(),
        apps: Apps::adopt(bell.clone()),
        bus: bus::Bus::adopt(),
        drives: Drives::new(bell.clone()),
        meter: Meter::new(),
        net: net::Net::new(bell.clone()),
        radio: wifi::Wifi::start(bell.clone()),
        wifi: Default::default(),
        bluez: bluetooth::Service::start(bell.clone()),
        bluetooth: Default::default(),
        choosing: false,
        sound: sound::Server::start(),
        offered: false,
        diary: Diary::open("/data/diary.jsonl"),
        install: None,
        settings: users_settings(),
        settings_time: None,
        steady: Vec::new(),
        sent: None,
        trying: std::path::Path::new("/run/candor/trying").exists(),
        napped_before: false,
        updates: update::Updates::start(bell.clone()),
        screens: Vec::new(),
    };
    s.apps.limit(s.meter.memory_total);
    s.first_words();
    // Whatever was plugged in before we listened, but after init looked.
    s.hardware_changed();

    let mut next_tick = Instant::now();
    let mut watch_until = Instant::now();
    loop {
        let now = Instant::now();
        let watching = now < watch_until;
        let mut wait = next_tick.saturating_duration_since(now);
        if watching {
            wait = wait.min(Duration::from_millis(60));
        }
        if let Some(d) = s.drives.wait() {
            wait = wait.min(d);
        }
        let pri = libc::POLLPRI | libc::POLLERR;
        let mut fds = vec![
            (listener.as_raw_fd(), libc::POLLIN),
            (bell.fd, libc::POLLIN),
            (sys::signal_fd(), libc::POLLIN),
            (uevents, libc::POLLIN),
            (s.drives.notify, libc::POLLIN),
            (squeeze.as_ref().map_or(-1, |f| f.as_raw_fd()), libc::POLLPRI),
            (high.as_ref().map_or(-1, |f| f.as_raw_fd()), libc::POLLPRI),
            (s.install.as_ref().map_or(-1, |i| i.fd()), libc::POLLIN),
            (s.sound.fd(), libc::POLLIN),
            (s.updates.fd(), libc::POLLIN),
        ];
        let clients_at = fds.len();
        fds.extend(s.clients.iter().map(|c| (c.link.fd(), libc::POLLIN | if c.link.wants_write() { libc::POLLOUT } else { 0 })));
        let ready = sys::poll(&fds, wait);

        if ready[0] != 0 {
            while let Ok((stream, _)) = listener.accept() {
                let app = apps::of_process(sys::peer(stream.as_raw_fd()));
                if let Ok(link) = Link::new(stream) {
                    s.clients.push(Client { link, app, desktop: false, watching: false, looks: [false; 2] });
                }
            }
        }
        if ready[1] != 0 {
            sys::drain(bell.fd);
            while let Ok(d) = rx.try_recv() {
                s.done(d);
            }
        }
        if ready[2] != 0 {
            sys::drain(sys::signal_fd());
            if sys::ended() {
                std::process::exit(0);
            }
            s.reap();
        }
        if ready[3] != 0 {
            sys::drain(uevents);
            // drivers settle in bursts; one look after the burst is enough
            std::thread::sleep(Duration::from_millis(30));
            sys::drain(uevents);
            s.hardware_changed();
        }
        if ready[4] != 0 {
            s.drives.file_events();
        }
        if (ready[5] | ready[6]) & pri != 0 {
            if let Some(f) = &high {
                sys::reread(f);
            }
            watch_until = Instant::now() + Duration::from_secs(3);
        }
        if ready[7] != 0 {
            s.install_news();
        }
        if ready[8] != 0 {
            s.sound_news();
        }
        if ready[9] != 0 {
            s.updates.read();
        }
        for i in 0..s.clients.len().min(ready.len() - clients_at) {
            if ready[clients_at + i] & libc::POLLOUT != 0 {
                s.clients[i].link.flush();
            }
            if ready[clients_at + i] & !libc::POLLOUT != 0 {
                for m in s.clients[i].link.receive::<ToSteward>() {
                    s.hear(i, m);
                }
            }
        }
        for i in (0..s.clients.len()).filter(|&i| s.clients[i].link.closed).collect::<Vec<_>>() {
            // it may not have said that it no longer looks around
            if s.clients[i].looks[WIFI] {
                s.hear(i, ToSteward::Wifi(candor_core::net::WifiAsk::Watch(false)));
            }
            if s.clients[i].looks[BLUETOOTH] {
                s.hear(i, ToSteward::Bluetooth(candor_core::bluetooth::Ask::Watch(false)));
            }
        }
        s.clients.retain(|c| !c.link.closed);

        if s.drives.look() {
            s.show(true);
        }
        let now = Instant::now();
        if now < watch_until || now >= next_tick {
            if s.memory_watch() {
                watch_until = now + Duration::from_secs(3);
            }
        }
        if now >= next_tick {
            next_tick = now + Duration::from_secs(1);
            s.tick();
        }
    }
}

impl Steward {
    /// What there is to say about how this start went, and the last stop.
    fn first_words(&mut self) {
        let flag = "/data/running";
        if std::fs::write("/run/candor/steward-started", "").is_ok() && std::path::Path::new("/run/candor/seen").exists() {
            // the steward itself was restarted; the PC was not
            self.log(Level::Busy, "The steward restarted itself", "Candor's own helper stopped and was started again. Your apps kept running.", false);
            return;
        }
        let _ = std::fs::write("/run/candor/seen", "");
        let check = sys::read("/run/candor/disk-check").parse().ok();
        if sys::read("/run/candor/trying") == "broken" {
            self.log(
                Level::Trouble,
                "Your files could not be opened",
                "The part of the disk that holds them is damaged or does not answer. Nothing has been deleted, but this time \
                 Candor runs without them, and whatever you save now is gone when the PC is switched off, unless you save it on a stick.",
                true,
            );
        } else if std::path::Path::new(flag).exists() {
            let text = format!(
                "It was not shut down: the power went, the battery ran out, or the power button was held. {} \
                 Notepad keeps drafts of what you had not saved.",
                check_story(check)
            );
            self.log(Level::Busy, "The PC went off without warning last time", &text, true);
        } else if check.is_some_and(|c| c != 0) {
            self.log(Level::Busy, "The disk needed attention", check_story(check), true);
        }
        // must be on the disk before the power can go
        if std::fs::write(flag, "").is_ok() {
            for f in [flag, "/data"] {
                let _ = std::fs::File::open(f).and_then(|f| f.sync_all());
            }
        }
        if clock::now() < 1_750_000_000 {
            self.log(
                Level::Busy,
                "The PC has lost track of time",
                "Its clock went back to the past while it was off. The small round battery inside (a CR2032) is probably empty.",
                true,
            );
        }
        let up = sys::read("/proc/uptime").split(' ').next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        self.log(Level::Good, "The PC was switched on", &format!("It took {}.", words::duration(up)), false);
    }

    fn log(&mut self, level: Level, title: &str, text: &str, show: bool) {
        self.note(Entry { time: clock::now(), level, title: title.into(), text: text.into(), fix: None, show });
    }

    /// Write it in the diary, and say it on screen if it is worth that.
    fn note(&mut self, e: Entry) {
        self.diary.add(e.clone());
        if self.clients.iter().any(|c| c.desktop) {
            self.diary.seen();
        }
        if e.show {
            for c in self.clients.iter_mut().filter(|c| c.desktop) {
                c.link.send(&FromSteward::Note(e.clone()));
            }
        }
    }

    /// Remembers whether a client looks around. False if that changes nothing,
    /// because others still do.
    fn looks(&mut self, i: usize, what: usize, on: bool) -> bool {
        self.clients[i].looks[what] = on;
        on || !self.clients.iter().any(|c| c.looks[what])
    }

    fn hear(&mut self, i: usize, m: ToSteward) {
        match m {
            ToSteward::IAmTheDesktop => {
                self.clients[i].desktop = true;
                self.sent = None;
                // what happened before there was anyone to tell
                for e in self.diary.unseen() {
                    self.clients[i].link.send(&FromSteward::Note(e));
                }
            }
            ToSteward::Watch => {
                self.clients[i].watching = true;
                let s = FromSteward::State(Box::new(self.state()));
                self.clients[i].link.send(&s);
            }
            ToSteward::Do(Act::Sound(a)) => self.hear(i, ToSteward::Sound(a)),
            ToSteward::Do(Act::Bluetooth(a)) => self.hear(i, ToSteward::Bluetooth(a)),
            ToSteward::Do(a) => self.act(a),
            ToSteward::Focus { front, visible, open } => {
                self.apps.focus(front, &visible, &open, &self.settings);
                self.show(true);
            }
            ToSteward::Screens(list) if self.clients[i].desktop => {
                let old = std::mem::replace(&mut self.screens, list);
                // the first time it only says what there is
                let there = |l: &[Screen], s: &Screen| l.is_empty() || l.iter().any(|o| o.id == s.id);
                let come: Vec<Screen> = self.screens.iter().filter(|s| !there(&old, s)).cloned().collect();
                let gone: Vec<Screen> = old.iter().filter(|s| !self.screens.iter().any(|o| o.id == s.id)).cloned().collect();
                for s in come {
                    let shows = s.mode.map_or("It is off.".into(), |m| format!("It shows {}, {} pictures a second.", m.size(), m.hz()));
                    self.log(Level::Good, &format!("{} was connected", s.name), &shows, false);
                }
                for s in gone {
                    self.log(Level::Good, &format!("{} is off or was unplugged", s.name), "", false);
                }
                self.show(true);
            }
            ToSteward::Screens(_) => {}
            ToSteward::NotAnswering { app, seconds } => self.apps.silent(&app, seconds),
            ToSteward::Wifi(candor_core::net::WifiAsk::Watch(on)) if !self.looks(i, WIFI, on) => {}
            ToSteward::Wifi(a) => {
                self.net.check();
                self.offered = true; // they found it
                self.radio.ask(wifi::Ask::User(a));
            }
            // What this PC is connected to is not for programs to say.
            ToSteward::Bluetooth(_) if self.clients[i].app.as_deref().is_some_and(|a| a.starts_with("program-")) => {}
            ToSteward::Bluetooth(candor_core::bluetooth::Ask::Watch(on)) if !self.looks(i, BLUETOOTH, on) => {}
            ToSteward::Bluetooth(a) => {
                if let candor_core::bluetooth::Ask::Watch(on) = a {
                    self.choosing = on;
                }
                self.bluez.ask(bluetooth::Ask::User(a));
            }
            // Nor whether a program may listen.
            ToSteward::Sound(_) if self.clients[i].app.as_deref().is_some_and(|a| a.starts_with("program-")) => {}
            ToSteward::Sound(a) => self.sound.send(&ToSound::Ask(a)),
            // Nor which version of Candor there is.
            ToSteward::Update(_) if self.clients[i].app.as_deref().is_some_and(|a| a.starts_with("program-")) => {}
            ToSteward::Update(a) => {
                self.updates.ask(a);
                self.show(true);
            }
            ToSteward::Music(k) if self.clients[i].desktop => {
                for c in self.clients.iter_mut().filter(|c| c.app.as_deref().is_some_and(|a| a.starts_with("music-"))) {
                    c.link.send(&FromSteward::Music(k));
                }
            }
            ToSteward::Music(_) => {}
            ToSteward::History => {
                self.net.check();
                let h = FromSteward::History(self.diary.spans.iter().cloned().collect());
                self.clients[i].link.send(&h);
            }
            ToSteward::Diary => {
                let d = FromSteward::Diary(self.diary.entries.iter().cloned().collect());
                self.clients[i].link.send(&d);
            }
            ToSteward::Disks => {
                let d = FromSteward::Disks(install::disks());
                self.clients[i].link.send(&d);
            }
            ToSteward::Install { disk } => {
                // This wipes a disk, so only the app that asks properly may.
                let allowed = self.clients[i].app.as_deref().is_some_and(|a| a.starts_with("install-"));
                let error = if !allowed {
                    Some("Only the Install app can do that.".to_string())
                } else if self.install.is_some() {
                    Some("Another installation is already running.".into())
                } else {
                    self.drives.release(&disk);
                    match install::start(&disk) {
                        Ok(r) => {
                            self.install = Some(r);
                            None
                        }
                        Err(e) => Some(format!("The installer could not be started: {e}")),
                    }
                };
                if error.is_some() {
                    self.clients[i].link.send(&FromSteward::InstallEnd { error });
                }
            }
            ToSteward::OpenImage { fd } => {
                let (pid, bell) = (sys::peer(self.clients[i].link.fd()), self.bell.clone());
                if let Some(app) = self.clients[i].app.clone() {
                    // it may lie on a slow stick
                    std::thread::spawn(move || {
                        let folder = images::open(pid, fd, &app);
                        bell.ring(Done::Image { app, folder });
                    });
                }
            }
            ToSteward::SetClock => self.net.set_clock(),
            ToSteward::PowerOff | ToSteward::Restart => {
                self.updates.leaving();
                sys::ask_init(if matches!(m, ToSteward::Restart) { libc::SIGUSR2 } else { libc::SIGUSR1 });
            }
            ToSteward::Sleep => {
                unsafe { libc::sync() };
                if !sys::set("/sys/power/state", "mem") {
                    self.log(Level::Busy, "This PC could not go to sleep", "Its firmware refused, or a device was busy. Shutting down works.", true);
                }
            }
            ToSteward::Brightness(b) => measure::set_brightness(b),
        }
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Open { app, args } => {
                if app == "program" || app == candor_core::windows::HOST {
                    self.bus.start();
                }
                if let Err(e) = self.apps.open(&app, &args) {
                    self.log(Level::Trouble, &format!("{app} could not be opened"), &e, true);
                }
            }
            Act::ShowNetworks => {
                for c in self.clients.iter_mut().filter(|c| c.desktop) {
                    c.link.send(&FromSteward::ShowNetworks);
                }
            }
            Act::ShowBluetooth => {
                for c in self.clients.iter_mut().filter(|c| c.desktop) {
                    c.link.send(&FromSteward::ShowBluetooth);
                }
            }
            Act::ShowScreens => {
                for c in self.clients.iter_mut().filter(|c| c.desktop) {
                    c.link.send(&FromSteward::ShowScreens);
                }
            }
            Act::Bluetooth(a) => self.bluez.ask(bluetooth::Ask::User(a)),
            Act::ShowSound => {
                for c in self.clients.iter_mut().filter(|c| c.desktop) {
                    c.link.send(&FromSteward::ShowSound);
                }
            }
            Act::Sound(a) => self.sound.send(&ToSound::Ask(a)),
            Act::Show(id) => {
                self.apps.wake(&id);
                for c in self.clients.iter_mut().filter(|c| c.desktop) {
                    c.link.send(&FromSteward::ShowWindow(id.clone()));
                }
            }
            Act::Close(id) => {
                self.apps.wake(&id);
                for c in self.clients.iter_mut().filter(|c| c.desktop) {
                    c.link.send(&FromSteward::CloseWindows(id.clone()));
                }
            }
            Act::End(id) => self.apps.end(&id),
            Act::Pause(id) => self.apps.pause(&id, RunState::Paused),
            Act::Resume(id) => self.apps.wake(&id),
            Act::Slow(id) => self.apps.slow(&id, true),
            Act::FullSpeed(id) => self.apps.slow(&id, false),
            Act::AllowMemory(id) => self.apps.allow_memory(&id, self.meter.memory_total),
        }
        self.show(true);
    }

    fn done(&mut self, d: Done) {
        match d {
            Done::Mounted(v) => self.drives.mounted(*v),
            Done::Synced { dev, began, ok, leftover } => {
                self.drives.synced(&dev, began, ok, leftover);
            }
            Done::Reclaimed => {}
            Done::Wifi(w) => {
                self.wifi = *w;
                self.net.tick(self.wifi.joined().map(|j| j.0));
                self.offer_networks();
            }
            Done::Bluetooth(b) => {
                let failed = b.failed.clone().filter(|f| self.bluetooth.failed.as_ref() != Some(f) && !self.choosing);
                self.bluetooth = *b;
                if let Some(f) = failed {
                    self.note(Entry {
                        time: clock::now(),
                        level: Level::Trouble,
                        title: format!("“{}” is not connected", f.name),
                        text: f.words(),
                        fix: Some(candor_core::bluetooth::show()),
                        show: true,
                    });
                }
            }
            Done::Sound(m, file) => return self.sound.send_with(&m, file),
            Done::Reached { round, reach } => self.net.reached(round, reach),
            Done::Boot(b, ok) => self.updates.wrote(b, ok),
            Done::Image { app, folder } => {
                for c in self.clients.iter_mut().filter(|c| c.app.as_ref() == Some(&app)) {
                    c.link.send(&FromSteward::Image(folder.clone()));
                }
            }
        }
        self.show(true);
    }

    fn reap(&mut self) {
        while let Some((pid, signal, code)) = sys::reap() {
            self.net.reaped(pid);
            self.bus.reaped(pid);
            self.sound.reaped(pid);
            self.updates.reaped(pid);
            self.radio.ask(wifi::Ask::Ended(pid));
            self.bluez.ask(bluetooth::Ask::Ended(pid));
            if self.install.as_ref().is_some_and(|i| i.pid == pid) {
                self.install_news();
                if self.install.take().is_some_and(|i| !i.ended) {
                    self.tell_installer(&FromSteward::InstallEnd { error: Some("The installer stopped unexpectedly.".into()) });
                }
            }
            if let Some((name, again, story)) = self.apps.ended(pid, signal, code) {
                if let Some((title, text)) = story {
                    let install = matches!(&again, Act::Open { app, .. } if app == "install");
                    let fix = (!install).then(|| Fix { label: format!("Open {name} again"), act: again });
                    self.note(Entry { time: clock::now(), level: Level::Trouble, title, text, fix, show: true });
                }
            }
        }
        self.show(true);
    }

    fn hardware_changed(&mut self) {
        sys::hand_over_devices();
        self.net.look();
        self.radio.ask(wifi::Ask::Look);
        self.bluez.ask(bluetooth::Ask::Look);
        self.sound.send(&ToSound::Look);
        for (name, files) in self.drives.scan() {
            let text = match files.as_slice() {
                [] => "Something was still being written to it. Put it back in and check the last thing you changed.".to_string(),
                [one] => format!("“{one}” had not been written completely. Put it back in and copy it again."),
                [one, rest @ ..] => {
                    format!("“{one}” and {} more had not been written completely. Put it back in and copy them again.", rest.len())
                }
            };
            self.log(Level::Trouble, &format!("{name} was pulled out too soon"), &text, true);
        }
        self.show(true);
    }

    fn sound_news(&mut self) {
        for m in self.sound.news() {
            match m {
                FromSound::Who(id) => {
                    // the desktop's own sounds
                    let (key, name) = self.apps.who(&id).unwrap_or(("candor".into(), "Candor".into()));
                    self.sound.send(&ToSound::Program { id, key, name });
                }
                FromSound::State(s) => {
                    self.sound.view = *s;
                    self.apps.sounding = self.sound.busy();
                }
                FromSound::Line { id, what } => self.bluez.ask(bluetooth::Ask::Line { id, what }),
                FromSound::AirVolume { id, volume } => self.bluez.ask(bluetooth::Ask::Volume { id, volume }),
                FromSound::Meters(m) => {
                    for c in self.clients.iter_mut().filter(|c| c.desktop) {
                        c.link.send(&FromSteward::Meters(m.clone()));
                    }
                }
                FromSound::Pulled { what, to } => self.note(Entry {
                    time: clock::now(),
                    level: Level::Good,
                    title: what,
                    text: format!("Something was playing, so {} stay quiet until you say otherwise.", candor_core::sound::lower(&to)),
                    fix: Some(Fix { label: "Play anyway".into(), act: Act::Sound(Ask::PlayAnyway) }),
                    show: true,
                }),
            }
        }
        self.show(true);
    }

    /// On a PC that is not connected to anything yet, say where to do that.
    fn offer_networks(&mut self) {
        use candor_core::net::{Join, Radio};
        let w = &self.wifi;
        let lost = w.radio == Radio::On && w.join == Join::Idle && !w.spots.is_empty() && !w.spots.iter().any(|s| s.known);
        if self.offered || !lost || wifi::any_saved() || matches!(self.net.cable(), candor_core::proto::Network::Connected { .. }) {
            return;
        }
        self.offered = true;
        let n = w.spots.len();
        self.note(Entry {
            time: clock::now(),
            level: Level::Good,
            title: "Not on the internet yet".into(),
            text: format!("{} in range. You find them behind the Wi-Fi symbol next to the clock.", if n == 1 { "One Wi-Fi network is".into() } else { format!("{n} Wi-Fi networks are") }),
            fix: Some(Fix { label: "Show networks".into(), act: Act::ShowNetworks }),
            show: true,
        });
    }

    fn install_news(&mut self) {
        let Some(i) = &mut self.install else { return };
        for m in i.read() {
            self.tell_installer(&m);
        }
    }

    fn tell_installer(&mut self, m: &FromSteward) {
        for c in self.clients.iter_mut().filter(|c| c.app.as_deref().is_some_and(|a| a.starts_with("install-"))) {
            c.link.send(m);
        }
    }

    /// Keep the PC from choking. Returns true while it is close to that.
    fn memory_watch(&mut self) -> bool {
        let (total, free) = measure::memory();
        self.meter.memory_total = total;
        self.meter.memory_free = free;
        let share = free as f64 / total.max(1) as f64;
        self.apps.weigh();
        self.apps.end_breathers(free, total);
        self.apps.end_starts();
        if share > 0.20 {
            if share > 0.30 {
                self.apps.wake_the_busy(free, total);
            }
            return self.apps.any_breathers();
        }
        if share < 0.07 {
            if let Some(name) = self.apps.hold_the_greedy(free, total) {
                self.log(
                    Level::Trouble,
                    &format!("{name} is on hold"),
                    &format!("It was about to use up all your memory, which would have frozen the PC. Nothing in it is lost.{}", if free > 1 << 20 { format!(" Only {} was left.", words::size(free)) } else { String::new() }),
                    true,
                );
                self.show(true);
                return true;
            }
        }
        if share < 0.15 && self.settings.nap {
            if let Some(name) = self.apps.nap_one(share < 0.10) {
                let first = !std::mem::replace(&mut self.napped_before, true);
                self.log(
                    Level::Good,
                    &format!("{name} is taking a nap"),
                    "Memory was getting short, so an app you were not using was paused and packed away. Click it and it carries on where it was.",
                    first,
                );
                self.show(true);
            }
        }
        true
    }

    fn tick(&mut self) {
        let time = std::fs::metadata(SETTINGS).and_then(|m| m.modified()).ok();
        if time != self.settings_time {
            self.settings_time = time;
            self.settings = users_settings();
            self.apps.weights(&self.settings);
        }
        self.net.tick(self.wifi.joined().map(|j| j.0));
        self.meter.tick(&self.drives);
        self.apps.tick();
        self.bus.tick(self.apps.any_from_elsewhere());
        if self.sound.tick() {
            self.bluez.ask(bluetooth::Ask::Again);
        }
        let (total, free) = (self.meter.memory_total, self.meter.memory_free);
        self.updates.tick(update::Now {
            online: self.net.reach("").0 == candor_core::net::Reach::Online,
            phone: update::by_phone(&sys::read("/proc/net/route"), |a| std::path::Path::new(&format!("/run/net/{a}.phone")).exists()),
            by_itself: self.settings.updates,
            desktop: self.clients.iter().any(|c| c.desktop),
            memory: self.apps.states().is_empty().then(|| (total.saturating_sub(free) >> 20) as u32),
        });
        if std::mem::take(&mut self.updates.clock) {
            self.net.set_clock();
        }
        for e in self.updates.news() {
            self.note(e);
        }
        let mut snap = self.meter.snapshot(self.apps.samples(), self.install.is_some().then(|| "installing itself on a disk".to_string()));
        let (name, bars) = self.wifi.joined().map_or(("", None), |j| (j.1, Some(j.2)));
        (snap.reach, snap.via) = self.net.reach(name);
        snap.bars = bars.filter(|_| snap.via.contains(name));
        let mut found = why::explain(&snap);
        found.extend(candor_core::bluetooth::findings(&self.bluetooth));
        // looking for devices takes the time away that sound needs
        found.extend(candor_core::sound::findings(&self.sound.view).into_iter().filter(|f| f.key != "weak-air" || !self.bluetooth.looking));

        self.steady = settle(std::mem::take(&mut self.steady), found, |app| self.apps.exists(app));
        let findings = self.findings();
        if let Some(e) = self.diary.moment(clock::now(), findings.first()) {
            self.note(e);
        }
        self.show(false);
    }

    fn findings(&self) -> Vec<Finding> {
        self.steady.iter().filter(|s| s.seen >= 2).map(|s| s.f.clone()).collect()
    }

    fn state(&self) -> State {
        let findings = self.findings();
        let (level, mood) = why::mood(&findings);
        let m = &self.meter;
        State {
            level,
            mood,
            findings,
            apps: self.apps.states(),
            drives: self.drives.list(),
            cores: m.cores,
            cpu: m.cpu,
            memory_total: m.memory_total,
            memory_free: m.memory_free,
            disk_total: m.home.0,
            disk_free: m.home.1,
            temperature: m.temperature,
            battery: m.battery.clone(),
            cable: self.net.cable(),
            wifi: self.wifi.clone(),
            wifi_address: self.net.wifi_address(),
            reach: self.net.reach("").0,
            brightness: m.brightness,
            sound: self.sound.view.clone(),
            bluetooth: self.bluetooth.clone(),
            screens: self.screens.clone(),
            trying: self.trying,
            updates: self.updates.view.clone(),
        }
    }

    /// Tell the desktop when something it shows has changed, and watchers
    /// every time. The numbers alone do not wake the desktop every second.
    fn show(&mut self, now: bool) {
        let s = self.state();
        let plain = |s: &State| {
            let mut s = s.clone();
            (s.cpu, s.memory_free, s.disk_free, s.temperature) = (0.0, 0, 0, None);
            if let Some(b) = &mut s.battery {
                b.minutes_left = None;
            }
            for a in &mut s.apps {
                (a.cpu, a.memory, a.packed, a.disk) = (0.0, 0, 0, 0.0);
            }
            for d in &mut s.drives {
                d.free = 0;
            }
            // the desktop only shows whether a restart changes something
            if s.updates.after_restart().is_none() {
                s.updates.stage = Default::default();
            }
            serde_json::to_string(&s).unwrap_or_default()
        };
        let news = self.sent.as_ref().is_none_or(|(old, at)| at.elapsed() > Duration::from_secs(5) || plain(old) != plain(&s));
        // Whether a stick can go must be right everywhere, not a second late.
        let kinds = |s: &State| s.drives.iter().map(|d| (d.device.clone(), std::mem::discriminant(&d.state))).collect::<Vec<_>>();
        let urgent = self.sent.as_ref().is_some_and(|(old, _)| kinds(old) != kinds(&s));
        let msg = FromSteward::State(Box::new(s.clone()));
        for c in &mut self.clients {
            if (c.desktop && news) || (c.watching && (!now || urgent)) {
                c.link.send(&msg);
            }
        }
        if news {
            self.sent = Some((s, Instant::now()));
        }
    }
}

/// What the check of the disk at the start came to, by e2fsck's exit code.
fn check_story(code: Option<i32>) -> &'static str {
    match code {
        Some(0) => "The disk has been checked and is fine.",
        Some(1..=3) => "The disk has been checked, and some damage was repaired. A file that was being written at that moment may be incomplete.",
        Some(4..=7) => {
            "The disk has been checked, and there is damage that could not be repaired without losing something. \
             Copy what matters to you somewhere else soon."
        }
        _ => "The disk could not be checked.",
    }
}

/// Believe a finding when it is seen twice; let it go when it was gone three times.
fn settle(old: Vec<Steady>, found: Vec<Finding>, exists: impl Fn(&str) -> bool) -> Vec<Steady> {
    // these are facts rather than measurements that come and go
    let fact = |f: &Finding| matches!(f.key.split(':').next(), Some("held" | "silent" | "memory" | "space"));
    let mut new: Vec<Steady> = Vec::new();
    for f in found {
        let seen = old.iter().find(|o| o.f.key == f.key).map_or(0, |o| o.seen);
        let seen = if fact(&f) { 2 } else { seen.saturating_add(1) };
        new.push(Steady { f, seen, missed: 0 });
    }
    for o in old {
        let gone = o.f.key.split_once(':').is_some_and(|(_, app)| app.contains('-') && !exists(app));
        let held = o.f.key.starts_with("held") || o.f.key.starts_with("silent");
        if o.seen >= 2 && o.missed < 2 && !gone && !held && !new.iter().any(|n| n.f.key == o.f.key) {
            new.push(Steady { missed: o.missed + 1, ..o });
        }
    }
    new.sort_by_key(|s| std::cmp::Reverse(s.f.level));
    new
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn findings_neither_flicker_nor_linger() {
        let f = |key: &str| Finding { key: key.into(), ..Default::default() };
        let shown = |s: &[Steady]| s.iter().filter(|s| s.seen >= 2).count();
        let look = |s, keys: &[&str], there: bool| settle(s, keys.iter().map(|k| f(k)).collect(), |_| there);
        let s = look(vec![], &["cpu:files-1"], true);
        assert_eq!(shown(&s), 0, "one busy second is not news");
        let s = look(s, &["cpu:files-1"], true);
        assert_eq!(shown(&s), 1);
        let s = look(look(s, &[], true), &[], true);
        assert_eq!(shown(&s), 1, "a short pause does not end it");
        let s = look(look(s, &["cpu:files-1"], true), &[], true);
        assert_eq!(shown(&s), 1, "being seen again starts the count again");
        assert_eq!(shown(&look(s, &[], false)), 0, "an app that is gone is not to blame");
        let s = look(vec![], &["held:x-1"], true);
        assert_eq!(shown(&s), 1);
        assert!(look(s, &[], true).is_empty());
        let mut s = look(look(vec![], &["cpu:files-1"], true), &["cpu:files-1"], true);
        for _ in 0..3 {
            s = look(s, &[], true);
        }
        assert!(s.is_empty());
    }
}
