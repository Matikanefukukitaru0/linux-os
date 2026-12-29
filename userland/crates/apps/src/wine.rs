//! What Windows programs have in common while any of them runs: Wine itself,
//! which lies in one file and is opened like an AppImage, its server, by which
//! they find each other, and one X server for them all.
//!
//! This runs as an app of its own, without a window. Whoever starts a Windows
//! program asks at its door first, and hears "ok" once everything is in place,
//! or else what is wrong. As long as somebody stays connected it goes on, and
//! a little longer, as the next program is often not far.

use candor_core::proto::{Act, Link, ToSteward};
use candor_core::settings::home;
use candor_core::{files, windows, words};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long it stays when nobody needs it.
const AFTER: Duration = Duration::from_secs(40);
/// The Windows folder takes this much at first, with room for what comes.
const ROOM: u64 = 150 << 20;

// ---- for those who need it ----

/// See to it that Windows programs can run. They can for as long as what this
/// returns is kept.
pub fn ready() -> Result<UnixStream, String> {
    let begun = Instant::now();
    let mut asked: Option<Instant> = None;
    let mut link = Link::connect().map_err(|e| format!("The steward does not answer: {e}"))?;
    let s = loop {
        if let Ok(s) = UnixStream::connect(windows::door()) {
            break s;
        }
        if begun.elapsed() > Duration::from_secs(20) {
            return Err("Candor's part for Windows programs does not start.".into());
        }
        // The last one may be just about to leave. Then this is not heard, so say it again.
        if asked.is_none_or(|t| t.elapsed() > Duration::from_millis(700)) {
            asked = Some(Instant::now());
            link.send(&ToSteward::Do(Act::Open { app: windows::HOST.into(), args: vec![] }));
        }
        link.flush();
        std::thread::sleep(Duration::from_millis(20));
    };
    // the first time on a slow PC takes a while
    let _ = s.set_read_timeout(Some(Duration::from_secs(300)));
    let mut said = String::new();
    let _ = BufReader::new(&s).take(4000).read_line(&mut said);
    match said.trim() {
        "ok" => Ok(s),
        "" => Err("Candor's part for Windows programs ended before it was ready.".into()),
        why => Err(why.into()),
    }
}

/// One of the programs that Wine brings along.
pub fn tool(name: &str) -> Command {
    let mut c = Command::new(windows::program("wine"));
    c.arg(name).envs(windows::environment()).stdin(Stdio::null());
    c
}

/// Whatever of it still runs has to go now.
pub fn end() {
    let server = windows::program("wineserver");
    if Path::new(&server).exists() {
        let _ = Command::new(server).args(["-k", "-w"]).envs(windows::environment()).status();
    }
}

// ---- the host ----

struct Host {
    server: Child,
    _image: std::fs::File,
}

