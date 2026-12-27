//! An X server for the program that this process starts, but only if the
//! program asks for one: until then there is just somebody at the door.
//!
//! Each program has a server of its own. It belongs to the program's group, so
//! it sleeps, is slowed down, ends and is accounted for with the program, and
//! one program's trouble is no other's.

use candor_core::x11;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Wait at the door that `DISPLAY` names, from now until this process ends.
pub fn attend() {
    let Some(n) = std::env::var("DISPLAY").ok().and_then(|d| d.strip_prefix(':')?.parse::<u32>().ok()) else { return };
    let place = x11::place(n);
    let _ = std::fs::remove_file(&place);
    // some look for a server by its file, others by its name alone
    let name = SocketAddr::from_abstract_name(place.as_os_str().as_encoded_bytes());
    let doors = [UnixListener::bind(&place), name.and_then(|n| UnixListener::bind_addr(&n))];
    let doors: Vec<UnixListener> = doors.into_iter().filter_map(|d| d.map_err(|e| eprintln!("X11: {} is not to be had: {e}", place.display())).ok()).collect();
    if doors.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new().name("x11".into()).stack_size(128 << 10).spawn(move || {
        let mut bad = 0;
        // after this many, whoever knocks is better told that there is none
        while bad < 3 {
            let mut fds: Vec<libc::pollfd> = doors.iter().map(|d| libc::pollfd { fd: d.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, -1) };
            let began = Instant::now();
            match serve(n, &doors) {
                Ok(()) => bad = 0,
                Err(why) => {
                    eprintln!("X11: {why}");
                    bad = if began.elapsed() < Duration::from_secs(20) { bad + 1 } else { 1 };
                }
            }
        }
    });
}

/// Run a server until the last program has left it.
fn serve(n: u32, doors: &[UnixListener]) -> Result<(), String> {
    let desktop = |what: u8| {
        let mut s = UnixStream::connect(x11::door())?;
        s.write_all(&[what]).map(|()| s)
    };
    let sockets = desktop(x11::WINDOWS).and_then(|w| Ok((w, desktop(x11::PICTURES)?)));
    let (mut windows, pictures) = sockets.map_err(|e| format!("the desktop does not take an X server: {e}"))?;
    let mut chip = [0];
    windows.read_exact(&mut chip).map_err(|e| format!("the desktop does not take an X server: {e}"))?;
    // what it says is only of interest if it fails
    let mut said = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"x11".as_ptr(), libc::MFD_CLOEXEC)) });

    let mut c = Command::new(x11::SERVER);
    c.arg(format!(":{n}")).args(["-rootless", "-terminate", "5", "-wm"]).arg(windows.as_raw_fd().to_string());
    if chip[0] == 0 {
        c.arg("-shm");
    }
    for d in doors {
        c.arg("-listenfd").arg(d.as_raw_fd().to_string());
    }
    c.env_remove("WAYLAND_DISPLAY").env_remove("DISPLAY").env("WAYLAND_SOCKET", pictures.as_raw_fd().to_string());
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(said.try_clone().map(Stdio::from).unwrap_or(Stdio::null()));
    let keep: Vec<RawFd> = doors.iter().map(|d| d.as_raw_fd()).chain([windows.as_raw_fd(), pictures.as_raw_fd()]).collect();
    unsafe {
        c.pre_exec(move || {
            for fd in &keep {
                libc::fcntl(*fd, libc::F_SETFD, 0);
            }
            // when we go, so does it
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut server = c.spawn().map_err(|e| format!("{}: {e}", x11::SERVER))?;
    drop((windows, pictures));
    let end = server.wait().map_err(|e| e.to_string())?;
    if end.success() {
        return Ok(());
    }
    let mut words = String::new();
    let _ = said.seek(SeekFrom::Start(0)).and_then(|_| said.read_to_string(&mut words));
    let last: Vec<&str> = words.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    Err(format!("the X server ended with {end}: {}", last[last.len().saturating_sub(4)..].join(" / ")))
}
