//! Copying, moving and throwing away files, for the Files app. Runs on a
//! thread and reports; stops when asked.
//!
//! "Done" here means done: a copy to a stick only finishes once the stick has
//! confirmed it, and problems that can be known beforehand are told
//! beforehand, not after twenty minutes.

use crate::packed;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Debug)]
pub enum Job {
    Copy { from: Vec<PathBuf>, to: PathBuf },
    Move { from: Vec<PathBuf>, to: PathBuf },
    /// To the recycle bin if it is on the same disk as the home folder.
    Recycle(Vec<PathBuf>),
    Delete(Vec<PathBuf>),
    /// Things in the recycle bin, back to where they were.
    Restore(Vec<PathBuf>),
    /// Take out what is in a packed file, and put it next to it.
    Unpack(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Replace,
    KeepBoth,
    Skip,
}

#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Progress(Progress),
    /// Something with this name is already there. Waits for an `Answer`, and
    /// whether it goes for all others as well.
    Clash { name: String },
    /// Where the unpacked things are, and the names of those that would have
    /// ended up elsewhere, and so were left out.
    Made(PathBuf, Vec<String>),
    /// Finished; with what went wrong, if anything did.
    End(Result<(), String>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub files_left: usize,
    pub name: String,
    pub per_second: f64,
    /// Everything has been handed over; the disk is still working on it.
    pub finishing: bool,
}

pub struct Work {
    pub stop: Arc<AtomicBool>,
    pub tell: Box<dyn Fn(News) + Send>,
    pub answers: Receiver<(Answer, bool)>,
}

#[derive(Debug)]
enum Trouble {
    Stopped,
    Failed(String),
}
type Res<T> = Result<T, Trouble>;

struct Run {
    w: Work,
    p: Progress,
    always: Option<Answer>,
    /// Bytes done and when, for a speed that follows reality.
    marks: Vec<(Instant, u64)>,
    told: Instant,
}

/// Do the job on this thread, telling how it goes.
pub fn run(job: Job, w: Work) {
    let now = Instant::now();
    let mut r = Run { w, p: Progress::default(), always: None, marks: vec![(now, 0)], told: now };
    let out = match job {
        Job::Copy { from, to } => r.transfer(&from, &to, false),
        Job::Move { from, to } => r.transfer(&from, &to, true),
        Job::Recycle(v) => r.recycle(&v),
        Job::Delete(v) => v.iter().try_for_each(|p| r.delete(p)),
        Job::Restore(v) => r.restore(&v),
        Job::Unpack(p) => r.unpack(&p),
    };
    (r.w.tell)(News::End(match out {
        Ok(()) | Err(Trouble::Stopped) => Ok(()),
        Err(Trouble::Failed(s)) => Err(s),
    }));
}

/// For tests and callers without questions.
pub fn quietly(answers: Receiver<(Answer, bool)>, tell: Sender<News>) -> Work {
    Work { stop: Arc::default(), tell: Box::new(move |n| drop(tell.send(n))), answers }
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

/// What an error means to the person who was copying something.
pub fn plain(e: &std::io::Error, what: &str) -> String {
    match e.raw_os_error() {
        Some(libc::ENOSPC) | Some(libc::EDQUOT) => format!("There was no room left for “{what}”."),
        Some(libc::EACCES) | Some(libc::EPERM) => format!("You are not allowed to change “{what}”."),
        Some(libc::EROFS) => format!("“{what}” is on something that can only be read, not changed."),
        Some(libc::EIO) => format!("The disk could not read or write “{what}”. It may be damaged, or it was pulled out."),
        Some(libc::ENOENT) => format!("“{what}” is not there any more."),
        Some(libc::ENAMETOOLONG) => format!("The name “{what}” is too long."),
        Some(libc::EINVAL) => format!("The name “{what}” contains something this disk does not allow, such as ? : * or a dot at the end."),
        Some(libc::ENODEV) | Some(libc::ENXIO) | Some(libc::ESHUTDOWN) => "The disk was pulled out.".into(),
        _ => format!("Something went wrong with “{what}”: {e}"),
    }
}

fn fail<T>(r: std::io::Result<T>, p: &Path) -> Res<T> {
    r.map_err(|e| Trouble::Failed(plain(&e, &name(p))))
}

/// Total size and number of files.
pub fn measure(p: &Path) -> (u64, usize) {
    let Ok(m) = fs::symlink_metadata(p) else { return (0, 0) };
    if !m.is_dir() {
        return (m.len(), 1);
    }
    fs::read_dir(p).map_or((0, 0), |d| {
        d.flatten().map(|e| measure(&e.path())).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
    })
}

fn largest(p: &Path) -> (u64, PathBuf) {
    let Ok(m) = fs::symlink_metadata(p) else { return (0, p.into()) };
    if !m.is_dir() {
        return (m.len(), p.into());
    }
    fs::read_dir(p).map_or((0, p.into()), |d| d.flatten().map(|e| largest(&e.path())).max().unwrap_or((0, p.into())))
}

/// Free bytes where `p` is, and whether it is FAT, which cannot hold big files.
fn room(p: &Path) -> Option<(u64, bool)> {
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statfs(c.as_ptr(), &mut s) } == 0).then(|| (s.f_bavail as u64 * s.f_bsize as u64, s.f_type as u64 == 0x4d44))
}

