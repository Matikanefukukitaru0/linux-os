//! Disks and sticks: opened by themselves, and honest about what is on them.
//!
//! Three things keep the promise "safe to unplug" true:
//!  * a stick may only have about a second's worth of data waiting in memory,
//!    so an app that writes to it is held to the speed of the stick itself;
//!  * as soon as writing pauses, everything is pushed out at once;
//!  * the chip on the taskbar says "safe" only after the kernel confirmed that
//!    a full sync began after the last change, and nothing is waiting.

use crate::measure::is_real_disk;
use crate::sys::{self, mount, names, number, read, set, space, sync_at, unmount};
use crate::{Bell, Done, USER};
use candor_core::proto::{Drive, DriveState};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct Volume {
    dev: String,
    /// The whole disk it is on.
    disk: String,
    name: String,
    path: String,
    writable: bool,
    unreadable: bool,
    stick: bool,
    space: (u64, u64),
    /// Last change seen, and the beginning of the last sync that finished.
    changed: Option<Instant>,
    synced: Instant,
    syncing: bool,
    pending: u64,
    /// Entries on the kernel's list of unwritten things that a finished sync
    /// left behind: written, but not crossed off until the kernel next tidies up.
    leftover: u64,
    /// Files changed since they were last known to be safe.
    files: Vec<(String, Instant)>,
    /// Files that some program has open, with their size when last looked at.
    open: Vec<(PathBuf, u64)>,
    state: DriveState,
    limit: u64,
}

pub struct Drives {
    volumes: Vec<Volume>,
    /// Devices seen and dealt with, whether or not they became a volume.
    known: Vec<String>,
    pub notify: i32,
    bell: Bell,
    looked: Instant,
}

#[derive(Debug, PartialEq, Default)]
pub struct Contents {
    pub kind: &'static str,
    pub label: String,
}

/// What kind of filesystem is on a device, from its first few sectors.
pub fn identify(read_at: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>) -> Option<Contents> {
    let text = |b: &[u8]| {
        let s = String::from_utf8_lossy(b);
        s.split('\0').next().unwrap_or("").trim().to_string()
    };
    let b = read_at(0, 4096)?;
    if &b[3..11] == b"NTFS    " {
        return Some(Contents { kind: "ntfs3", label: String::new() });
    }
    if &b[3..11] == b"EXFAT   " {
        // the label is an entry in the root directory
        let le = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64;
        let (sector, cluster) = (1u64 << (b[108] & 15), 1u64 << (b[109] & 31));
        let root = (le(88) + le(96).saturating_sub(2) * cluster) * sector;
        let mut label = String::new();
        if let Some(d) = read_at(root, 4096) {
            if let Some(e) = d.chunks(32).take_while(|e| e[0] != 0).find(|e| e[0] == 0x83) {
                let u: Vec<u16> = e[2..].chunks(2).take((e[1] as usize).min(11)).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                label = String::from_utf16_lossy(&u);
            }
        }
        return Some(Contents { kind: "exfat", label });
    }
    let signed = b[510..512] == [0x55, 0xaa];
    if signed && (&b[82..87] == b"FAT32" || &b[54..57] == b"FAT") {
        let l = if &b[82..87] == b"FAT32" { text(&b[71..82]) } else { text(&b[43..54]) };
        return Some(Contents { kind: "vfat", label: if l == "NO NAME" { String::new() } else { l } });
    }
    if b[1080..1082] == [0x53, 0xef] {
        return Some(Contents { kind: "ext4", label: text(&b[1144..1160]) });
    }
    let iso = read_at(0x8000, 2048)?;
    if &iso[1..6] == b"CD001" {
        return Some(Contents { kind: "iso9660", label: text(&iso[40..72]) });
    }
    None
}

pub fn identify_device(dev: &str) -> Option<Contents> {
    let mut f = std::fs::File::open(format!("/dev/{dev}")).ok()?;
    identify(&mut |at, n| {
        let mut b = vec![0; n];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut b).ok()?;
        Some(b)
    })
}

