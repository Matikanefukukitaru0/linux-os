//! Running apps. Each gets a control group of its own, and that one idea does
//! most of the work: it can be weighed, favoured, slowed, frozen and squeezed
//! as a whole, whatever processes it is made of.

use crate::sys::{self, names, read, set};
use crate::{Bell, Done, HOME, USER};
use candor_core::{windows, x11};
use candor_core::proto::{Act, AppState, RunState};
use candor_core::settings::Settings;
use candor_core::why::{AppSample, Stuck};
use std::collections::VecDeque;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const GROUP: &str = "/sys/fs/cgroup/apps";
const LOGS: &str = "/run/log/apps";

#[derive(Clone, Copy, Default)]
struct Counters {
    /// Microseconds of processor time.
    cpu: u64,
    cpu_wait: u64,
    read: u64,
    write: u64,
}

pub struct App {
    pub id: String,
    app: String,
    /// What it was opened with, if it is a program from elsewhere.
    file: Option<String>,
    /// The picture it brought.
    icon: Option<String>,
    name: String,
    pid: i32,
    run: RunState,
    slowed: bool,
    front: bool,
    visible: bool,
    open: bool,
    /// Has not opened a window yet, since then.
    starting: Option<Instant>,
    last_front: Instant,
    silent: Option<(f32, Instant)>,
    /// When we started it, unless that was before us.
    born: Option<Instant>,
    memory: u64,
    packed: u64,
    /// Recent sizes, to tell who is growing.
    sizes: VecDeque<(Instant, u64)>,
    counters: VecDeque<(Instant, Counters)>,
    /// The user said it may have this much before being held again.
    allowed: u64,
    /// Stopped for a moment, until room that is on its way has arrived.
    breather: Option<Instant>,
    /// Was doing something when it was put to sleep.
    was_busy: bool,
    /// The user ended it, so its ending is not news.
    dismissed: bool,
    /// Its main process is gone; stragglers get a moment.
    over: Option<Instant>,
}

pub struct Apps {
    list: Vec<App>,
    next: u32,
    bell: Bell,
    last_nap: Instant,
    settings: Settings,
    /// Those that play something or listen, and must not fall asleep over it.
    pub sounding: Vec<String>,
}

/// The running app a process belongs to.
pub fn of_process(pid: i32) -> Option<String> {
    let g = read(&format!("/proc/{pid}/cgroup"));
    let id = g.lines().find_map(|l| l.split("/apps/").nth(1))?;
    Some(id.split('/').next()?.to_string())
}

/// Programs from elsewhere all run as one app. They go by the name they have
/// in the Start menu, or else by their file's. Also returns their picture.
fn app_name(app: &str, file: Option<&str>) -> (String, Option<String>) {
    let Some(file) = file else { return (candor_core::apps::find(app).map_or(app.to_string(), |a| a.name.to_string()), None) };
    if let Some(i) = candor_core::installed::of_file(HOME.as_ref(), file.as_ref()) {
        return (i.name, i.icon.map(|p| p.to_string_lossy().into_owned()));
    }
    // whoever shows it takes the picture out of the program
    let own = windows::may_have_picture(file.as_ref()).then(|| file.to_string());
    (file.rsplit('/').next().unwrap_or(file).to_string(), own)
}

/// Which program it is that the app "program" is asked to run.
fn file_of(app: &str, args: &[String]) -> Option<String> {
    args.iter().find(|a| !["--go", "--anyway"].contains(&a.as_str())).filter(|_| app == "program").cloned()
}

/// The value after `key` in a "key value" file.
fn value(text: &str, key: &str) -> u64 {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(' ')?.trim().parse().ok()).unwrap_or(0)
}

/// Total stalled time in a pressure file, microseconds.
pub fn stalled(text: &str) -> u64 {
    text.lines().find(|l| l.starts_with("some")).and_then(|l| l.rsplit("total=").next()?.trim().parse().ok()).unwrap_or(0)
}

/// Bytes read and written, from io.stat.
fn moved(text: &str) -> (u64, u64) {
    let sum = |k: &str| text.split_whitespace().filter_map(|w| w.strip_prefix(k)?.parse::<u64>().ok()).sum();
    (sum("rbytes="), sum("wbytes="))
}