/// A name that is still free: "photo (2).jpg".
pub fn free_name(p: &Path) -> PathBuf {
    if fs::symlink_metadata(p).is_err() {
        return p.into();
    }
    let n = name(p);
    let (stem, ext) = match n.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !p.is_dir() => (s.to_string(), format!(".{e}")),
        _ => (n, String::new()),
    };
    (2..).map(|i| p.with_file_name(format!("{stem} ({i}){ext}"))).find(|c| fs::symlink_metadata(c).is_err()).unwrap()
}

impl Run {
    fn check(&self) -> Res<()> {
        if self.w.stop.load(Relaxed) {
            Err(Trouble::Stopped)
        } else {
            Ok(())
        }
    }

    fn report(&mut self, force: bool) {
        let now = Instant::now();
        if !force && (now - self.told).as_millis() < 100 {
            return;
        }
        self.told = now;
        self.marks.push((now, self.p.done));
        while self.marks.len() > 2 && (now - self.marks[0].0).as_secs_f64() > 4.0 {
            self.marks.remove(0);
        }
        let t = (now - self.marks[0].0).as_secs_f64();
        if t > 0.3 {
            self.p.per_second = (self.p.done - self.marks[0].1) as f64 / t;
        }
        (self.w.tell)(News::Progress(self.p.clone()));
    }

    fn transfer(&mut self, from: &[PathBuf], to: &Path, moving: bool) -> Res<()> {
        let dev = fail(fs::metadata(to), to)?.dev();
        // what cannot simply be renamed has to be copied
        let mut copies = Vec::new();
        for f in from {
            let m = fail(fs::symlink_metadata(f), f)?;
            if m.is_dir() && to.starts_with(f) {
                return Err(Trouble::Failed(format!("“{}” cannot be put inside itself.", name(f))));
            }
            if moving && f.parent() == Some(to) {
                continue;
            }
            copies.push((f.clone(), moving && m.dev() == dev));
        }
        let (mut need, mut count) = (0, 0);
        for (f, _) in copies.iter().filter(|c| !c.1) {
            let (b, n) = measure(f);
            need += b;
            count += n;
        }
        if let Some((free, fat)) = room(to) {
            if need > free {
                return Err(Trouble::Failed(format!(
                    "There is not enough room: this needs {}, and there are {} free.",
                    crate::words::size(need),
                    crate::words::size(free)
                )));
            }
            let big = copies.iter().filter(|c| !c.1).map(|c| largest(&c.0)).max();
            if let Some((size, p)) = big.filter(|b| fat && b.0 > u32::MAX as u64) {
                return Err(Trouble::Failed(format!(
                    "“{}” is {}. This stick is formatted as FAT32, which cannot hold files over 4 GB, however much room is free.",
                    name(&p),
                    crate::words::size(size)
                )));
            }
        }
        (self.p.total, self.p.files_left) = (need, count);
        self.report(true);

        let mut last = None;
        for (f, rename) in &copies {
            self.check()?;
            let mut target = to.join(f.file_name().unwrap_or_default());
            if f == &target {
                target = free_name(&target); // a copy next to the original
            }
            let Some(target) = self.settle(target, fs::symlink_metadata(f).is_ok_and(|m| m.is_dir()))? else { continue };
            if *rename {
                fail(fs::rename(f, &target), f)?;
            } else {
                let kept = self.copy(f, &target)?;
                if moving && kept {
                    // only remove the original once the copy is safe
                    self.settle_down(to)?;
                    self.delete(f)?;
                }
                last = Some(());
            }
        }
        if last.is_some() && !moving {
            self.settle_down(to)?;
        }
        Ok(())
    }