/// The disk a partition is on; a whole disk is its own.
pub fn disk_of(dev: &str) -> String {
    if !std::path::Path::new(&format!("/sys/class/block/{dev}/partition")).exists() {
        return dev.into();
    }
    std::fs::canonicalize(format!("/sys/class/block/{dev}"))
        .ok()
        .and_then(|p| Some(p.parent()?.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or(dev.into())
}

pub fn partitions(disk: &str) -> Vec<String> {
    names(&format!("/sys/block/{disk}")).into_iter().filter(|n| std::path::Path::new(&format!("/sys/block/{disk}/{n}/partition")).exists()).collect()
}

/// Can it be pulled out? USB drives and memory cards.
pub fn is_stick(disk: &str) -> bool {
    if read(&format!("/sys/block/{disk}/removable")) == "1" {
        return true;
    }
    let path = std::fs::canonicalize(format!("/sys/block/{disk}")).unwrap_or_default();
    let p = path.to_string_lossy();
    p.contains("/usb") || (disk.starts_with("mmcblk") && read(&format!("/sys/block/{disk}/device/type")) == "SD")
}

pub fn model(disk: &str) -> String {
    let d = format!("/sys/block/{disk}/device");
    let (v, m) = (read(&format!("{d}/vendor")), read(&format!("{d}/model")));
    let v = if v.starts_with("0x") || v == "ATA" { String::new() } else { v };
    let s = format!("{v} {m}").split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        read(&format!("{d}/name"))
    } else {
        s
    }
}

/// The disk Candor itself was started from.
pub fn medium() -> String {
    read("/run/candor/medium")
}

fn clean(name: &str) -> String {
    let s: String = name.chars().map(|c| if c == '/' || c.is_control() { ' ' } else { c }).collect();
    s.trim().trim_start_matches('.').to_string()
}

struct Mount {
    from: String,
    at: String,
    writable: bool,
}

/// Everything under /media, from the text of /proc/mounts.
fn mounts(list: &str) -> Vec<Mount> {
    let plain = |s: &str| s.replace("\\040", " ").replace("\\043", "#").replace("\\134", "\\");
    list.lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            let (from, at, _kind, opts) = (f.next()?, f.next()?, f.next()?, f.next()?);
            at.starts_with("/media/").then(|| Mount { from: plain(from), at: plain(at), writable: opts.split(',').any(|o| o == "rw") })
        })
        .collect()
}

impl Drives {
    pub fn new(bell: Bell) -> Drives {
        // sr drives only report a new disc when they are asked now and then
        set("/sys/module/block/parameters/events_dfl_poll_msecs", "2000");
        let flags = libc::FAN_CLASS_NOTIF | libc::FAN_CLOEXEC | libc::FAN_NONBLOCK | libc::FAN_UNLIMITED_QUEUE;
        let notify = unsafe { libc::fanotify_init(flags, (libc::O_RDONLY | libc::O_LARGEFILE | libc::O_CLOEXEC) as u32) };
        // After a restart, sticks are still in use where they were. Only
        // those that were pulled out in the meantime have to go.
        for m in mounts(&read("/proc/mounts")).into_iter().rev().filter(|m| !Path::new(&m.from).exists()) {
            unmount(&m.at, true);
        }
        for d in names("/media") {
            let _ = std::fs::remove_dir(format!("/media/{d}")); // not possible while in use
        }
        Drives { volumes: Vec::new(), known: Vec::new(), notify, bell, looked: Instant::now() }
    }