pub fn host() {
    let door = windows::door();
    let _ = std::fs::remove_file(&door);
    let Ok(l) = UnixListener::bind(&door) else { return eprintln!("There is no room for its door.") };
    // whoever knocks meanwhile waits
    let mut host = prepare();
    let mut guests: Vec<UnixStream> = vec![];
    let mut alone = Instant::now();
    let after = if host.is_ok() { AFTER } else { Duration::from_secs(2) };
    loop {
        let mut fds: Vec<libc::pollfd> =
            [l.as_raw_fd()].into_iter().chain(guests.iter().map(|g| g.as_raw_fd())).map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 1000) };
        let mut gone = fds[1..].iter().map(|p| p.revents != 0); // they never say anything
        guests.retain(|_| !gone.next().unwrap());
        if fds[0].revents != 0 {
            if let Ok((mut s, _)) = l.accept() {
                match &host {
                    Ok(_) if s.write_all(b"ok\n").is_ok() => guests.push(s),
                    Err(why) => _ = s.write_all(format!("{}\n", why.replace('\n', " ")).as_bytes()),
                    _ => {}
                }
            }
        }
        if !guests.is_empty() {
            alone = Instant::now();
        } else if alone.elapsed() > after {
            break;
        }
        if let Ok(h) = &mut host {
            if let Ok(Some(end)) = h.server.try_wait() {
                let _ = std::fs::remove_file(&door);
                if end.success() {
                    return; // somebody has asked it to
                }
                eprintln!("Wine's server ended with {end}.");
                std::process::exit(1);
            }
        }
    }
    // from here on, others have to wait for the next one
    let _ = std::fs::remove_file(&door);
    if let Ok(mut h) = host {
        // it writes down what programs have set, and that is worth waiting for
        let _ = Command::new(windows::program("wineserver")).arg("-k").envs(windows::environment()).status();
        let begun = Instant::now();
        while matches!(h.server.try_wait(), Ok(None)) && begun.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn prepare() -> Result<Host, String> {
    let file = windows::image();
    let image = std::fs::File::open(&file).map_err(|_| "Wine is not here. Open “Windows programs” in the Start menu to get it.".to_string())?;
    crate::program::open_image(image.as_raw_fd()).map_err(|e| format!("Wine cannot be opened. {e} Remove it under “Windows programs” in the Start menu, and get it again."))?;
    let newer = furnish(&Path::new(windows::OPEN_AT).join("prefix"), &windows::place())?;

    crate::x11::attend();
    if newer {
        // It would offer to fetch things, in windows of its own. And whatever
        // it starts now would go on without them.
        let quiet = "mscoree,mshtml=;winemenubuilder.exe=d";
        let _ = tool("wineboot").arg("--update").env("WINEDLLOVERRIDES", quiet).status();
        let _ = Command::new(windows::program("wineserver")).args(["-k", "-w"]).envs(windows::environment()).status();
    }
    let mut c = Command::new(windows::program("wineserver"));
    c.args(["-f", "-p"]).envs(windows::environment()).stdin(Stdio::null());
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut server = c.spawn().map_err(|e| format!("Wine's server could not be started: {e}."))?;
    // It uses Wine's desktop, so that there is one, and what runs for that
    // belongs here, with us. See tools/windows-desk.c.
    let mut desk = tool(&windows::program("desk.exe")).stdout(Stdio::piped()).spawn().map_err(|e| format!("Wine could not be started: {e}."))?;
    let said = desk.stdout.take().unwrap();
    let (tx, listed) = channel();
    std::thread::spawn(move || {
        let mut list = String::new();
        for l in BufReader::new(said).lines().map_while(Result::ok) {
            if l.trim_end() != "." {
                list += &l;
                list.push('\n');
                continue;
            }
            if let Err(e) = candor_core::settings::write_atomically(&windows::list_file(), std::mem::take(&mut list).as_bytes()) {
                eprintln!("The list of what is installed could not be saved: {e}");
            }
            let _ = tx.send(());
        }
    });
    if let Err(e) = listed.recv_timeout(Duration::from_secs(240)) {
        let why = match server.try_wait() {
            Ok(Some(end)) => format!("Wine's server gave up at once ({end})."),
            _ if e == RecvTimeoutError::Timeout => "Wine did not get ready within four minutes, so Candor stopped it.".into(),
            _ => "Wine could not set up its desktop.".into(),
        };
        let _ = desk.kill();
        let _ = server.kill();
        return Err(why);
    }
    Ok(Host { server, _image: image })
}

// ---- its folder ----

/// Set up the C: drive, or bring what belongs to Wine in there up to date.
/// True if Wine still has to do its part of the latter.
fn furnish(from: &Path, to: &Path) -> Result<bool, String> {
    let plain = |e: std::io::Error| format!("The folder for Windows programs could not be set up. {}", files::plain(&e, "Windows"));
    let stamp = |d: &Path| std::fs::read_to_string(d.join(".update-timestamp")).unwrap_or_default();
    let new = !to.join("system.reg").exists();
    if !new && stamp(from) == stamp(to) {
        return Ok(false);
    }
    if new {
        let free = free(to);
        if free < ROOM {
            return Err(format!("There is not enough room for the C: drive that they expect: that takes {}, and {} are free.", words::size(ROOM), words::size(free)));
        }
        copy(from, to, &|_| true).map_err(plain)?;
        at_home(to).map_err(plain)?;
        // Last of all. It is there once all the rest is.
        std::fs::copy(from.join("system.reg"), to.join(".system.reg")).map_err(plain)?;
        std::fs::File::open(to).and_then(|f| if unsafe { libc::syncfs(f.as_raw_fd()) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }).map_err(plain)?;
        std::fs::rename(to.join(".system.reg"), to.join("system.reg")).map_err(plain)?;
        Ok(false)
    } else {
        // Of a newer Wine. What a program has put there in place of Wine's own
        // stays, and Wine itself sees to the registry when it finds the old stamp.
        let ours = |p: &Path| {
            let mut b = [0; 80];
            std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut b)).map_or(!p.exists(), |_| b[64..].starts_with(b"Wine "))
        };
        copy(&from.join("drive_c"), &to.join("drive_c"), &ours).map_err(plain)?;
        Ok(true)
    }
}