    /// Wait until the disk confirms it has everything.
    fn settle_down(&mut self, to: &Path) -> Res<()> {
        self.p.finishing = true;
        self.report(true);
        let f = fail(File::open(to), to)?;
        if unsafe { libc::syncfs(f.as_raw_fd()) } != 0 {
            return fail(Err(std::io::Error::last_os_error()), to);
        }
        self.p.finishing = false;
        Ok(())
    }

    /// Where to put something, if there is something there already.
    fn settle(&mut self, target: PathBuf, dir: bool) -> Res<Option<PathBuf>> {
        let Ok(there) = fs::symlink_metadata(&target) else { return Ok(Some(target)) };
        if there.is_dir() && dir {
            return Ok(Some(target)); // folders are merged
        }
        let a = match self.always {
            Some(a) => a,
            None => {
                (self.w.tell)(News::Clash { name: name(&target) });
                let (a, all) = self.w.answers.recv().map_err(|_| Trouble::Stopped)?;
                self.check()?;
                if all {
                    self.always = Some(a);
                }
                a
            }
        };
        Ok(match a {
            Answer::Skip => None,
            Answer::KeepBoth => Some(free_name(&target)),
            Answer::Replace if there.is_dir() != dir => {
                return Err(Trouble::Failed(format!("“{}” is a folder in one place and a file in the other.", name(&target))));
            }
            Answer::Replace => Some(target),
        })
    }

    /// True if all of it was copied, with nothing skipped.
    fn copy(&mut self, from: &Path, to: &Path) -> Res<bool> {
        self.check()?;
        let m = fail(fs::symlink_metadata(from), from)?;
        if m.is_dir() {
            if fs::symlink_metadata(to).is_err() {
                fail(fs::create_dir(to), to)?;
            }
            let mut all = true;
            for e in fail(fs::read_dir(from), from)?.flatten() {
                let dir = e.file_type().is_ok_and(|t| t.is_dir());
                match self.settle(to.join(e.file_name()), dir)? {
                    Some(t) => all &= self.copy(&e.path(), &t)?,
                    None => all = false,
                }
            }
            return Ok(all);
        }
        if m.file_type().is_symlink() {
            let l = fail(fs::read_link(from), from)?;
            let _ = fs::remove_file(to);
            fail(std::os::unix::fs::symlink(l, to), to)?;
            return Ok(true);
        }
        if !m.is_file() {
            return Ok(true); // sockets and such mean nothing elsewhere
        }
        self.p.name = name(from);
        self.report(false);
        // Under another name until it is complete: half a file must never
        // look like a whole one.
        let part = free_name(&to.with_file_name(format!("{}.part", name(to))));
        let out = self.fill(from, &part, &m);
        if let Err(e) = out {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        fail(fs::rename(&part, to), to)?;
        self.p.files_left = self.p.files_left.saturating_sub(1);
        Ok(true)
    }

    fn fill(&mut self, from: &Path, part: &Path, m: &fs::Metadata) -> Res<()> {
        let mut a = fail(File::open(from), from)?;
        let mut b = fail(File::create(part), part)?;
        let mut buf = vec![0u8; 256 << 10];
        loop {
            self.check()?;
            let n = match a.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return fail(Err(e), from),
            };
            fail(b.write_all(&buf[..n]), from)?;
            self.p.done += n as u64;
            self.report(false);
        }
        let _ = b.set_permissions(m.permissions());
        if let Ok(t) = m.modified() {
            let _ = b.set_modified(t);
        }
        Ok(())
    }