    /// See which devices came and went. Returns the sticks that were pulled
    /// out while being written to, with the files that did not make it.
    pub fn scan(&mut self) -> Vec<(String, Vec<String>)> {
        self.file_events(); // the last writes may not have been heard of yet
        let mut now = Vec::new();
        let medium = medium();
        for disk in names("/sys/block").into_iter().filter(|n| is_real_disk(n)) {
            if number(&format!("/sys/block/{disk}/size")).unwrap_or(0) == 0 {
                continue; // a card reader or drive with nothing in it
            }
            let parts = partitions(&disk);
            if !medium.is_empty() && (disk == medium || parts.contains(&medium)) {
                continue;
            }
            if parts.is_empty() {
                now.push((disk.clone(), disk));
            } else {
                now.extend(parts.into_iter().map(|p| (p, disk.clone())));
            }
        }

        let mut lost = Vec::new();
        for i in (0..self.volumes.len()).rev() {
            if now.iter().any(|n| n.0 == self.volumes[i].dev) {
                continue;
            }
            let v = self.volumes.remove(i);
            if !v.path.is_empty() {
                unmount(&v.path, true);
                let _ = std::fs::remove_dir(&v.path);
            }
            if v.changed.is_some() || v.syncing || matches!(v.state, DriveState::Writing { .. }) {
                lost.push((v.name, v.files.into_iter().map(|f| f.0).collect()));
            }
        }
        self.known.retain(|k| now.iter().any(|n| n.0 == *k));

        for (dev, disk) in now {
            if self.known.contains(&dev) {
                continue;
            }
            self.known.push(dev.clone());
            // On a spinning disk or a stick, this scheduler keeps the window
            // in use responsive while something else copies.
            if !disk.starts_with("nvme") {
                set(&format!("/sys/block/{disk}/queue/scheduler"), "bfq");
            }
            let bell = self.bell.clone();
            // a worn-out stick can take many seconds to answer
            std::thread::spawn(move || {
                if let Some(v) = open(&dev, &disk) {
                    bell.ring(Done::Mounted(Box::new(v)));
                }
            });
        }
        lost
    }

    pub fn mounted(&mut self, v: Volume) {
        if v.writable {
            let c = std::ffi::CString::new(v.path.clone()).unwrap();
            unsafe {
                libc::fanotify_mark(
                    self.notify,
                    libc::FAN_MARK_ADD | libc::FAN_MARK_MOUNT,
                    libc::FAN_OPEN | libc::FAN_MODIFY | libc::FAN_CLOSE_WRITE | libc::FAN_CLOSE_NOWRITE,
                    libc::AT_FDCWD,
                    c.as_ptr(),
                )
            };
        }
        self.volumes.push(v);
    }

    /// Let go of everything on a disk, for the installer.
    pub fn release(&mut self, disk: &str) {
        for v in self.volumes.extract_if(.., |v| v.disk == disk) {
            sync_at(&v.path);
            if !v.path.is_empty() && !unmount(&v.path, false) {
                unmount(&v.path, true);
            }
            let _ = std::fs::remove_dir(&v.path);
        }
    }

    /// Someone used a file on a stick.
    pub fn file_events(&mut self) {
        self.read_events();
        // A large write is only reported once it is over, which can take many
        // seconds. The file grows all the while, though.
        for v in &mut self.volumes {
            let mut grown = Vec::new();
            for (path, size) in &mut v.open {
                let now = std::fs::metadata(&*path).map_or(*size, |m| m.len());
                if std::mem::replace(size, now) != now {
                    grown.push(file_name(path));
                }
            }
            for name in grown {
                v.wrote(name);
            }
        }
    }

    fn read_events(&mut self) {
        let mut b = [0u64; 1024];
        loop {
            let n = unsafe { libc::read(self.notify, b.as_mut_ptr().cast(), size_of_val(&b)) };
            if n <= 0 {
                return;
            }
            let mut at = 0usize;
            while at + size_of::<libc::fanotify_event_metadata>() <= n as usize {
                let e = unsafe { &*b.as_ptr().cast::<u8>().add(at).cast::<libc::fanotify_event_metadata>() };
                if e.fd >= 0 {
                    let to = std::fs::read_link(format!("/proc/self/fd/{}", e.fd)).unwrap_or_default();
                    let size = std::fs::metadata(format!("/proc/self/fd/{}", e.fd)).map_or(0, |m| m.len());
                    unsafe { libc::close(e.fd) };
                    if let Some(v) = self.volumes.iter_mut().find(|v| v.writable && !v.path.is_empty() && to.starts_with(&v.path)) {
                        if e.mask & libc::FAN_OPEN != 0 && !v.open.iter().any(|o| o.0 == to) {
                            v.open.push((to.clone(), size));
                        }
                        if e.mask & (libc::FAN_MODIFY | libc::FAN_CLOSE_WRITE) != 0 {
                            if v.state == DriveState::Safe {
                                // from this moment on it is not, so say so without delay
                                self.looked = Instant::now() - Duration::from_secs(1);
                            }
                            v.wrote(file_name(&to));
                        }
                        if e.mask & (libc::FAN_CLOSE_WRITE | libc::FAN_CLOSE_NOWRITE) != 0 {
                            v.open.retain(|o| o.0 != to);
                        }
                    }
                }
                at += e.event_len.max(24) as usize;
            }
        }
    }