impl App {
    fn dir(&self) -> String {
        format!("{GROUP}/{}", self.id)
    }

    fn set(&self, file: &str, value: &str) -> bool {
        set(&format!("{}/{file}", self.dir()), value)
    }

    /// Bytes per second gained over the last two seconds or so.
    fn growth(&self) -> f64 {
        let (Some(a), Some(b)) = (self.sizes.front(), self.sizes.back()) else { return 0.0 };
        let t = (b.0 - a.0).as_secs_f64();
        if t < 0.05 {
            return 0.0;
        }
        (b.1 as f64 - a.1 as f64) / t
    }

    fn rate(&self, f: impl Fn(&Counters) -> u64) -> f64 {
        let (Some(a), Some(b)) = (self.counters.front(), self.counters.back()) else { return 0.0 };
        let t = (b.0 - a.0).as_secs_f64();
        if t < 0.2 {
            return 0.0;
        }
        f(&b.1).saturating_sub(f(&a.1)) as f64 / t
    }

    fn cpu(&self) -> f32 {
        (self.rate(|c| c.cpu) / 1e6) as f32
    }
}

impl Apps {
    /// Apps that are already running stay ours when the steward is restarted.
    pub fn adopt(bell: Bell) -> Apps {
        let mut a = Apps { list: Vec::new(), next: 1, bell, last_nap: Instant::now(), settings: crate::users_settings(), sounding: Vec::new() };
        for id in names(GROUP) {
            let Some((app, n)) = id.rsplit_once('-') else { continue };
            let Ok(n) = n.parse::<u32>() else { continue };
            a.next = a.next.max(n + 1);
            let procs = read(&format!("{GROUP}/{id}/cgroup.procs"));
            let Some(pid) = procs.lines().next().and_then(|p| p.parse().ok()) else {
                let _ = std::fs::remove_dir(format!("{GROUP}/{id}"));
                continue;
            };
            let frozen = read(&format!("{GROUP}/{id}/cgroup.freeze")) == "1";
            let app = app.to_string();
            let args: Vec<String> = read(&format!("/proc/{pid}/cmdline")).split('\0').filter(|s| !s.is_empty()).map(String::from).collect();
            a.list.push(App::new(id, file_of(&app, args.get(2..).unwrap_or(&[])), app, pid, if frozen { RunState::Napping } else { RunState::Running }));
        }
        a
    }

    /// Room that apps together cannot take, so that the rest can always work.
    /// Running into this slows them down gradually instead of killing them,
    /// and wakes us up.
    pub fn limit(&self, total: u64) {
        let keep = (total / 8).clamp(120 << 20, 1 << 30);
        set(&format!("{GROUP}/memory.high"), &total.saturating_sub(keep).to_string());
    }