    fn delete(&mut self, p: &Path) -> Res<()> {
        self.check()?;
        let m = fail(fs::symlink_metadata(p), p)?;
        if !m.is_dir() {
            return fail(fs::remove_file(p), p);
        }
        for e in fail(fs::read_dir(p), p)?.flatten() {
            self.delete(&e.path())?;
        }
        fail(fs::remove_dir(p), p)
    }

    fn recycle(&mut self, v: &[PathBuf]) -> Res<()> {
        for p in v {
            self.check()?;
            fail(recycle(p), p)?;
        }
        Ok(())
    }

    fn unpack(&mut self, from: &Path) -> Res<()> {
        let kind = packed::kind(from);
        let there = from.parent().unwrap_or(Path::new("/"));
        self.p.total = fail(fs::metadata(from), from)?.len();
        if kind == Some(packed::Kind::Zip) {
            let c = packed::look(from).map_err(Trouble::Failed)?;
            if c.locked {
                return Err(Trouble::Failed("It is locked with a password. Candor cannot open those yet.".into()));
            }
            if let Some((free, _)) = room(there).filter(|r| r.0 < c.bytes) {
                return Err(Trouble::Failed(format!(
                    "There is not enough room: unpacked it needs {}, and there are {} free.",
                    crate::words::size(c.bytes),
                    crate::words::size(free)
                )));
            }
            self.p.total = c.bytes;
        }
        self.report(true);
        // Out of sight until it is complete.
        let bare = packed::bare(from);
        let part = free_name(&there.join(format!(".{bare}.unpacking")));
        fail(fs::create_dir(&part), &there.join(&bare))?;
        let out = self.take_out(from, &part, kind == Some(packed::Kind::Zip));
        let out = out.and_then(|left_out| {
            // If all of it is in one folder, that is the one people want to
            // see. If not, nobody wants the pieces strewn all over the place.
            let top: Vec<PathBuf> = fail(fs::read_dir(&part), from)?.flatten().map(|e| e.path()).collect();
            let (what, to) = match &top[..] {
                [one] if !name(one).starts_with('.') => (one.clone(), there.join(name(one))),
                _ => (part.clone(), there.join(&bare)),
            };
            let to = free_name(&to);
            fail(fs::rename(&what, &to), &to)?;
            self.settle_down(there)?;
            (self.w.tell)(News::Made(to, left_out));
            Ok(())
        });
        let _ = fs::remove_dir_all(&part);
        out
    }

    fn take_out(&mut self, from: &Path, part: &Path, zip: bool) -> Res<Vec<String>> {
        let me = std::cell::RefCell::new(&mut *self);
        let more = |n: u64, name: Option<&str>| {
            let mut r = me.borrow_mut();
            r.p.done += n;
            if let Some(name) = name {
                r.p.name = name.into();
            }
            r.report(false);
            !r.w.stop.load(Relaxed)
        };
        let mut step = |name: &str, n: u64| more(if zip { n } else { 0 }, Some(name));
        let read = |n: u64| {
            more(if zip { 0 } else { n }, None);
        };
        let mut out = packed::Out::new(part.into(), &mut step);
        let end = packed::unpack(from, &mut out, &read);
        end.map(|()| out.left_out).map_err(|e| match e {
            packed::Trouble::Stopped => Trouble::Stopped,
            packed::Trouble::Reading(e) => Trouble::Failed(packed::plain(&e)),
            packed::Trouble::Writing(e, what) => Trouble::Failed(plain(&e, &what)),
            packed::Trouble::Said(s) => Trouble::Failed(s),
        })
    }