    pub fn wait(&self) -> Option<Duration> {
        let w: Vec<&Volume> = self.volumes.iter().filter(|v| v.writable).collect();
        if w.is_empty() {
            return None;
        }
        let every = if w.iter().any(|v| v.state != DriveState::Safe || v.changed.is_some()) {
            100
        } else if w.iter().any(|v| !v.open.is_empty()) {
            200
        } else {
            500
        };
        Some(Duration::from_millis(every).saturating_sub(self.looked.elapsed()))
    }

    /// Bring what we know up to date. True if something visible changed.
    pub fn look(&mut self) -> bool {
        if self.wait().is_none_or(|w| w > Duration::ZERO) {
            return false;
        }
        self.file_events();
        self.looked = Instant::now();
        let mut news = false;
        for v in self.volumes.iter_mut().filter(|v| v.writable) {
            let bdi = read(&format!("/sys/block/{}/dev", v.disk));
            let stats = read(&format!("/sys/kernel/debug/bdi/{bdi}/stats"));
            v.pending = kb(&stats, "BdiWriteback:") + kb(&stats, "BdiReclaimable:");
            let now = Instant::now();
            // The numbers above are rounded per processor and may never reach
            // zero, so they are for show. Whether anything waits is counted
            // exactly, and also catches a deletion or a new folder.
            let listed = unwritten(&stats);
            v.leftover = v.leftover.min(listed);
            let waiting = listed > v.leftover;
            if waiting && v.changed.is_none() && !v.syncing {
                v.changed = Some(now);
            }
            if let Some(c) = v.changed {
                if !v.syncing && c.elapsed() > Duration::from_millis(250) {
                    v.syncing = true;
                    let (path, dev, bell, bdi) = (v.path.clone(), v.dev.clone(), self.bell.clone(), bdi.clone());
                    std::thread::spawn(move || {
                        let began = Instant::now();
                        let ok = sync_at(&path);
                        let leftover = unwritten(&read(&format!("/sys/kernel/debug/bdi/{bdi}/stats")));
                        bell.ring(Done::Synced { dev, began, ok, leftover });
                    });
                }
                // About a second's worth, as the kernel measures the stick.
                let speed = kb(&stats, "BdiWriteBandwidth:");
                let limit = speed.clamp(2 << 20, 48 << 20) >> 20 << 20;
                if limit != v.limit && (limit > v.limit * 5 / 4 || limit < v.limit * 3 / 4) {
                    v.limit = limit;
                    set(&format!("/sys/class/bdi/{bdi}/max_bytes"), &limit.to_string());
                }
            }
            let state = if v.changed.is_some() || waiting || v.syncing {
                DriveState::Writing { left: v.pending, file: v.files.iter().max_by_key(|f| f.1).map(|f| f.0.clone()) }
            } else {
                DriveState::Safe
            };
            if state != v.state {
                if state == DriveState::Safe {
                    v.space = space(&v.path);
                }
                v.state = state;
                news = true;
            }
        }
        news
    }

    pub fn synced(&mut self, dev: &str, began: Instant, ok: bool, leftover: u64) {
        let Some(v) = self.volumes.iter_mut().find(|v| v.dev == dev) else { return };
        v.syncing = false;
        if ok {
            v.synced = began;
            v.leftover = leftover;
            v.files.retain(|f| f.1 >= began);
            if v.changed.is_some_and(|c| c < began) {
                v.changed = None;
            }
        } else {
            // try again shortly, and go on saying it is not safe
            v.changed = Some(Instant::now());
        }
        self.looked = Instant::now() - Duration::from_secs(1);
    }

    pub fn list(&self) -> Vec<Drive> {
        let mut l: Vec<Drive> = self
            .volumes
            .iter()
            .map(|v| Drive {
                device: v.dev.clone(),
                name: v.name.clone(),
                path: v.path.clone(),
                total: v.space.0,
                free: v.space.1,
                state: if v.unreadable {
                    DriveState::Unreadable
                } else if !v.writable {
                    DriveState::ReadOnly
                } else {
                    v.state.clone()
                },
            })
            .collect();
        l.sort_by(|a, b| a.device.cmp(&b.device));
        l
    }

