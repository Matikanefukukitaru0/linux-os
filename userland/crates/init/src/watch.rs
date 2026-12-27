//! Looking after the steward and the desktop, and switching off properly.

use crate::setup::{HOME, USER};
use crate::sys::{chown, log, mount, read, set, unmount};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
use std::time::{Duration, Instant};

static ASKED: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(s: libc::c_int) {
    ASKED.store(s, SeqCst);
}

struct Service {
    name: &'static str,
    user: bool,
    pid: i32,
    started: Instant,
    /// Quick failures in a row.
    bad: u32,
    again: Option<Instant>,
}

impl Service {
    fn start(&mut self) {
        let group = format!("/sys/fs/cgroup/{}/cgroup.procs", self.name);
        let log_to = std::fs::File::options()
            .create(true)
            .append(true)
            .open(format!("/run/log/{}.log", self.name))
            .map(Stdio::from)
            .unwrap_or(Stdio::null());
        let user = self.user;
        let mut c = Command::new("/bin/candor");
        c.arg(self.name).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log_to);
        c.env_clear().env("PATH", "/bin:/sbin").env("LANG", "C.UTF-8").env("XDG_RUNTIME_DIR", "/run/user");
        c.env("WAYLAND_DISPLAY", "wayland-0").env("HOME", if user { HOME } else { "/" }).env("USER", if user { "you" } else { "root" });
        if self.name == "desktop" {
            c.env("CANDOR_READY", "/run/user/desktop-ready");
        }
        unsafe {
            c.pre_exec(move || {
                let _ = std::fs::write(&group, "0");
                let _ = std::fs::write("/proc/self/oom_score_adj", "-1000");
                libc::setsid();
                libc::setpriority(libc::PRIO_PROCESS, 0, -5);
                // undo what we blocked for ourselves
                let mut none = std::mem::zeroed();
                libc::sigemptyset(&mut none);
                libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
                if user {
                    libc::setgroups(0, std::ptr::null());
                    if libc::setgid(USER) != 0 || libc::setuid(USER) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        self.started = Instant::now();
        match c.spawn() {
            Ok(p) => self.pid = p.id() as i32,
            Err(e) => {
                log(&format!("{} does not start: {e}", self.name));
                self.again = Some(Instant::now() + Duration::from_secs(1));
            }
        }
    }

    fn ended(&mut self, status: i32) {
        self.pid = 0;
        let quick = self.started.elapsed() < Duration::from_secs(10);
        self.bad = if quick { self.bad + 1 } else { 0 };
        let last = read(&format!("/run/log/{}.log", self.name)).lines().last().unwrap_or("").to_string();
        log(&format!("{} ended ({status:#x}), {} in a row: {last}", self.name, self.bad));
        self.again = Some(Instant::now() + Duration::from_millis(if self.bad > 1 { 1000 } else { 100 }));
        if self.name == "desktop" && self.bad == 5 {
            candor_shell::show_message(
                "The desktop will not start",
                &format!("Candor keeps trying, but something is wrong with the screen or the system. It says: {last}"),
            );
            self.again = Some(Instant::now() + Duration::from_secs(20));
        }
    }
}

/// Devices the desktop needs, handed to the user. New ones are the steward's job.
fn hand_over() {
    for dir in ["/dev/dri", "/dev/input"] {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            chown(&e.path().to_string_lossy(), USER);
        }
    }
}

pub fn run() -> ! {
    unsafe {
        for s in [libc::SIGUSR1, libc::SIGUSR2, libc::SIGCHLD] {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = if s == libc::SIGCHLD { on_child as extern "C" fn(_) as usize } else { on_signal as extern "C" fn(_) as usize };
            libc::sigaction(s, &sa, std::ptr::null_mut());
        }
        let mut m = std::mem::zeroed();
        libc::sigemptyset(&mut m);
        for s in [libc::SIGUSR1, libc::SIGUSR2, libc::SIGCHLD] {
            libc::sigaddset(&mut m, s);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &m, std::ptr::null_mut());
    }
    // the screen's driver may still be starting
    let wait = Instant::now();
    while !std::path::Path::new("/dev/dri/card0").exists() && wait.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    hand_over();
    let new = |name, user| Service { name, user, pid: 0, started: Instant::now(), bad: 0, again: Some(Instant::now()) };
    let mut services = [new("steward", false), new("desktop", true)];
    // A new version has this long to get a desktop up and keep it. After that,
    // and at once if the desktop keeps falling over, it was the last try.
    let trial = candor_core::update::trial(&read("/proc/cmdline")).then(Instant::now);
    let patience = Duration::from_secs(180);
    let settled = || std::path::Path::new("/run/candor/settled").exists();
    let mut serial = read("/proc/cmdline").split(' ').any(|w| w == "candor.serial").then(|| new("serial shell", false));

    loop {
        for s in &mut services {
            if s.again.is_some_and(|t| Instant::now() >= t) {
                s.again = None;
                s.start();
            }
        }
        if let Some(s) = &mut serial {
            if s.pid == 0 {
                s.pid = serial_shell();
            }
        }
        match ASKED.swap(0, SeqCst) {
            0 => {}
            s => finish(s == libc::SIGUSR2, &services),
        }
        if let Some(since) = trial.filter(|_| !settled()) {
            if since.elapsed() >= patience || services.iter().any(|s| s.bad >= 5) {
                give_up();
                finish(true, &services);
            }
        }
        let mut next = services.iter().filter_map(|s| s.again).min();
        if let Some(since) = trial.filter(|_| !settled()) {
            next = Some(next.map_or(since + patience, |n| n.min(since + patience)));
        }
        let wait = next.map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(Instant::now()));
        unsafe {
            // sleep until a signal comes in, without missing one that just did
            let mut none = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            let ts = libc::timespec { tv_sec: wait.as_secs() as _, tv_nsec: wait.subsec_nanos() as _ };
            libc::ppoll(std::ptr::null_mut(), 0, &ts, &none);
        }
        loop {
            let mut st = 0;
            let pid = unsafe { libc::waitpid(-1, &mut st, libc::WNOHANG) };
            if pid <= 0 {
                break;
            }
            if let Some(s) = services.iter_mut().find(|s| s.pid == pid) {
                s.ended(st);
            }
            if let Some(s) = serial.as_mut().filter(|s| s.pid == pid) {
                s.pid = 0;
            }
        }
    }
}

/// Tell the boot loader that this version had all the tries it gets.
fn give_up() {
    use candor_core::update::{Boot, MEDIUM, TRIES};
    log("the new version does not work here, so back to the one before");
    let state = format!("{MEDIUM}/state");
    let _ = mount("", "/run/medium", "", libc::MS_REMOUNT, "");
    if let Ok(b) = Boot::read(&state) {
        let _ = Boot { tried: TRIES, ..b }.write(&state);
    }
    let _ = mount("", "/run/medium", "", libc::MS_REMOUNT | libc::MS_RDONLY, "");
}

extern "C" fn on_child(_: libc::c_int) {}

/// A root shell on the first serial port, only when asked for at boot.
fn serial_shell() -> i32 {
    let Ok(tty) = std::fs::File::options().read(true).write(true).open("/dev/ttyS0") else { return -1 };
    let mut c = Command::new("/bin/sh");
    c.stdin(tty.try_clone().unwrap()).stdout(tty.try_clone().unwrap()).stderr(tty);
    c.env_clear().env("PATH", "/bin:/sbin").env("HOME", "/").env("TERM", "dumb").env("PS1", "candor# ");
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            libc::ioctl(0, libc::TIOCSCTTY as _, 0);
            let mut none = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
    c.spawn().map_or(-1, |p| p.id() as i32)
}

/// Switch off or restart, leaving nothing half-written.
fn finish(restart: bool, services: &[Service]) -> ! {
    log(if restart { "restarting" } else { "switching off" });
    let apps = "/sys/fs/cgroup/apps";
    for e in std::fs::read_dir(apps).into_iter().flatten().flatten() {
        let g = e.path().display().to_string();
        // paused apps have to wake up to be able to leave
        set(&format!("{g}/cgroup.freeze"), "0");
        for pid in read(&format!("{g}/cgroup.procs")).lines().filter_map(|p| p.parse().ok()) {
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end && read(&format!("{apps}/cgroup.events")).contains("populated 1") {
        std::thread::sleep(Duration::from_millis(30));
        unsafe { while libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) > 0 {} }
    }
    for s in services.iter().filter(|s| s.pid > 0) {
        unsafe { libc::kill(s.pid, libc::SIGTERM) };
    }
    std::thread::sleep(Duration::from_millis(150));
    unsafe {
        libc::kill(-1, libc::SIGKILL);
        std::thread::sleep(Duration::from_millis(100));
        while libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) > 0 {}
        libc::sync();
    }
    // most recently mounted first
    let mounts = read("/proc/mounts");
    for at in mounts.lines().rev().filter_map(|l| l.split(' ').nth(1)) {
        if at.starts_with("/media/") {
            let _ = unmount(&at.replace("\\040", " "), false);
        }
    }
    // so that the next start knows this was a proper goodbye
    let _ = std::fs::remove_file("/data/running");
    let _ = unmount("/home", false);
    if unmount("/data", false).is_err() {
        let _ = mount("", "/data", "", libc::MS_REMOUNT | libc::MS_RDONLY, "");
    }
    unsafe {
        libc::sync();
        log("all written; goodbye");
        libc::reboot(if restart { libc::RB_AUTOBOOT } else { libc::RB_POWER_OFF });
        libc::reboot(libc::RB_HALT_SYSTEM);
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}
