//! Thin wrappers around what the kernel offers.

use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::SeqCst};
use std::time::Duration;

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}

pub fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

pub fn number(path: &str) -> Option<u64> {
    read(path).parse().ok()
}

pub fn set(path: &str, value: &str) -> bool {
    std::fs::write(path, value).is_ok()
}

/// Load drivers, by their names or by those of the devices they are for.
pub fn modprobe(what: &[impl AsRef<std::ffi::OsStr>]) {
    let mut c = std::process::Command::new("/bin/busybox");
    let none = std::process::Stdio::null;
    c.args(["modprobe", "-q", "-a"]).args(what).stdin(none()).stdout(none()).stderr(none());
    // the main thread may have collected it already, which is as good
    let _ = c.spawn().map(|mut p| p.wait());
}

pub fn chown(path: &str, id: u32) {
    unsafe { libc::chown(c(path).as_ptr(), id, id) };
}

pub fn chmod(path: &str, mode: u32) {
    unsafe { libc::chmod(c(path).as_ptr(), mode as _) };
}

/// Names in a directory, sorted.
pub fn names(dir: &str) -> Vec<String> {
    let mut v: Vec<String> =
        std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

pub fn mount(what: &str, at: &str, kind: &str, flags: libc::c_ulong, opts: &str) -> std::io::Result<()> {
    match unsafe { libc::mount(c(what).as_ptr(), c(at).as_ptr(), c(kind).as_ptr(), flags, c(opts).as_ptr().cast()) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

pub fn unmount(at: &str, lazily: bool) -> bool {
    unsafe { libc::umount2(c(at).as_ptr(), if lazily { libc::MNT_DETACH } else { 0 }) == 0 }
}

pub fn space(path: &str) -> (u64, u64) {
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c(path).as_ptr(), &mut s) } != 0 {
        return (0, 0);
    }
    (s.f_blocks * s.f_frsize, s.f_bavail * s.f_frsize)
}

/// Write everything on the filesystem at `path` to the device. Waits for it.
pub fn sync_at(path: &str) -> bool {
    File::open(path).is_ok_and(|f| unsafe { libc::syncfs(std::os::fd::AsRawFd::as_raw_fd(&f)) == 0 })
}

pub fn poll(fds: &[(i32, i16)], wait: Duration) -> Vec<i16> {
    let mut p: Vec<libc::pollfd> = fds.iter().map(|f| libc::pollfd { fd: f.0, events: f.1, revents: 0 }).collect();
    unsafe { libc::poll(p.as_mut_ptr(), p.len() as _, wait.as_micros().div_ceil(1000) as i32) };
    p.iter().map(|p| p.revents).collect()
}

pub fn drain(fd: i32) {
    let mut b = [0u8; 8192];
    while unsafe { libc::read(fd, b.as_mut_ptr().cast(), b.len()) } > 0 {}
}

/// Kernel files that signal a change have to be read again to be re-armed.
pub fn reread(f: &File) {
    let mut f = f;
    let _ = f.seek(SeekFrom::Start(0));
    let _ = f.read_to_end(&mut Vec::new());
}

/// Be told when the kernel measures this much stalling.
pub fn psi_trigger(path: &str, what: &str) -> Option<File> {
    let mut f = File::options().read(true).write(true).open(path).ok()?;
    f.write_all(format!("{what}\0").as_bytes()).ok()?;
    Some(f)
}

pub fn uevent_socket() -> i32 {
    unsafe {
        let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, libc::NETLINK_KOBJECT_UEVENT);
        let mut a: libc::sockaddr_nl = std::mem::zeroed();
        a.nl_family = libc::AF_NETLINK as _;
        a.nl_groups = 1;
        libc::bind(fd, (&raw const a).cast(), size_of::<libc::sockaddr_nl>() as _);
        fd
    }
}

/// The process at the other end of a socket.
pub fn peer(fd: i32) -> i32 {
    let mut u = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut n = size_of::<libc::ucred>() as libc::socklen_t;
    unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut u).cast(), &mut n) };
    u.pid
}

// ---- signals ----

static SIGNAL_PIPE: AtomicI32 = AtomicI32::new(-1);
static ENDED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(s: libc::c_int) {
    if s != libc::SIGCHLD {
        ENDED.store(true, SeqCst);
    }
    unsafe { libc::write(SIGNAL_PIPE.load(SeqCst), 1u64.to_ne_bytes().as_ptr().cast(), 8) };
}

pub fn catch_signals() {
    unsafe {
        SIGNAL_PIPE.store(libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC), SeqCst);
        for s in [libc::SIGCHLD, libc::SIGTERM, libc::SIGINT] {
            let mut a: libc::sigaction = std::mem::zeroed();
            a.sa_sigaction = on_signal as extern "C" fn(_) as usize;
            a.sa_flags = libc::SA_RESTART;
            libc::sigaction(s, &a, std::ptr::null_mut());
        }
    }
}