    pub fn is_stick(&self, disk: &str) -> bool {
        self.volumes.iter().any(|v| v.disk == disk && v.stick)
    }

    pub fn name_of(&self, disk: &str) -> Option<String> {
        self.volumes.iter().find(|v| v.disk == disk && v.stick).map(|v| v.name.clone())
    }
}

impl Volume {
    fn wrote(&mut self, name: String) {
        let now = Instant::now();
        self.changed = Some(now);
        match self.files.iter_mut().find(|f| f.0 == name) {
            Some(f) => f.1 = now,
            None => self.files.push((name, now)),
        }
    }
}

/// The last part of a path, also of a file that has just been deleted.
fn file_name(path: &Path) -> String {
    let n = path.file_name().unwrap_or_default().to_string_lossy();
    n.strip_suffix(" (deleted)").unwrap_or(&n).to_string()
}

fn kb(stats: &str, key: &str) -> u64 {
    stats.lines().find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024
}

/// How many files and folders have something that is not on the stick yet.
fn unwritten(stats: &str) -> u64 {
    ["b_dirty:", "b_io:", "b_more_io:"].iter().map(|k| kb(stats, k) / 1024).sum()
}

/// Runs on a thread of its own.
fn open(dev: &str, disk: &str) -> Option<Volume> {
    let stick = is_stick(disk);
    let mut v = Volume {
        dev: dev.into(),
        disk: disk.into(),
        name: String::new(),
        path: String::new(),
        writable: false,
        unreadable: false,
        stick,
        space: (number(&format!("/sys/class/block/{dev}/size")).unwrap_or(0) * 512, 0),
        changed: None,
        synced: Instant::now(),
        syncing: false,
        pending: 0,
        leftover: 0,
        files: Vec::new(),
        open: Vec::new(),
        state: DriveState::Safe,
        limit: 4 << 20,
    };
    let model = model(disk);
    let fallback = if disk.starts_with("sr") {
        "Disc".into()
    } else if stick && model.is_empty() {
        "USB stick".into()
    } else {
        model
    };
    let Some(c) = identify_device(dev) else {
        if !stick {
            return None; // swap, boot loaders and such: nothing for people
        }
        v.name = fallback;
        v.unreadable = true;
        return Some(v);
    };
    // Parts of other systems that nobody wants to see.
    if ["CANDOR-DATA", "CANDOR-BOOT", "SYSTEM", "EFI", "ESP", "SYSTEM RESERVED", "RECOVERY", "WINRE_DRV"].contains(&c.label.to_uppercase().as_str())
        || (!stick && v.space.0 < 600 << 20)
    {
        return None;
    }
    v.name = clean(&c.label);
    if v.name.is_empty() {
        v.name = clean(&fallback);
    }
    // before anything can be written
    let bdi = read(&format!("/sys/block/{disk}/dev"));
    if stick {
        set(&format!("/sys/class/bdi/{bdi}/strict_limit"), "1");
        set(&format!("/sys/class/bdi/{bdi}/max_bytes"), &v.limit.to_string());
    }
    // from before the steward restarted, perhaps with programs running from it
    let from = format!("/dev/{dev}");
    if let Some(m) = mounts(&read("/proc/mounts")).into_iter().find(|m| m.from == from) {
        v.writable = m.writable;
        v.space = space(&m.at);
        v.path = m.at;
        // nobody watched in between: only call it safe after another sync
        v.changed = v.writable.then(Instant::now);
        return Some(v);
    }
    let mut path = format!("/media/{}", v.name);
    let mut n = 2;
    while std::fs::create_dir(&path).is_err() {
        path = format!("/media/{} {n}", v.name);
        n += 1;
        if n > 50 {
            return None;
        }
    }
    let disc = c.kind == "iso9660";
    let mut flags = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOATIME;
    // Other systems on this PC can be looked at, not touched.
    if !stick || disc || read(&format!("/sys/class/block/{dev}/ro")) == "1" {
        flags |= libc::MS_RDONLY;
    }
    let owner = format!("uid={USER},gid={USER}");
    let opts = match c.kind {
        "vfat" => format!("{owner},umask=022,shortname=mixed,utf8"),
        "exfat" => format!("{owner},umask=022"),
        "ntfs3" => format!("{owner},umask=022,iocharset=utf8"),
        _ => String::new(),
    };
    let mut done = mount(&from, &path, c.kind, flags, &opts);
    if done.is_err() && flags & libc::MS_RDONLY == 0 {
        // a volume that was not closed properly can often still be read
        flags |= libc::MS_RDONLY;
        done = mount(&from, &path, c.kind, flags, &opts);
    }
    if done.is_err() {
        let _ = std::fs::remove_dir(&path);
        if !stick {
            return None;
        }
        v.unreadable = true;
        return Some(v);
    }
    v.writable = flags & libc::MS_RDONLY == 0;
    v.space = space(&path);
    v.path = path;
    if v.writable && c.kind == "ext4" {
        sys::chown(&v.path, USER);
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn made_with(tool: &str, args: &[&str], mb: u64) -> Option<Contents> {
        let path = std::env::temp_dir().join(format!("candor-{}-{}", tool.replace('/', "-"), std::process::id()));
        std::fs::File::create(&path).unwrap().set_len(mb << 20).unwrap();
        let ok = Command::new(tool).env("LC_ALL", "C.UTF-8").args(args).arg(&path).output().expect(tool).status.success();
        assert!(ok, "{tool}");
        let mut f = std::fs::File::open(&path).unwrap();
        let c = identify(&mut |at, n| {
            let mut b = vec![0; n];
            f.seek(SeekFrom::Start(at)).ok()?;
            f.read_exact(&mut b).ok()?;
            Some(b)
        });
        std::fs::remove_file(path).unwrap();
        c
    }

    #[test]
    fn sticks_in_use_are_found_again() {
        let m = mounts("media /media tmpfs rw,nosuid 0 0\n/dev/sda1 /media/MY\\040STICK vfat rw,nosuid,errors=remount-ro 0 0\n/dev/sdb /media/DISC iso9660 ro,nosuid 0 0\n");
        let m: Vec<_> = m.iter().map(|m| (m.from.as_str(), m.at.as_str(), m.writable)).collect();
        assert_eq!(m, [("/dev/sda1", "/media/MY STICK", true), ("/dev/sdb", "/media/DISC", false)]);
    }

    #[test]
    fn deleted_files_keep_their_name() {
        assert_eq!(file_name(Path::new("/media/HOLIDAY/a b/film.mp4 (deleted)")), "film.mp4");
        assert_eq!(file_name(Path::new("/media/HOLIDAY/film (1).mp4")), "film (1).mp4");
    }

    #[test]
    fn filesystems_are_recognised() {
        let is = |c: Option<Contents>, kind: &'static str, label: &str| assert_eq!(c, Some(Contents { kind, label: label.into() }));
        is(made_with("mkfs.vfat", &["-F32", "-n", "HOLIDAY"], 64), "vfat", "HOLIDAY");
        is(made_with("mkfs.vfat", &["-F16"], 32), "vfat", "");
        is(made_with("mkfs.exfat", &["-L", "Füße"], 64), "exfat", "Füße");
        is(made_with("mke2fs", &["-q", "-t", "ext4", "-L", "stuff"], 32), "ext4", "stuff");
        assert_eq!(identify(&mut |_, n| Some(vec![0; n])), None);
        assert_eq!(identify(&mut |_, _| None), None);
    }

    #[test]
    fn stats_are_read_in_bytes() {
        let s = "BdiWriteback:              12 kB\nBdiReclaimable:            4 kB\nBdiWriteBandwidth:      102400 kBps\n";
        assert_eq!(kb(s, "BdiWriteback:"), 12 << 10);
        assert_eq!(kb(s, "BdiWriteBandwidth:"), 100 << 20);
        assert_eq!(kb("", "BdiWriteback:"), 0);
        assert_eq!(unwritten("b_dirty:                     2\nb_io:                        1\nb_more_io:                   0\nb_dirty_time:                9\n"), 3);
    }
}