    pub fn open(&mut self, app: &str, args: &[String]) -> Result<(), String> {
        if candor_core::apps::find(app).is_none() {
            return Err("There is no such app.".into());
        }
        // there is one Windows support for all Windows programs
        let id = if app == windows::HOST { windows::ITS_ID.into() } else { format!("{app}-{}", self.next) };
        if self.exists(&id) {
            return Ok(());
        }
        self.next += 1;
        let dir = format!("{GROUP}/{id}");
        std::fs::create_dir(&dir).map_err(|e| format!("The system would not make room for it: {e}"))?;
        // if memory runs out after all, take the app as a whole or not at all
        set(&format!("{dir}/memory.oom.group"), "1");
        let log = std::fs::File::create(format!("{LOGS}/{id}")).map(Stdio::from).unwrap_or(Stdio::null());
        let mut c = Command::new("/bin/candor");
        c.arg(app).args(args).current_dir(HOME).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
        c.env_clear().env("PATH", "/bin:/sbin").env("LANG", "C.UTF-8").env("HOME", HOME).env("USER", "you").env("SHELL", "/bin/sh");
        c.env("XDG_RUNTIME_DIR", "/run/user").env("WAYLAND_DISPLAY", "wayland-0").env("TZ", &self.settings.zone);
        if matches!(app, "program" | "terminal" | "windows" | "wine") {
            // what programs made for other systems ask about
            c.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", crate::bus::SOCKET));
            c.env("XDG_SESSION_TYPE", "wayland").env("XDG_DATA_DIRS", "/usr/share").env("XDG_CONFIG_DIRS", "/etc/xdg");
            c.env("ELECTRON_OZONE_PLATFORM_HINT", "wayland").env("NO_AT_BRIDGE", "1");
            // some know Wayland, and look for X11 first unless told
            c.env("QT_QPA_PLATFORM", "wayland;xcb");
            // the others find a server under a number of their own
            if let Some(n) = x11::number(&id) {
                if std::fs::create_dir(x11::PLACES).is_ok() {
                    let _ = std::fs::set_permissions(x11::PLACES, std::os::unix::fs::PermissionsExt::from_mode(0o1777));
                }
                c.env("DISPLAY", format!(":{n}")).env("_JAVA_AWT_WM_NONREPARENTING", "1");
            }
            // what 3D drawing may keep of its preparations. Without a disk, that is in memory
            c.env("MESA_SHADER_CACHE_MAX_SIZE", if std::path::Path::new("/run/candor/trying").exists() { "64M" } else { "256M" });
            if self.settings.dark {
                c.env("GTK_THEME", "Adwaita:dark");
            }
        }
        let procs = format!("{dir}/cgroup.procs");
        unsafe {
            c.pre_exec(move || {
                std::fs::write(&procs, "0")?;
                std::fs::write("/proc/self/oom_score_adj", "300")?;
                libc::setsid();
                libc::setpriority(libc::PRIO_PROCESS, 0, 0);
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
                libc::setgroups(0, std::ptr::null());
                if libc::setgid(USER) != 0 || libc::setuid(USER) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        match c.spawn() {
            Ok(p) => {
                let mut a = App::new(id, file_of(app, args), app.into(), p.id() as i32, RunState::Running);
                a.born = Some(Instant::now());
                a.starting = (app != windows::HOST).then(Instant::now);
                self.list.push(a);
                let s = self.settings.clone();
                self.weights(&s);
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::remove_dir(dir);
                Err(format!("The system refused: {e}"))
            }
        }
    }

    fn get(&mut self, id: &str) -> Option<&mut App> {
        self.list.iter_mut().find(|a| a.id == id)
    }

    pub fn exists(&self, id: &str) -> bool {
        self.list.iter().any(|a| a.id == id)
    }

    /// What stays the same about an app every time it is opened, and its name.
    pub fn who(&self, id: &str) -> Option<(String, String)> {
        self.list.iter().find(|a| a.id == id).map(|a| (a.file.clone().unwrap_or(a.app.clone()), a.name.clone()))
    }

    /// Whether there are any that may be using the message bus.
    pub fn any_from_elsewhere(&self) -> bool {
        self.list.iter().any(|a| ["program", "terminal", "windows", "wine"].contains(&a.app.as_str()))
    }

    pub fn focus(&mut self, front: Option<String>, visible: &[String], open: &[String], s: &Settings) {
        let mut wake = None;
        for a in &mut self.list {
            let is = Some(&a.id) == front.as_ref();
            if is || a.front {
                a.last_front = Instant::now();
            }
            a.front = is;
            a.visible = visible.contains(&a.id);
            a.open = open.contains(&a.id);
            if a.front || a.visible {
                a.starting = None;
            }
            if is && a.run == RunState::Napping {
                wake = Some(a.id.clone());
            }
        }
        if let Some(id) = wake {
            self.wake(&id);
        }
        self.weights(s);
    }

    /// The window in use goes first, then what can be seen, then the rest.
    pub fn weights(&mut self, s: &Settings) {
        self.settings = s.clone();
        for a in &self.list {
            // whoever is starting was just asked for, and is about to be in front
            // and Windows programs wait for what they share as for themselves
            let (cpu, io) = share(s.focus_boost, a.front || a.starting.is_some() || a.app == windows::HOST, a.visible);
            a.set("cpu.weight", &if a.slowed { 5 } else { cpu }.to_string());
            a.set("io.bfq.weight", &if a.slowed { 5 } else { io }.to_string());
        }
    }

    /// Whoever takes this long to open a window may not have one to open.
    pub fn end_starts(&mut self) {
        let mut news = false;
        for a in &mut self.list {
            // large programs from elsewhere take their time on a small PC
            let most = if a.app == "program" { 60 } else { 20 };
            news |= a.starting.take_if(|t| t.elapsed() > Duration::from_secs(most)).is_some();
        }
        if news {
            let s = self.settings.clone();
            self.weights(&s);
        }
    }

    pub fn silent(&mut self, id: &str, seconds: f32) {
        if let Some(a) = self.get(id) {
            a.silent = (seconds > 0.0).then(|| (seconds, Instant::now()));
        }
    }

    pub fn slow(&mut self, id: &str, on: bool) {
        if let Some(a) = self.get(id) {
            a.slowed = on;
            // a quarter of one core at most
            a.set("cpu.max", if on { "25000 100000" } else { "max 100000" });
        }
        let s = self.settings.clone();
        self.weights(&s);
    }

    pub fn pause(&mut self, id: &str, how: RunState) {
        let bell = self.bell.clone();
        let Some(a) = self.get(id) else { return };
        if a.run != RunState::Running {
            if how != RunState::Napping {
                a.run = how;
            }
            return;
        }
        a.was_busy = a.cpu() > 0.05;
        a.breather = None;
        a.run = how;
        a.silent = None;
        a.set("cgroup.freeze", "1");
        if how == RunState::Napping {
            // Squeezing takes a while, so not here.
            let file = format!("{}/memory.reclaim", a.dir());
            let size = a.memory;
            std::thread::spawn(move || {
                reclaim(&file, size);
                bell.ring(Done::Reclaimed);
            });
        }
    }

    pub fn wake(&mut self, id: &str) {
        if let Some(a) = self.get(id) {
            a.run = RunState::Running;
            a.breather = None;
            a.last_front = Instant::now();
            a.sizes.clear();
            a.counters.clear();
            a.set("cgroup.freeze", "0");
        }
    }

    pub fn allow_memory(&mut self, id: &str, total: u64) {
        if let Some(a) = self.get(id) {
            a.allowed = a.memory + total / 3;
        }
        self.wake(id);
    }

    pub fn end(&mut self, id: &str) {
        if let Some(a) = self.get(id) {
            a.dismissed = true;
            a.set("cgroup.kill", "1");
        }
    }

    /// How big everyone is right now. Cheap enough for many times a second.
    pub fn weigh(&mut self) {
        let now = Instant::now();
        for a in &mut self.list {
            let stat = read(&format!("{}/memory.stat", a.dir()));
            a.packed = sys::number(&format!("{}/memory.swap.current", a.dir())).unwrap_or(0);
            // what it holds, not the files the system happens to keep handy
            a.memory = value(&stat, "anon") + value(&stat, "shmem") + value(&stat, "kernel") + a.packed;
            a.sizes.push_back((now, a.memory));
            while a.sizes.len() > 2 && now - a.sizes[0].0 > Duration::from_millis(2000) {
                a.sizes.pop_front();
            }
        }
    }

    /// Put the app nobody has looked at for longest to sleep. Returns its name.
    pub fn nap_one(&mut self, urgent: bool) -> Option<String> {
        if self.last_nap.elapsed() < Duration::from_millis(700) {
            return None;
        }
        let a = self
            .list
            .iter()
            .filter(|a| a.run == RunState::Running && !a.front && a.over.is_none() && a.starting.is_none() && !["install", "browser", "windows", windows::HOST].contains(&a.app.as_str()))
            .filter(|a| !self.sounding.contains(&a.id))
            .filter(|a| (!a.visible || urgent) && a.last_front.elapsed() > Duration::from_secs(5))
            // putting something tiny to sleep gains nothing
            .filter(|a| a.memory.saturating_sub(a.packed) > 8 << 20)
            // rather someone who has nothing to do than someone in the middle of a download
            .min_by_key(|a| (a.visible, a.rate(|c| c.write) > 20_000.0, a.last_front))?;
        let (id, name) = (a.id.clone(), a.name.clone());
        self.last_nap = Instant::now();
        self.pause(&id, RunState::Napping);
        Some(name)
    }

    /// Let apps that were told to wait for room go on, once there is some or
    /// it is clear that there will not be.
    pub fn end_breathers(&mut self, free: u64, total: u64) {
        for a in &mut self.list {
            if a.breather.is_some_and(|t| free > total / 4 || t.elapsed() > Duration::from_secs(4)) {
                a.breather = None;
                a.sizes.clear();
                if a.run == RunState::Running {
                    a.set("cgroup.freeze", "0");
                }
            }
        }
    }

    pub fn any_breathers(&self) -> bool {
        self.list.iter().any(|a| a.breather.is_some())
    }

    /// Stop whoever is eating the last of the memory. Returns its name if it
    /// was put on hold for the user to decide about.
    pub fn hold_the_greedy(&mut self, free: u64, total: u64) -> Option<String> {
        let able = |a: &&App| a.run == RunState::Running && a.over.is_none() && a.memory > a.allowed && a.breather.is_none();
        let greedy = self
            .list
            .iter()
            .filter(able)
            .filter(|a| a.memory > total / 8 && a.growth() > total as f64 / 200.0)
            .max_by(|a, b| a.growth().total_cmp(&b.growth()));
        // With nothing left, size is reason enough.
        let huge = || self.list.iter().filter(able).filter(|a| free < total / 50 && a.memory > total / 3).max_by_key(|a| a.memory);
        let a = greedy.or_else(huge)?;
        let (id, name) = (a.id.clone(), a.name.clone());
        // Napping apps are being packed away right now? Then this one only has
        // to wait for that, and nobody needs to be bothered.
        let coming: u64 = self.list.iter().filter(|a| a.run == RunState::Napping).map(|a| a.memory.saturating_sub(a.packed)).sum();
        if coming > total / 6 {
            let a = self.get(&id)?;
            a.breather = Some(Instant::now());
            a.set("cgroup.freeze", "1");
            return None;
        }
        self.pause(&id, RunState::Held);
        // Pack some of it away, to give everything else room to breathe.
        let file = format!("{GROUP}/{id}/memory.reclaim");
        let bell = self.bell.clone();
        std::thread::spawn(move || {
            // Packed memory still takes some room, so look at what is really won.
            while crate::measure::memory().1 < total / 5 && set(&file, "16M swappiness=max") {}
            bell.ring(Done::Reclaimed);
        });
        Some(name)
    }

    /// With plenty of room again, let napping apps that were in the middle of
    /// something get on with it. The others sleep until they are looked at.
    pub fn wake_the_busy(&mut self, free: u64, total: u64) {
        if self.last_nap.elapsed() < Duration::from_secs(5) {
            return;
        }
        let fits = |a: &App| free.saturating_sub(a.packed) > total / 4;
        if let Some(id) = self.list.iter().find(|a| a.run == RunState::Napping && a.was_busy && fits(a)).map(|a| a.id.clone()) {
            self.last_nap = Instant::now();
            self.wake(&id);
        }
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        for a in &mut self.list {
            let d = a.dir();
            let (read_, write) = moved(&read(&format!("{d}/io.stat")));
            let c = Counters {
                cpu: value(&read(&format!("{d}/cpu.stat")), "usage_usec"),
                cpu_wait: stalled(&read(&format!("{d}/cpu.pressure"))),
                read: read_,
                write,
            };
            a.counters.push_back((now, c));
            while a.counters.len() > 2 && now - a.counters[0].0 > Duration::from_millis(3200) {
                a.counters.pop_front();
            }
            let log = format!("{LOGS}/{}", a.id);
            if std::fs::metadata(&log).is_ok_and(|m| m.len() > 1 << 20) {
                let _ = std::fs::File::options().write(true).open(&log).and_then(|f| f.set_len(0));
            }
            if a.over.is_some_and(|t| now - t > Duration::from_secs(2)) {
                a.set("cgroup.kill", "1");
            }
        }
        let before = self.list.len();
        self.list.retain(|a| {
            let gone = a.over.is_some() || !std::path::Path::new(&format!("/proc/{}", a.pid)).exists();
            let empty = read(&format!("{}/cgroup.events", a.dir())).contains("populated 0");
            if gone && empty {
                let _ = std::fs::remove_dir(a.dir());
                let _ = std::fs::remove_file(format!("{LOGS}/{}", a.id));
                return false;
            }
            true
        });
        if self.list.len() != before {
            crate::images::tidy(|id| self.exists(id));
        }
    }

    /// A child ended. If it was an app: its name, how to open it again, and
    /// the story if there is one worth telling.
    pub fn ended(&mut self, pid: i32, signal: Option<i32>, code: i32) -> Option<(String, Act, Option<(String, String)>)> {
        let a = self.list.iter_mut().find(|a| a.pid == pid)?;
        a.over = Some(Instant::now());
        if let Some(n) = x11::number(&a.id) {
            let _ = std::fs::remove_file(x11::place(n));
        }
        // a frozen straggler could not leave
        a.set("cgroup.freeze", "0");
        a.run = RunState::Running;
        let out_of_memory = value(&read(&format!("{}/memory.events", a.dir())), "oom_kill") > 0;
        let log = std::fs::read(format!("{LOGS}/{}", a.id)).unwrap_or_default();
        let log = String::from_utf8_lossy(&log[log.len().saturating_sub(4000)..]).into_owned();
        let story = if a.dismissed { None } else { candor_core::why::ending(&a.name, signal, code, out_of_memory, &last_words(&log)) };
        Some((a.name.clone(), Act::Open { app: a.app.clone(), args: a.file.iter().cloned().collect() }, story))
    }

    pub fn states(&self) -> Vec<AppState> {
        self.list
            .iter()
            .filter(|a| a.over.is_none())
            .map(|a| AppState {
                id: a.id.clone(),
                app: a.app.clone(),
                name: a.name.clone(),
                file: a.file.clone(),
                icon: a.icon.clone(),
                run: a.run,
                front: a.front,
                open: a.open,
                starting: a.starting.is_some_and(|t| t.elapsed() > Duration::from_millis(900)),
                slowed: a.slowed,
                cpu: a.cpu(),
                memory: a.memory.saturating_sub(a.packed),
                packed: a.packed,
                disk: a.rate(|c| c.read) + a.rate(|c| c.write),
            })
            .collect()
    }

    pub fn samples(&self) -> Vec<AppSample> {
        self.list
            .iter()
            .filter(|a| a.over.is_none())
            .map(|a| AppSample {
                id: a.id.clone(),
                name: a.name.clone(),
                run: a.run,
                focused: a.front,
                slowed: a.slowed,
                cpu: a.cpu(),
                memory: a.memory,
                growth: a.growth(),
                read: a.rate(|c| c.read),
                write: a.rate(|c| c.write),
                cpu_wait: (a.rate(|c| c.cpu_wait) / 1e6).min(1.0) as f32,
                silent: a.silent.map_or(0.0, |(s, at)| s + at.elapsed().as_secs_f32()),
                stuck: if a.silent.is_some() { stuck(a) } else { Stuck::Waiting },
                opening: a.opening(),
                drawing: if a.cpu() > 0.5 { drawing(a) } else { 0.0 },
            })
            .collect()
    }
}

impl App {
    fn new(id: String, file: Option<String>, app: String, pid: i32, run: RunState) -> App {
        let (name, icon) = app_name(&app, file.as_deref());
        App {
            name,
            icon,
            id,
            app,
            file,
            pid,
            run,
            slowed: false,
            front: false,
            visible: false,
            open: false,
            starting: None,
            last_front: Instant::now(),
            silent: None,
            born: None,
            memory: 0,
            packed: 0,
            sizes: VecDeque::new(),
            counters: VecDeque::new(),
            allowed: 0,
            breather: None,
            was_busy: false,
            dismissed: false,
            over: None,
        }
    }
}

impl App {
    /// A program from elsewhere that may still be getting ready: how many
    /// seconds ago it was opened.
    fn opening(&self) -> Option<f32> {
        let age = self.born?.elapsed().as_secs_f32();
        (self.file.is_some() && age < 600.0).then_some(age)
    }
}

/// Weights for the processor and the disk. They only matter when there is not
/// enough for everyone.
fn share(boost: bool, front: bool, visible: bool) -> (u32, u32) {
    match (boost, front, visible) {
        (false, ..) => (100, 100),
        (_, true, _) => (800, 500),
        (_, _, true) => (200, 100),
        _ => (30, 20),
    }
}

/// Squeeze up to `size` bytes out of a group and into compressed swap.
fn reclaim(file: &str, size: u64) {
    let mut left = size;
    while left > 0 {
        let n = left.min(16 << 20);
        if !set(file, &format!("{n} swappiness=max")) {
            break; // nothing more to be had
        }
        left -= n;
    }
}

/// Why an app does not answer, judged by what its main process is doing.
fn stuck(a: &App) -> Stuck {
    let stat = read(&format!("/proc/{}/stat", a.pid));
    let state = stat.rsplit(") ").next().and_then(|s| s.chars().next()).unwrap_or('S');
    if a.cpu() > 0.6 {
        return Stuck::Looping;
    }
    if state == 'D' {
        let avg = read(&format!("{}/memory.pressure", a.dir()));
        let avg = avg.lines().next().and_then(|l| l.split("avg10=").nth(1)?.split(' ').next()?.parse::<f32>().ok()).unwrap_or(0.0);
        return if avg > 10.0 { Stuck::Memory } else { Stuck::Disk };
    }
    Stuck::Waiting
}

/// How much of an app's processor time went into drawing 3D pictures. Mesa's
/// threads for that have a name of their own.
fn drawing(a: &App) -> f32 {
    let ticks = |t: &str| -> Option<f32> {
        let stat = read(&format!("/proc/{t}/stat"));
        let (name, rest) = stat.split_once('(')?.1.rsplit_once(") ")?;
        let mut times = name.starts_with("llvmpipe").then(|| rest.split(' ').skip(11).filter_map(|n| n.parse::<f32>().ok()))?;
        Some(times.next()? + times.next()?)
    };
    let drawn: f32 = read(&format!("{}/cgroup.threads", a.dir())).lines().filter_map(ticks).sum();
    let all = value(&read(&format!("{}/cpu.stat", a.dir())), "usage_usec") as f32 / 10_000.0;
    (drawn / all.max(1.0)).min(1.0)
}

/// The line of a crash message that says the most.
fn last_words(log: &str) -> String {
    let lines: Vec<&str> = log.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("note: run with")).collect();
    // Rust puts the reason on the line after "panicked at"
    match lines.iter().rposition(|l| l.contains("panicked at")) {
        Some(i) => lines.get(i + 1).unwrap_or(&"").to_string(),
        None => lines.last().unwrap_or(&"").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_files_are_understood() {
        assert_eq!(value("anon 123\nanon_thp 9\nshmem 5\n", "anon"), 123);
        assert_eq!(value("anon_thp 9\n", "anon"), 0);
        assert_eq!(stalled("some avg10=1.00 avg60=0.00 avg300=0.00 total=4242\nfull avg10=0 total=1\n"), 4242);
        assert_eq!(stalled(""), 0);
        assert_eq!(moved("8:0 rbytes=10 wbytes=20 rios=1\n8:16 rbytes=1 wbytes=2\n"), (11, 22));
    }

    #[test]
    fn the_window_in_use_goes_first() {
        let (front, seen, hidden) = (share(true, true, true), share(true, false, true), share(true, false, false));
        assert!(front.0 > seen.0 && seen.0 > hidden.0 && front.1 > seen.1 && seen.1 > hidden.1);
        assert_eq!(share(false, true, true), share(false, false, false));
    }

    #[test]
    fn the_reason_is_found_in_the_noise() {
        assert_eq!(last_words("hello\n\nthread 'main' panicked at src/x.rs:1:2:\nindex out of bounds\nnote: run with `RUST_BACKTRACE=1`\n"), "index out of bounds");
        assert_eq!(last_words("could not open file\n"), "could not open file");
        assert_eq!(last_words(""), "");
    }
}
