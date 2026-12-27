//! Looks after the sound server: starts it, tells it who is who, and passes
//! on what people want of it. The server has a user of its own, and that is
//! the only one who may open the sound chip. So a program can neither listen
//! nor play behind anyone's back, whatever it was written with.

use crate::{sys, USER};
use candor_core::proto::Link;
use candor_core::sound::{FromSound, Sound, ToSound, SOCKET};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const ITS_USER: u32 = 901;
const FOLDER: &str = "/data/sound";
const CAP_IPC_LOCK: u32 = 14;

pub struct Server {
    link: Option<Link>,
    pub view: Sound,
    pid: i32,
    again: Instant,
}

/// Do something with files with only the rights of the person using the PC:
/// their folders may contain traps for someone who may do everything.
fn as_user<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        libc::setfsgid(USER);
        libc::setfsuid(USER);
    }
    let r = f();
    unsafe {
        libc::setfsuid(0);
        libc::setfsgid(0);
    }
    r
}

impl Server {
    /// Take over the one that is there, if the steward was restarted, or
    /// start one.
    pub fn start() -> Server {
        let mut s = Server { link: None, view: Sound::default(), pid: 0, again: Instant::now() };
        s.connect();
        s
    }

    fn connect(&mut self) {
        self.link = UnixStream::connect(SOCKET).ok().and_then(|s| Link::new(s).ok());
        if self.link.is_none() {
            match self.launch() {
                Ok(()) => self.link = UnixStream::connect(SOCKET).ok().and_then(|s| Link::new(s).ok()),
                Err(e) => eprintln!("sound: {e}"),
            }
        }
        self.again = Instant::now() + Duration::from_secs(2);
    }

    fn launch(&mut self) -> std::io::Result<()> {
        let path = candor_core::pulse::SOCKET;
        let programs = as_user(|| {
            let folder = std::path::Path::new(path).parent().unwrap();
            let _ = std::fs::create_dir_all(folder);
            std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
            let _ = std::fs::remove_file(path);
            UnixListener::bind(path)
        })?;
        let _ = std::fs::remove_file(SOCKET);
        let control = UnixListener::bind(SOCKET)?;
        sys::chmod(SOCKET, 0o600);
        let _ = std::fs::create_dir_all(FOLDER);
        sys::chown(FOLDER, ITS_USER);
        sys::chmod(FOLDER, 0o700);

        let mut c = Command::new("/bin/candor");
        let log = std::fs::File::create("/run/log/sound").map(Stdio::from).unwrap_or(Stdio::null());
        c.arg("sound-server").current_dir("/").env_clear().stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
        let fds = [programs.as_raw_fd(), control.as_raw_fd()];
        unsafe {
            c.pre_exec(move || {
                std::fs::write("/sys/fs/cgroup/desktop/cgroup.procs", "0")?;
                libc::setsid();
                // Before everybody else, or music stutters whenever the PC is
                // busy. Helpers it starts are ordinary again.
                let p = libc::sched_param { sched_priority: 10, ..std::mem::zeroed() };
                libc::syscall(libc::SYS_sched_setscheduler, 0, libc::SCHED_RR | 0x4000_0000, &p);
                // out of the way first, in case one is where the other goes
                let high = fds.map(|f| libc::fcntl(f, libc::F_DUPFD, 20));
                libc::dup2(high[0], 3);
                libc::dup2(high[1], 4);
                for f in high {
                    libc::close(f);
                }
                sys::become_with(ITS_USER, &[CAP_IPC_LOCK])?;
                // it outlives a steward that has to be started again
                libc::prctl(libc::PR_SET_PDEATHSIG, 0);
                Ok(())
            });
        }
        self.pid = c.spawn()?.id() as i32;
        Ok(())
    }

    pub fn fd(&self) -> i32 {
        self.link.as_ref().map_or(-1, |l| l.fd())
    }

    pub fn send(&mut self, m: &ToSound) {
        if let Some(l) = &mut self.link {
            l.send(m);
        }
    }

    pub fn send_with(&mut self, m: &ToSound, file: Option<std::os::fd::OwnedFd>) {
        match (&mut self.link, file) {
            (Some(l), Some(f)) => l.send_with(m, f),
            (Some(l), None) => l.send(m),
            _ => {}
        }
    }

    pub fn news(&mut self) -> Vec<FromSound> {
        let Some(l) = &mut self.link else { return vec![] };
        l.flush();
        let v = l.receive();
        if l.closed {
            self.link = None;
            self.view = Sound::default();
        }
        v
    }

    /// True if it had to be started again.
    pub fn tick(&mut self) -> bool {
        let gone = self.link.is_none() && self.again <= Instant::now();
        if gone {
            self.connect();
            self.send(&ToSound::Look);
        }
        gone
    }

    pub fn reaped(&mut self, pid: i32) {
        if self.pid == pid {
            self.pid = 0;
            self.link = None;
            self.view = Sound::default();
            // at once, but not in circles
            self.again = Instant::now() + Duration::from_millis(500);
        }
    }

    /// Running apps that somebody would miss if they stopped.
    pub fn busy(&self) -> Vec<String> {
        use candor_core::sound::Doing;
        let playing = self.view.playing.iter().filter(|p| p.doing == Doing::Playing).map(|p| &p.id);
        playing.chain(self.view.listening.iter().map(|l| &l.id)).cloned().collect()
    }
}
