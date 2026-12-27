//! Putting Candor on a disk. The steward starts a separate process for it, so
//! that whatever goes wrong there cannot take the steward along.

use crate::drives::{disk_of, identify_device, medium, model, partitions};
use crate::sys::{self, mount, names, number, read, unmount};
use candor_core::proto::{Disk, FromSteward};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const BOOT_FILES: &str = "/usr/lib/candor/boot";
const MB: u64 = 1 << 20;
/// Enough for the system, its next version, and something to work with.
const LEAST: u64 = 2 << 30;
const BOOT_SIZE: u64 = 512 * MB;

pub struct Running {
    pub pid: i32,
    out: ChildStdout,
    inbox: Vec<u8>,
    pub ended: bool,
}

pub fn start(disk: &str) -> std::io::Result<Running> {
    let mut c = Command::new("/bin/candor").args(["install-worker", disk]).stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
    let out = c.stdout.take().unwrap();
    unsafe { libc::fcntl(out.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    Ok(Running { pid: c.id() as i32, out, inbox: Vec::new(), ended: false })
}

impl Running {
    pub fn fd(&self) -> i32 {
        if self.ended {
            -1
        } else {
            self.out.as_raw_fd()
        }
    }

    pub fn read(&mut self) -> Vec<FromSteward> {
        let mut b = [0; 4096];
        loop {
            match self.out.read(&mut b) {
                Ok(0) => break,
                Ok(n) => self.inbox.extend_from_slice(&b[..n]),
                Err(_) => break,
            }
        }
        let Some(end) = self.inbox.iter().rposition(|b| *b == b'\n') else { return vec![] };
        let all: Vec<u8> = self.inbox.drain(..=end).collect();
        let v: Vec<FromSteward> = all.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect();
        self.ended |= v.iter().any(|m| matches!(m, FromSteward::InstallEnd { .. }));
        v
    }
}

/// The disks of this PC and what is on them, in words.
pub fn disks() -> Vec<Disk> {
    let from = disk_of(&medium());
    names("/sys/block")
        .into_iter()
        .filter(|n| crate::measure::is_real_disk(n) && !n.starts_with("sr") && !n.starts_with("fd"))
        .filter_map(|n| {
            let size = number(&format!("/sys/block/{n}/size")).unwrap_or(0) * 512;
            if size == 0 {
                return None;
            }
            let mut parts = partitions(&n);
            if parts.is_empty() {
                parts.push(n.clone());
            }
            let contents = parts.iter().filter_map(|p| describe(p)).collect();
            let problem = if n == from {
                Some("Candor is running from this one".to_string())
            } else if read(&format!("/sys/block/{n}/ro")) == "1" {
                Some("It is locked against writing".into())
            } else if size < LEAST {
                Some(format!("Too small: {} are needed", candor_core::words::size(LEAST)))
            } else {
                None
            };
            let name = model(&n);
            Some(Disk {
                name: if name.is_empty() { "Disk".into() } else { name },
                removable: crate::drives::is_stick(&n),
                device: n,
                size,
                contents,
                problem,
            })
        })
        .collect()
}

fn describe(dev: &str) -> Option<String> {
    let size = candor_core::words::size(number(&format!("/sys/class/block/{dev}/size")).unwrap_or(0) * 512);
    let c = identify_device(dev)?;
    let what = match (c.kind, c.label.as_str()) {
        (_, "CANDOR-DATA") => "Files kept by Candor".to_string(),
        (_, "CANDOR-BOOT") => return None,
        ("ntfs3", _) => "Windows files".into(),
        ("vfat", l) if ["EFI", "ESP", "SYSTEM"].contains(&l) => return None,
        ("ext4", "") => "Linux files".into(),
        ("ext4", l) => format!("Linux files “{l}”"),
        (_, "") => "Files".into(),
        (_, l) => format!("Files “{l}”"),
    };
    Some(format!("{what}, {size}"))
}

fn say(m: &FromSteward) {
    let mut o = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut o, m);
    let _ = o.write_all(b"\n");
    let _ = o.flush();
}

fn step(done: f32, text: &str) {
    say(&FromSteward::InstallStep { done, text: text.into() });
}

/// The installer process.
pub fn worker(disk: &str) {
    let error = work(disk).err();
    for d in ["/run/install/boot", "/run/install/data"] {
        unmount(d, true);
    }
    say(&FromSteward::InstallEnd { error });
}

type Res<T> = Result<T, String>;

fn plain<T>(r: std::io::Result<T>, doing: &str) -> Res<T> {
    r.map_err(|e| match e.raw_os_error() {
        Some(libc::EIO) => format!("The disk reported an error while {doing}. It may be failing; another disk would be safer."),
        Some(libc::ENOSPC) => format!("The disk was full while {doing}."),
        _ => format!("Something went wrong while {doing}: {e}"),
    })
}

fn work(disk: &str) -> Res<()> {
    // look again: the list the user saw may be out of date
    let d = disks().into_iter().find(|d| d.device == disk).ok_or("That disk is not there any more.")?;
    if let Some(p) = d.problem {
        return Err(p);
    }
    let dev = format!("/dev/{disk}");
    step(0.02, "Dividing the disk");
    let sector = number(&format!("/sys/block/{disk}/queue/logical_block_size")).unwrap_or(512);
    let mut f = plain(File::options().read(true).write(true).open(&dev), "opening the disk")?;
    let layout = Layout::new(d.size, sector);
    // forget old filesystems, so that nothing finds their remains
    for p in &layout.parts {
        plain(f.seek(SeekFrom::Start(p.first * sector)).and_then(|_| f.write_all(&vec![0; MB as usize])), "clearing the disk")?;
    }
    let core = plain(std::fs::read(format!("{BOOT_FILES}/core.img")), "reading the boot loader")?;
    let boot = plain(std::fs::read(format!("{BOOT_FILES}/boot.img")), "reading the boot loader")?;
    plain(layout.write(&mut f, &boot, &core), "writing the partition table")?;
    plain(f.sync_all(), "writing the partition table")?;
    const BLKRRPART: libc::c_ulong = 0x125f;
    if unsafe { libc::ioctl(f.as_raw_fd(), BLKRRPART as _) } != 0 {
        return Err("The disk is in use by something else. Restart and try again before opening anything on it.".into());
    }
    drop(f);
    let name = |n: u32| if disk.ends_with(|c: char| c.is_ascii_digit()) { format!("/dev/{disk}p{n}") } else { format!("/dev/{disk}{n}") };
    let (esp, data) = (name(2), name(3));
    let wait = Instant::now();
    while !(Path::new(&esp).exists() && Path::new(&data).exists()) {
        if wait.elapsed() > Duration::from_secs(10) {
            return Err("The new partitions did not show up. Restart and try again.".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    step(0.06, "Preparing a place for the system");
    tool("/bin/mkfs.vfat", &["-n", "CANDOR-BOOT", &esp])?;
    step(0.10, "Preparing a place for your files");
    tool("/sbin/mke2fs", &["-q", "-F", "-t", "ext4", "-m", "0", "-L", "CANDOR-DATA", &data])?;

    plain(mount_dir(&esp, "/run/install/boot", "vfat"), "opening the new system partition")?;
    let to = "/run/install/boot";
    for dir in ["candor", "candor/a", "EFI", "EFI/BOOT"] {
        plain(std::fs::create_dir(format!("{to}/{dir}")), "making folders")?;
    }
    let files = ["linux", "start.img", "system.img"];
    // from a stick, or from a disk that Candor is installed on already
    let from = &candor_core::update::place(&read("/proc/cmdline")).map_or(candor_core::update::MEDIUM.into(), |p| p.folder());
    let total: u64 = files.iter().map(|n| std::fs::metadata(format!("{from}/{n}")).map_or(0, |m| m.len())).sum();
    let mut done = 0;
    for n in files {
        let mut buf = vec![0; MB as usize];
        let mut a = plain(File::open(format!("{from}/{n}")), "reading Candor from the stick")?;
        let mut b = plain(File::create(format!("{to}/candor/a/{n}")), "copying the system")?;
        loop {
            let got = plain(a.read(&mut buf), "reading Candor from the stick")?;
            if got == 0 {
                break;
            }
            plain(b.write_all(&buf[..got]), "copying the system")?;
            done += got as u64;
            step(0.15 + 0.45 * done as f32 / total.max(1) as f32, "Copying the system");
        }
        plain(b.sync_all(), "copying the system")?;
    }
    for (a, b) in [("bootx64.efi", "EFI/BOOT/BOOTX64.EFI"), ("grub.cfg", "candor/grub.cfg"), ("menu.cfg", "candor/a/menu.cfg")] {
        plain(std::fs::copy(format!("{BOOT_FILES}/{a}"), format!("{to}/{b}")), "copying the boot loader")?;
    }
    plain(std::fs::copy(candor_core::update::ABOUT, format!("{to}/candor/a/version.json")), "copying the system")?;
    plain(candor_core::update::Boot::default().write(&format!("{to}/candor/state")), "telling the boot loader")?;
    sys::sync_at(to);

    // Read it back from the disk itself, not from memory.
    step(0.62, "Checking the copy");
    unmount(to, false);
    plain(mount_dir(&esp, to, "vfat"), "reading the copy back")?;
    for (i, n) in files.iter().enumerate() {
        let (a, b) = (format!("{from}/{n}"), format!("{to}/candor/a/{n}"));
        if !plain(same(&a, &b), "checking the copy")? {
            return Err("What was read back from the disk is not what was written to it. The disk is probably failing; please use another one.".into());
        }
        step(0.62 + 0.2 * (i + 1) as f32 / 3.0, "Checking the copy");
    }

    step(0.85, "Bringing your files and settings along");
    plain(mount_dir(&data, "/run/install/data", "ext4"), "opening the place for your files")?;
    let home = "/run/install/data/home/you";
    plain(std::fs::create_dir_all(home), "making your home folder")?;
    sys::chown(home, crate::USER);
    plain(copy_tree(Path::new(crate::HOME), Path::new(home), Some(crate::USER)), "copying your files")?;
    // what the PC has learned so far. Copies are made with the rights of the
    // original: there are passwords and keys in some of it
    for (what, doing) in [("wifi.json", "copying your Wi-Fi networks"), ("bluetooth.json", "copying your Bluetooth devices")] {
        let from = format!("/data/{what}");
        if Path::new(&from).exists() {
            plain(std::fs::copy(from, format!("/run/install/data/{what}")), doing)?;
        }
    }
    for (what, doing) in [("lib", "copying your Bluetooth devices"), ("sound", "copying your sound settings")] {
        let from = format!("/data/{what}");
        if Path::new(&from).exists() {
            plain(copy_tree(Path::new(&from), &Path::new("/run/install/data").join(what), None), doing)?;
        }
    }

    step(0.95, "Making sure everything is on the disk");
    for d in ["/run/install/data", to] {
        if !sys::sync_at(d) {
            return Err("The disk did not confirm that everything was written.".into());
        }
        unmount(d, false);
    }
    unsafe { libc::sync() };
    step(1.0, "Done");
    Ok(())
}

fn mount_dir(dev: &str, at: &str, kind: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(at)?;
    mount(dev, at, kind, 0, "")
}

fn tool(path: &str, args: &[&str]) -> Res<()> {
    let o = plain(Command::new(path).args(args).stdin(Stdio::null()).output(), "preparing the disk")?;
    if o.status.success() {
        return Ok(());
    }
    let e = String::from_utf8_lossy(&o.stderr);
    Err(format!("The disk could not be prepared: {}", e.lines().last().unwrap_or("no reason was given")))
}

fn same(a: &str, b: &str) -> std::io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    // what is still in memory proves nothing
    unsafe { libc::posix_fadvise(b.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    let (mut x, mut y) = (vec![0; MB as usize], vec![0; MB as usize]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// `owner` is who gets it, if not the one who has it now.
fn copy_tree(from: &Path, to: &Path, owner: Option<u32>) -> std::io::Result<()> {
    if owner.is_none() {
        std::fs::create_dir_all(to)?;
        let m = from.metadata()?;
        std::fs::set_permissions(to, m.permissions())?;
        sys::chown(&to.to_string_lossy(), m.uid());
    }
    for e in std::fs::read_dir(from)?.flatten() {
        let (a, b) = (e.path(), to.join(e.file_name()));
        let t = e.file_type()?;
        if t.is_dir() {
            std::fs::create_dir_all(&b)?;
            copy_tree(&a, &b, owner)?;
        } else if t.is_file() {
            std::fs::copy(&a, &b)?;
        } else {
            continue;
        }
        sys::chown(&b.to_string_lossy(), owner.unwrap_or(e.metadata()?.uid()));
    }
    Ok(())
}

// ---- the partition table ----

struct Part {
    kind: [u8; 16],
    first: u64,
    last: u64,
    name: &'static str,
}

struct Layout {
    sectors: u64,
    sector: u64,
    parts: Vec<Part>,
}

/// A GUID as text, in the byte order partition tables use.
fn guid(s: &str) -> [u8; 16] {
    let h: String = s.chars().filter(|c| *c != '-').collect();
    let mut b: [u8; 16] = std::array::from_fn(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap());
    b[0..4].reverse();
    b[4..6].reverse();
    b[6..8].reverse();
    b
}

fn random_guid() -> [u8; 16] {
    let mut b = [0u8; 16];
    let _ = File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b));
    b[7] = b[7] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    b
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for b in data {
        c ^= *b as u32;
        for _ in 0..8 {
            c = c >> 1 ^ if c & 1 != 0 { 0xEDB8_8320 } else { 0 };
        }
    }
    !c
}

impl Layout {
    fn new(size: u64, sector: u64) -> Layout {
        let mb = MB / sector;
        let sectors = size / sector;
        let boot = BOOT_SIZE / sector;
        // the copy of the table at the end needs 33 sectors; keep a whole MB
        let end = (sectors - mb) / mb * mb;
        Layout {
            sectors,
            sector,
            parts: vec![
                Part { kind: guid("21686148-6449-6E6F-744E-656564454649"), first: mb, last: mb * 2 - 1, name: "Candor starter" },
                Part { kind: guid("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"), first: mb * 2, last: mb * 2 + boot - 1, name: "Candor system" },
                Part { kind: guid("0FC63DAF-8483-4772-8E79-3D69D8477DE4"), first: mb * 2 + boot, last: end - 1, name: "Candor files" },
            ],
        }
    }

    fn header(&self, table: &[u8], id: &[u8; 16], here: u64, other: u64, table_at: u64) -> Vec<u8> {
        let mut h = Vec::new();
        h.extend(b"EFI PART");
        h.extend(0x10000u32.to_le_bytes());
        h.extend(92u32.to_le_bytes());
        h.extend([0; 8]); // checksum, filled in below; reserved
        h.extend(here.to_le_bytes());
        h.extend(other.to_le_bytes());
        let room = 2 + 16384u64.div_ceil(self.sector);
        h.extend(room.to_le_bytes());
        h.extend((self.sectors - room).to_le_bytes());
        h.extend(id);
        h.extend(table_at.to_le_bytes());
        h.extend(128u32.to_le_bytes());
        h.extend(128u32.to_le_bytes());
        h.extend(crc32(table).to_le_bytes());
        let c = crc32(&h);
        h[16..20].copy_from_slice(&c.to_le_bytes());
        h.resize(self.sector as usize, 0);
        h
    }

    /// Partition table for new PCs and old, and the boot code for old ones.
    fn write(&self, f: &mut (impl Write + Seek), boot: &[u8], core: &[u8]) -> std::io::Result<()> {
        let mut table = vec![0u8; 16384];
        for (p, e) in self.parts.iter().zip(table.chunks_mut(128)) {
            e[..16].copy_from_slice(&p.kind);
            e[16..32].copy_from_slice(&random_guid());
            e[32..40].copy_from_slice(&p.first.to_le_bytes());
            e[40..48].copy_from_slice(&p.last.to_le_bytes());
            for (i, c) in p.name.encode_utf16().enumerate() {
                e[56 + i * 2..58 + i * 2].copy_from_slice(&c.to_le_bytes());
            }
        }
        let id = random_guid();
        let rows = 16384u64.div_ceil(self.sector);
        let last = self.sectors - 1;
        let mut put = |at: u64, data: &[u8]| f.seek(SeekFrom::Start(at * self.sector)).and_then(|_| f.write_all(data));
        put(last - rows, &table)?;
        put(last, &self.header(&table, &id, last, 1, last - rows))?;
        put(2, &table)?;
        put(1, &self.header(&table, &id, 1, last, 2))?;

        // The boot code's second part, in 512-byte blocks whatever the disk's
        // sectors are, told where its own remainder lies.
        let at = self.parts[0].first * self.sector / 512;
        let mut core = core.to_vec();
        core.resize(core.len().div_ceil(512) * 512, 0);
        core[500..508].copy_from_slice(&(at + 1).to_le_bytes());
        put(self.parts[0].first, &core)?;

        let mut mbr = vec![0u8; self.sector as usize];
        mbr[..440].copy_from_slice(&boot[..440]);
        mbr[0x5c..0x64].copy_from_slice(&at.to_le_bytes());
        // trust the drive number from the BIOS less, as GRUB's own installer does
        mbr[0x66..0x68].copy_from_slice(&[0x90, 0x90]);
        // One entry over the whole disk. Marked active, because some old PCs
        // refuse to start from a disk without an active partition.
        let n = (self.sectors - 1).min(u32::MAX as u64) as u32;
        mbr[446..462].copy_from_slice(&[0x80, 0, 2, 0, 0xee, 0xff, 0xff, 0xff, 1, 0, 0, 0, 0, 0, 0, 0]);
        mbr[458..462].copy_from_slice(&n.to_le_bytes());
        mbr[510..512].copy_from_slice(&[0x55, 0xaa]);
        put(0, &mbr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_and_ids() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(guid("C12A7328-F81F-11D2-BA4B-00A0C93EC93B")[..4], [0x28, 0x73, 0x2a, 0xc1]);
    }

    #[test]
    fn other_tools_accept_the_table() {
        let path = std::env::temp_dir().join(format!("candor-gpt-{}", std::process::id()));
        let mut f = File::create(&path).unwrap();
        let size = 4u64 << 30;
        f.set_len(size + 512 * 7).unwrap(); // an odd size, as real disks have
        Layout::new(size + 512 * 7, 512).write(&mut f, &[0xeb; 512], &vec![1; 100_000]).unwrap();
        drop(f);
        let out = Command::new("sfdisk").args(["--verify", "--list"]).arg(&path).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        std::fs::remove_file(&path).unwrap();
        for want in ["No errors detected", "BIOS boot", "EFI System", "Linux filesystem"] {
            assert!(text.contains(want), "{want} missing in:\n{text}");
        }
    }
}
