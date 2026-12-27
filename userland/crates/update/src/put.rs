//! The part that installs.

use crate::parts::{check, sha256, table, Have, Release, Sum, BLOCK};
use crate::{say, FOLDER};
use candor_core::net::hex;
use candor_core::update::{place, Boot, Place, Source, Step, Version, ABOUT, FILES, MEDIUM};
use ring::digest::{Context, SHA256};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

pub fn run() {
    crate::step_back();
    let error = work().err();
    let _ = remount(true);
    say(&Step::End { error, clock: false });
}

type Res<T> = Result<T, String>;

fn plain<T>(r: std::io::Result<T>, doing: &str) -> Res<T> {
    r.map_err(|e| match e.raw_os_error() {
        Some(libc::EIO) => format!("The disk reported an error while {doing}. It may be failing. Candor goes on as it is."),
        Some(libc::ENOSPC) => format!("The disk was full while {doing}. Candor goes on as it is."),
        _ => format!("Something went wrong while {doing}: {e}. Candor goes on as it is."),
    })
}

/// Files in that folder belong to the other process, so they are looked at
/// with suspicion: no links to elsewhere, no pipes, nothing huge.
fn theirs(name: &str, most: u64) -> Res<File> {
    let f = plain(File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(format!("{FOLDER}/{name}")), "reading what was fetched")?;
    let m = plain(f.metadata(), "reading what was fetched")?;
    if !m.is_file() || m.len() > most {
        return Err("What was fetched looks wrong. Candor goes on as it is.".into());
    }
    Ok(f)
}

fn all_of(mut f: File) -> Res<Vec<u8>> {
    let mut b = vec![];
    plain(f.read_to_end(&mut b), "reading what was fetched")?;
    Ok(b)
}

fn remount(only_read: bool) -> std::io::Result<()> {
    let at = c"/run/medium";
    let flags = libc::MS_REMOUNT | if only_read { libc::MS_RDONLY } else { 0 };
    if unsafe { libc::mount(std::ptr::null(), at.as_ptr(), std::ptr::null(), flags, std::ptr::null()) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn work() -> Res<()> {
    let here = place(&std::fs::read_to_string("/proc/cmdline").unwrap_or_default()).ok_or("Candor does not run from this PC's disk.")?;
    let r = check(&all_of(theirs("release", 1 << 20)?)?, &Source::read().keys)?;
    let now = Version::read(ABOUT).unwrap_or_default();
    if !r.version.newer_than(&now.name) {
        return Err(format!("Candor {} is no newer than this one.", r.version.name));
    }
    let sums = all_of(theirs("blocks", 16 << 20)?)?;
    if sums.len() as u64 != r.blocks.size || sha256(&sums) != r.blocks.sha256 {
        return Err("What was fetched is damaged. Candor goes on as it is, and fetches it again.".into());
    }
    let mut have = Have::default();
    FILES.iter().filter_map(|n| File::open(format!("{}/{n}", here.folder())).ok()).for_each(|f| have.add(f));
    have.add(theirs("new", 1 << 30)?);

    plain(remount(false), "opening the disk for writing")?;
    write(&r, &table(&sums), &mut have, here)
}

fn write(r: &Release, sums: &[Sum], have: &mut Have, here: Place) -> Res<()> {
    let (to, state) = (here.other().folder(), format!("{MEDIUM}/state"));
    // Before anything there is touched: it cannot be started from now on.
    plain(Boot { run: here, new: None, tried: 0 }.write(&state), "telling the boot loader")?;
    let _ = std::fs::remove_dir_all(&to);
    plain(std::fs::create_dir_all(&to), "making room")?;
    // gone for good before the room is used again
    sync(&state);

    let total: u64 = r.files.iter().map(|f| f.size).sum::<u64>().max(1);
    let (mut done, mut told) = (0, 0.0);
    let mut progress = |n: u64| {
        done += n;
        let at = done as f32 / total as f32 / 2.0;
        if at > told + 0.01 {
            told = at;
            say(&Step::Wrote(at));
        }
    };
    let mut its = sums.iter();
    for f in &r.files {
        let mut out = plain(File::create(format!("{to}/{}", f.name)), "writing the new version")?;
        let mut whole = Context::new(&SHA256);
        let mut b = vec![0; BLOCK * 64];
        let mut left = f.size;
        while left > 0 {
            let part = left.min(b.len() as u64) as usize;
            for c in b.chunks_exact_mut(BLOCK).take(part.div_ceil(BLOCK)) {
                if !its.next().is_some_and(|s| have.read(*s, c)) {
                    return Err("A piece of the new version is missing. Candor goes on as it is, and fetches it again.".into());
                }
            }
            whole.update(&b[..part]);
            plain(out.write_all(&b[..part]), "writing the new version")?;
            left -= part as u64;
            progress(part as u64);
        }
        if hex(whole.finish().as_ref()) != f.sha256 {
            return Err("What was fetched is damaged. Candor goes on as it is, and fetches it again.".into());
        }
        plain(out.sync_all(), "writing the new version")?;
    }
    let about = serde_json::to_vec(&r.version).unwrap_or_default();
    plain(File::create(format!("{to}/version.json")).and_then(|mut f| f.write_all(&about).and_then(|_| f.sync_all())), "writing the new version")?;
    sync(&state);

    // Read it back from the disk itself, not from memory.
    for f in &r.files {
        let mut a = plain(File::open(format!("{to}/{}", f.name)), "reading the new version back")?;
        unsafe { libc::posix_fadvise(a.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        let (mut whole, mut b) = (Context::new(&SHA256), vec![0; BLOCK * 64]);
        loop {
            let n = plain(a.read(&mut b), "reading the new version back")?;
            if n == 0 {
                break;
            }
            whole.update(&b[..n]);
            progress(n as u64);
        }
        if hex(whole.finish().as_ref()) != f.sha256 {
            return Err("What was read back from the disk is not what was written to it. The disk is probably failing. Save what matters to you elsewhere.".into());
        }
    }
    // Only now, with everything in its place, it gets its chance.
    plain(Boot { run: here, new: Some(here.other()), tried: 0 }.write(&state), "telling the boot loader")
}

/// Everything on the disk that `file` is on.
fn sync(file: &str) {
    if let Ok(f) = File::open(file) {
        unsafe { libc::syncfs(f.as_raw_fd()) };
    }
}