    fn restore(&mut self, v: &[PathBuf]) -> Res<()> {
        for p in v {
            let info = info_of(p);
            let Some((from, _)) = origin(&info) else {
                return Err(Trouble::Failed(format!("It is not known where “{}” came from. You can drag it out by copying.", name(p))));
            };
            if let Some(d) = from.parent() {
                fail(fs::create_dir_all(d), d)?;
            }
            let Some(to) = self.settle(from, p.is_dir())? else { continue };
            fail(fs::rename(p, &to), p)?;
            let _ = fs::remove_file(info);
        }
        Ok(())
    }
}

// ---- the recycle bin, laid out as other systems do it ----

pub fn bin() -> PathBuf {
    crate::settings::home().join(".local/share/Trash")
}

/// Can this go to the recycle bin, or is it on another disk?
pub fn recyclable(p: &Path) -> bool {
    let dev = |p: &Path| fs::symlink_metadata(p).map(|m| m.dev()).ok();
    dev(p).is_some() && dev(p) == dev(&crate::settings::home())
}

fn info_of(in_bin: &Path) -> PathBuf {
    bin().join("info").join(format!("{}.trashinfo", name(in_bin)))
}

/// Where something in the bin came from, and when.
pub fn origin(info: &Path) -> Option<(PathBuf, String)> {
    let t = fs::read_to_string(info).ok()?;
    let get = |k: &str| t.lines().find_map(|l| l.strip_prefix(k));
    Some((PathBuf::from(unescape(get("Path=")?)), get("DeletionDate=").unwrap_or("").to_string()))
}

pub fn origin_of(in_bin: &Path) -> Option<PathBuf> {
    origin(&info_of(in_bin)).map(|o| o.0)
}

fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