pub fn signal_fd() -> i32 {
    SIGNAL_PIPE.load(SeqCst)
}

pub fn ended() -> bool {
    ENDED.load(SeqCst)
}

/// A child that ended: its number, the signal that ended it, its exit code.
pub fn reap() -> Option<(i32, Option<i32>, i32)> {
    let mut st = 0;
    let pid = unsafe { libc::waitpid(-1, &mut st, libc::WNOHANG) };
    (pid > 0).then(|| (pid, libc::WIFSIGNALED(st).then(|| libc::WTERMSIG(st)), if libc::WIFEXITED(st) { libc::WEXITSTATUS(st) } else { 0 }))
}

pub fn ask_init(signal: i32) {
    unsafe { libc::kill(1, signal) };
}

/// Screens and input devices belong to the person using them, and sound
/// devices to the sound server.
pub fn hand_over_devices() {
    for dir in ["/dev/dri", "/dev/input"] {
        for n in names(dir) {
            chown(&format!("{dir}/{n}"), crate::USER);
        }
    }
    // nobody but the sound server gets to these
    for n in names("/dev/snd") {
        let p = format!("/dev/snd/{n}");
        chown(&p, crate::sound::ITS_USER);
        chmod(&p, 0o600);
    }
}

/// Bring a network adapter up, so that it notices its cable.
pub fn link_up(name: &str) {
    unsafe {
        let s = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        let mut r = request(name);
        if libc::ioctl(s, libc::SIOCGIFFLAGS as _, &mut r) == 0 {
            r.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short;
            libc::ioctl(s, libc::SIOCSIFFLAGS as _, &r);
        }
        libc::close(s);
    }
}

pub fn address(name: &str) -> Option<String> {
    unsafe {
        let s = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        let mut r = request(name);
        let ok = libc::ioctl(s, libc::SIOCGIFADDR as _, &mut r) == 0;
        libc::close(s);
        let a: libc::sockaddr_in = std::mem::transmute_copy(&r.ifr_ifru.ifru_addr);
        ok.then(|| std::net::Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)).to_string())
    }
}

/// Make the kernel ask again for this neighbour's hardware address.
pub fn forget_neighbour(who: std::net::Ipv4Addr, adapter: &str) {
    unsafe {
        let s = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        let mut r: libc::arpreq = std::mem::zeroed();
        let a: *mut libc::sockaddr_in = (&raw mut r.arp_pa).cast();
        (*a).sin_family = libc::AF_INET as _;
        (*a).sin_addr.s_addr = u32::from(who).to_be();
        for (d, s) in r.arp_dev.iter_mut().zip(adapter.bytes().take(15)) {
            *d = s as _;
        }
        libc::ioctl(s, 0x8953 /* SIOCDARP */, &r);
        libc::close(s);
    }
}

unsafe fn request(name: &str) -> libc::ifreq {
    let mut r: libc::ifreq = std::mem::zeroed();
    for (d, s) in r.ifr_name.iter_mut().zip(name.bytes().take(15)) {
        *d = s as _;
    }
    r
}

pub const CAP_NET_ADMIN: u32 = 12;
pub const CAP_NET_RAW: u32 = 13;

/// End this process when the steward ends. For between fork and exec.
pub fn die_with_parent() -> std::io::Result<()> {
    match unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Become another user who may do nothing special but these few things, and
/// can never gain more. For between fork and exec.
pub fn become_with(user: u32, caps: &[u32]) -> std::io::Result<()> {
    let ok = |r: libc::c_long| if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) };
    let bits = caps.iter().fold(0u32, |b, c| b | 1 << c);
    let head: [u32; 2] = [0x2008_0522, 0]; // version 3, this process
    let sets: [u32; 6] = [bits, bits, bits, 0, 0, 0];
    unsafe {
        ok(libc::prctl(libc::PR_SET_KEEPCAPS, 1) as _)?;
        ok(libc::setgroups(0, std::ptr::null()) as _)?;
        ok(libc::setgid(user) as _)?;
        ok(libc::setuid(user) as _)?;
        ok(libc::syscall(libc::SYS_capset, head.as_ptr(), sets.as_ptr()))?;
        for c in caps {
            ok(libc::prctl(libc::PR_CAP_AMBIENT, libc::PR_CAP_AMBIENT_RAISE, *c as libc::c_ulong, 0, 0) as _)?;
        }
        ok(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) as _)?;
    }
    // changing the user forgets this, so it comes last
    die_with_parent()
}
