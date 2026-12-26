//! The message bus that programs from elsewhere talk to each other on (D-Bus).
//! A browser that is started a second time uses it to hand the page over to
//! its first copy. Candor's own apps do without, so it only runs while there
//! are others.

use crate::sys;
use crate::USER;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PID: &str = "/run/candor/bus.pid";
pub const SOCKET: &str = "/run/user/bus";
const PROGRAM: &str = "/bin/dbus-daemon";

pub struct Bus {
    pid: i32,
    /// Nobody has needed it since then.
    idle: Option<Instant>,
}

impl Bus {
    /// The one that is there, if the steward was restarted: programs do not
    /// survive losing their bus.
    pub fn adopt() -> Bus {
        let pid = sys::read(PID).parse().ok().filter(|p: &i32| sys::read(&format!("/proc/{p}/comm")) == "dbus-daemon");
        Bus { pid: pid.unwrap_or(0), idle: None }
    }

    /// Somebody is about to need it.
    pub fn start(&mut self) {
        self.idle = None;
        if self.pid > 0 && std::path::Path::new(&format!("/proc/{}", self.pid)).exists() {
            return;
        }
        let _ = std::fs::remove_file(SOCKET);
        let mut c = Command::new(PROGRAM);
        c.args(["--config-file=/usr/share/candor/bus.conf", "--nofork", "--nopidfile"]).current_dir("/");
        c.env_clear().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        unsafe {
            c.pre_exec(|| {
                std::fs::write("/sys/fs/cgroup/desktop/cgroup.procs", "0")?;
                libc::setsid();
                libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
                libc::setgroups(0, std::ptr::null());
                if libc::setgid(USER) != 0 || libc::setuid(USER) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        self.pid = c.spawn().map_or(0, |p| p.id() as i32);
        let _ = std::fs::write(PID, self.pid.to_string());
    }

    /// `needed`: there are programs that may be using it.
    pub fn tick(&mut self, needed: bool) {
        if needed || self.pid == 0 {
            self.idle = None;
        } else if self.idle.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(20) {
            unsafe { libc::kill(self.pid, libc::SIGTERM) };
            self.pid = 0;
        }
    }

    pub fn reaped(&mut self, pid: i32) {
        if self.pid == pid {
            self.pid = 0;
        }
    }
}