/// "%20" back to a space, and so on.
pub fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten();
        match hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn recycle(p: &Path) -> std::io::Result<()> {
    let b = bin();
    fs::create_dir_all(b.join("files"))?;
    fs::create_dir_all(b.join("info"))?;
    let to = free_name(&b.join("files").join(p.file_name().unwrap_or_default()));
    let d = crate::clock::local("Etc/UTC", crate::clock::now());
    let info = format!(
        "[Trash Info]\nPath={}\nDeletionDate={:04}-{:02}-{:02}T{:02}:{:02}:{:02}\n",
        escape(&p.to_string_lossy()),
        d.year,
        d.month,
        d.day,
        d.hour,
        d.minute,
        d.second
    );
    fs::write(info_of(&to), info)?;
    fs::rename(p, &to).inspect_err(|_| drop(fs::remove_file(info_of(&to))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn go(job: Job, answers: &[(Answer, bool)]) -> Vec<News> {
        let (at, ar) = channel();
        let (nt, nr) = channel();
        answers.iter().for_each(|a| at.send(*a).unwrap());
        run(job, quietly(ar, nt));
        nr.into_iter().collect()
    }

    fn ok(n: &[News]) -> bool {
        n.last() == Some(&News::End(Ok(())))
    }

    #[test]
    fn unpacked_things_land_where_people_look() {
        use std::io::Write;
        let d = std::env::temp_dir().join(format!("candor-unpack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let zip = |name: &str, files: &[&str]| {
            let mut z = zip::ZipWriter::new(fs::File::create(d.join(name)).unwrap());
            for f in files {
                z.start_file(*f, zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(f.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        };
        let made = |n: &[News]| n.iter().find_map(|n| if let News::Made(p, left) = n { Some((name(p), left.clone())) } else { None });

        // a folder of its own stays the only one
        zip("one.zip", &["Game/run", "Game/data/x"]);
        for want in ["Game", "Game (2)"] {
            let n = go(Job::Unpack(d.join("one.zip")), &[]);
            assert!(ok(&n), "{n:?}");
            assert_eq!(made(&n), Some((want.into(), vec![])));
            assert!(d.join(want).join("data/x").is_file());
        }
        // loose pieces get one, named after the file
        zip("many.zip", &["a", "b", "../c"]);
        assert_eq!(made(&go(Job::Unpack(d.join("many.zip")), &[])), Some(("many".into(), vec!["../c".into()])));
        assert!(d.join("many/a").is_file() && d.join("many/b").is_file() && !d.join("c").exists());

        // half a file: says so, and leaves nothing behind
        let whole = fs::read(d.join("one.zip")).unwrap();
        fs::write(d.join("half.zip"), &whole[..whole.len() / 2]).unwrap();
        assert!(matches!(go(Job::Unpack(d.join("half.zip")), &[]).last(), Some(News::End(Err(_)))));
        // stopped at once: the same
        let (_at, ar) = channel();
        let (nt, _nr) = channel();
        let w = quietly(ar, nt);
        w.stop.store(true, Relaxed);
        run(Job::Unpack(d.join("one.zip")), w);
        let mut there: Vec<String> = fs::read_dir(&d).unwrap().flatten().map(|e| name(&e.path())).collect();
        there.sort();
        assert_eq!(there, ["Game", "Game (2)", "half.zip", "many", "many.zip", "one.zip"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn copy_move_clash_and_bin() {
        // one test, because the bin belongs to the whole process
        let d = std::env::temp_dir().join(format!("candor-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("a/deep/er")).unwrap();
        fs::create_dir_all(d.join("b")).unwrap();
        std::env::set_var("HOME", &d);
        fs::write(d.join("a/one.txt"), "one").unwrap();
        fs::write(d.join("a/deep/er/two é.txt"), vec![7u8; 700_000]).unwrap();
        let (a, b) = (d.join("a"), d.join("b"));

        let n = go(Job::Copy { from: vec![a.clone()], to: b.clone() }, &[]);
        assert!(ok(&n), "{n:?}");
        assert_eq!(fs::read(b.join("a/deep/er/two é.txt")).unwrap().len(), 700_000);
        assert!(!b.join("a/one.txt.part").exists());
        assert!(n.iter().any(|x| matches!(x, News::Progress(p) if p.finishing && p.done == p.total)));

        // again: folders merge, files clash
        fs::write(a.join("one.txt"), "new").unwrap();
        let n = go(Job::Copy { from: vec![a.clone()], to: b.clone() }, &[(Answer::KeepBoth, true)]);
        assert!(ok(&n));
        assert_eq!(fs::read_to_string(b.join("a/one.txt")).unwrap(), "one");
        assert_eq!(fs::read_to_string(b.join("a/one (2).txt")).unwrap(), "new");

        // into itself
        let n = go(Job::Move { from: vec![a.clone()], to: a.join("deep") }, &[]);
        assert!(matches!(n.last(), Some(News::End(Err(_)))));
        assert!(a.join("one.txt").exists());

        // a copy in the same folder
        assert!(ok(&go(Job::Copy { from: vec![a.join("one.txt")], to: a.clone() }, &[])));
        assert!(a.join("one (2).txt").exists());

        // the bin and back
        let f = a.join("deep/er/two é.txt");
        assert!(ok(&go(Job::Recycle(vec![f.clone()]), &[])));
        assert!(!f.exists());
        let binned = bin().join("files/two é.txt");
        assert_eq!(origin_of(&binned), Some(f.clone()));
        assert!(ok(&go(Job::Restore(vec![binned]), &[])));
        assert!(f.exists() && fs::read_dir(bin().join("info")).unwrap().next().is_none());

        // stopping leaves no half files
        let (_at, ar) = channel();
        let (nt, _nr) = channel();
        let w = quietly(ar, nt);
        w.stop.store(true, Relaxed);
        run(Job::Copy { from: vec![a.join("one.txt")], to: b.clone() }, w);
        assert!(!b.join("one.txt").exists());

        assert!(ok(&go(Job::Delete(vec![a.clone()]), &[])));
        assert!(!a.exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