/// Copy a folder into another one, as far as `wanted` agrees.
fn copy(from: &Path, to: &Path, wanted: &dyn Fn(&Path) -> bool) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (a, b, kind) = (e.path(), to.join(e.file_name()), e.file_type()?);
        if kind.is_dir() {
            copy(&a, &b, wanted)?;
        } else if kind.is_symlink() {
            if b.symlink_metadata().is_err() {
                std::os::unix::fs::symlink(std::fs::read_link(&a)?, &b)?;
            }
        } else if e.file_name() != "system.reg" && wanted(&b) {
            // not into what is open in a program right now
            let _ = std::fs::remove_file(&b);
            std::fs::copy(&a, &b)?;
            let _ = std::fs::set_permissions(&b, std::os::unix::fs::PermissionsExt::from_mode(0o644));
        }
    }
    Ok(())
}

/// The folders that Windows programs save to are the ones that everybody uses.
fn at_home(to: &Path) -> std::io::Result<()> {
    let me = to.join("drive_c/users/you");
    std::fs::create_dir_all(&me)?;
    for (theirs, ours) in [("Desktop", "Desktop"), ("Documents", "Documents"), ("Downloads", "Downloads"), ("Music", "Music"), ("Pictures", "Pictures")] {
        let (p, ours): (PathBuf, PathBuf) = (me.join(theirs), home().join(ours));
        if ours.is_dir() {
            let _ = std::fs::remove_file(&p);
            let _ = std::fs::remove_dir(&p);
            if p.symlink_metadata().is_err() {
                std::os::unix::fs::symlink(&ours, &p)?;
            }
        }
    }
    Ok(())
}

/// How much fits onto the disk that this is on.
pub fn free(at: &Path) -> u64 {
    let there = at.ancestors().find(|p| p.exists()).unwrap_or(Path::new("/"));
    let Ok(c) = std::ffi::CString::new(there.as_os_str().as_encoded_bytes()) else { return 0 };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0 { s.f_bavail as u64 * s.f_frsize as u64 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_wine_only_replaces_its_own() {
        let d = std::env::temp_dir().join(format!("candor-furnish-{}", std::process::id()));
        let (from, to) = (d.join("a"), d.join("b"));
        let dll = |who: &str, what: &str| format!("{:64}{who:32}{what}", "MZ");
        let write = |p: PathBuf, s: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        let sys = "drive_c/windows/system32";
        for n in ["a.dll", "b.dll"] {
            write(from.join(sys).join(n), &dll("Wine placeholder DLL", "1"));
        }
        write(from.join("system.reg"), "fresh");
        write(from.join("user.reg"), "fresh");
        write(from.join(".update-timestamp"), "1\n");
        std::os::unix::fs::symlink("../drive_c", from.join("c:")).unwrap();
        assert!(!furnish(&from, &to).unwrap());
        assert_eq!(std::fs::read_to_string(to.join("system.reg")).unwrap(), "fresh");
        assert!(to.join("c:").symlink_metadata().unwrap().is_symlink() && !to.join(".system.reg").exists());

        write(to.join("system.reg"), "used");
        write(to.join("user.reg"), "used");
        write(to.join(sys).join("b.dll"), &dll("made by Fox", "own"));
        write(from.join(".update-timestamp"), "2\n");
        for n in ["a.dll", "b.dll", "c.dll"] {
            write(from.join(sys).join(n), &dll("Wine placeholder DLL", "2"));
        }
        assert!(furnish(&from, &to).unwrap());
        let last = |n: &str| std::fs::read_to_string(to.join(sys).join(n)).unwrap()[96..].to_string();
        assert_eq!((last("a.dll").as_str(), last("b.dll").as_str(), last("c.dll").as_str()), ("2", "own", "2"));
        for n in ["system.reg", "user.reg"] {
            assert_eq!(std::fs::read_to_string(to.join(n)).unwrap(), "used");
        }
        // Wine's own setup has something to do
        assert_eq!(std::fs::read_to_string(to.join(".update-timestamp")).unwrap(), "1\n");
        std::fs::remove_dir_all(d).unwrap();
    }
}
