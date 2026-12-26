//! Packed files (.zip, .tar.gz and their relatives): recognising them, and
//! getting out what is inside.
//!
//! They come from the internet, so nothing in them is believed: no name leads
//! out of the folder things are unpacked into, not even by way of a link.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufReader, Error, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How a file was made smaller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Squeeze {
    None,
    Gz,
    Xz,
    Bz2,
    Zst,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Zip,
    Tar(Squeeze),
    /// A single file, only made smaller.
    One(Squeeze),
    /// Known, but not to be opened here.
    Other(&'static str),
}

/// Documents and programs that are zip files inside. They are not for unpacking.
const NOT_FOR_UNPACKING: &[&str] = &[
    "docx", "docm", "dotx", "xlsx", "xlsm", "pptx", "ppsx", "odt", "ods", "odp", "odg", "epub", "jar", "apk", "xpi", "whl", "kra", "ora", "3mf", "cbz", "svgz",
];

/// What kind of packed file this is, judged by what is in it.
pub fn kind(path: &Path) -> Option<Kind> {
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    if NOT_FOR_UNPACKING.contains(&ext.as_str()) {
        return None;
    }
    // not a pipe or a device, which could keep us waiting for ever
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut f = File::open(path).ok()?;
    let mut b = [0u8; 512];
    let n = fill(&mut f, &mut b);
    let b = &b[..n];
    if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") {
        return Some(Kind::Zip);
    }
    if b.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return Some(Kind::Other("7-Zip file"));
    }
    if b.starts_with(b"Rar!\x1a\x07") {
        return Some(Kind::Other("RAR file"));
    }
    let squeeze = match b {
        [0x1f, 0x8b, 8, ..] => Squeeze::Gz,
        [0xfd, b'7', b'z', b'X', b'Z', 0, ..] => Squeeze::Xz,
        [b'B', b'Z', b'h', b'1'..=b'9', 0x31, 0x41, 0x59, 0x26, ..] => Squeeze::Bz2,
        [0x28, 0xb5, 0x2f, 0xfd, ..] => Squeeze::Zst,
        _ => return tar_block(b).then_some(Kind::Tar(Squeeze::None)),
    };
    f.seek(SeekFrom::Start(0)).ok()?;
    let mut inside = [0u8; 512];
    let n = open(BufReader::new(f), squeeze).map(|mut r| fill(&mut r, &mut inside)).unwrap_or(0);
    Some(if tar_block(&inside[..n]) { Kind::Tar(squeeze) } else { Kind::One(squeeze) })
}

fn fill(r: &mut dyn Read, b: &mut [u8]) -> usize {
    let mut n = 0;
    while n < b.len() {
        match r.read(&mut b[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    n
}

/// Whether this is how a tar file begins: its first block carries a sum of itself.
fn tar_block(b: &[u8]) -> bool {
    if b.len() < 512 || b[0] == 0 {
        return false;
    }
    let field = String::from_utf8_lossy(&b[148..156]);
    let Ok(want) = u32::from_str_radix(field.trim_matches(|c: char| c == '\0' || c.is_whitespace()), 8) else { return false };
    let sum: u32 = b[..512].iter().enumerate().map(|(i, x)| if (148..156).contains(&i) { 32 } else { *x as u32 }).sum();
    sum == want
}

/// Read what was squeezed.
pub fn open<'a>(r: impl Read + 'a, how: Squeeze) -> io::Result<Box<dyn Read + 'a>> {
    // A file can ask for as much memory as it likes to be unpacked with.
    // The best that common programs ask for is 64 MB, and rarely 256.
    const MOST: u32 = 300 << 10;
    Ok(match how {
        Squeeze::None => Box::new(r),
        Squeeze::Gz => Box::new(flate2::read::MultiGzDecoder::new(r)),
        Squeeze::Xz => Box::new(lzma_rust2::XzReader::new_mem_limit(r, true, MOST)),
        Squeeze::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(r)),
        Squeeze::Zst => Box::new(ruzstd::decoding::StreamingDecoder::new(r).map_err(|e| Error::new(ErrorKind::InvalidData, e.to_string()))?),
    })
}

/// What a zip file holds. The others would have to be read to the end first.
#[derive(Debug, PartialEq)]
pub struct Contents {
    pub files: usize,
    pub bytes: u64,
    /// It needs a password.
    pub locked: bool,
}

pub fn look(path: &Path) -> Result<Contents, String> {
    let mut z = zip::ZipArchive::new(BufReader::new(File::open(path).map_err(|e| crate::files::plain(&e, &name(path)))?)).map_err(zip_trouble)?;
    let mut c = Contents { files: 0, bytes: 0, locked: false };
    for i in 0..z.len() {
        let f = z.by_index_raw(i).map_err(zip_trouble)?;
        c.files += !f.is_dir() as usize;
        c.bytes += f.size();
        c.locked |= f.encrypted();
    }
    Ok(c)
}

fn zip_trouble(e: zip::result::ZipError) -> String {
    match e {
        zip::result::ZipError::Io(e) => plain(&e),
        zip::result::ZipError::UnsupportedArchive(what) => format!("It is packed in a way that Candor does not know ({what})."),
        _ => "It is damaged, or was not copied or downloaded to the end.".into(),
    }
}

/// What it means when reading a packed file fails.
pub fn plain(e: &Error) -> String {
    match e.kind() {
        _ if e.raw_os_error().is_some() => crate::files::plain(e, "it"),
        ErrorKind::OutOfMemory => "Unpacking it would take more memory than is sensible.".into(),
        _ => "It is damaged, or was not copied or downloaded to the end.".into(),
    }
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

/// What can go wrong.
#[derive(Debug)]
pub enum Trouble {
    /// `Out::step` said so.
    Stopped,
    /// The packed file cannot be read.
    Reading(Error),
    /// Said by the disk, about this file.
    Writing(Error, String),
    Said(String),
}

/// Where unpacked things go.
pub struct Out<'a> {
    pub root: PathBuf,
    /// Told the name of the file and the bytes that were just written. False
    /// means stop.
    pub step: &'a mut dyn FnMut(&str, u64) -> bool,
    made: BTreeSet<PathBuf>,
    /// Links are made last, so that nothing can be written through them.
    links: Vec<(PathBuf, PathBuf)>,
    /// Names that lead out of the folder, and so were not unpacked.
    pub left_out: Vec<String>,
}

impl<'a> Out<'a> {
    /// `root` has to be a folder that nobody else puts things into meanwhile.
    pub fn new(root: PathBuf, step: &'a mut dyn FnMut(&str, u64) -> bool) -> Self {
        Out { root, step, made: BTreeSet::new(), links: vec![], left_out: vec![] }
    }

    /// The place for a name, or None after making a note of one that leads elsewhere.
    fn place(&mut self, name: &str) -> Option<PathBuf> {
        let at = inside(name);
        // the folder itself is no loss
        if at.is_none() && !name.split('/').all(|p| p.is_empty() || p == ".") {
            self.left_out.push(name.chars().take(200).collect());
        }
        at
    }

    fn dir(&mut self, at: &Path) -> Result<(), Trouble> {
        if at.as_os_str().is_empty() || self.made.contains(at) {
            return Ok(());
        }
        if let Some(up) = at.parent() {
            self.dir(up)?;
        }
        let to = self.root.join(at);
        match fs::create_dir(&to) {
            Err(e) if !(e.kind() == ErrorKind::AlreadyExists && fs::symlink_metadata(&to).is_ok_and(|m| m.is_dir())) => return Err(Trouble::Writing(e, name(at))),
            _ => {}
        }
        self.made.insert(at.into());
        Ok(())
    }

    fn file(&mut self, at: &Path, from: &mut dyn Read, mode: u32, time: Option<SystemTime>) -> Result<(), Trouble> {
        self.dir(at.parent().unwrap_or(Path::new("")))?;
        let (to, n) = (self.root.join(at), name(at));
        let wrong = |e| Trouble::Writing(e, n.clone());
        if !(self.step)(&n, 0) {
            return Err(Trouble::Stopped);
        }
        if fs::symlink_metadata(&to).is_ok_and(|m| !m.is_dir()) {
            fs::remove_file(&to).map_err(wrong)?; // in there twice; the last one counts
        }
        let mut f = File::options().write(true).create_new(true).custom_flags(libc::O_NOFOLLOW).open(&to).map_err(wrong)?;
        let mut b = vec![0u8; 128 << 10];
        loop {
            let k = match from.read(&mut b) {
                Ok(0) => break,
                Ok(k) => k,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(Trouble::Reading(e)),
            };
            f.write_all(&b[..k]).map_err(wrong)?;
            if !(self.step)(&n, k as u64) {
                return Err(Trouble::Stopped);
            }
        }
        // nobody else may write to it, and it runs as nobody but its starter
        let _ = f.set_permissions(fs::Permissions::from_mode(mode & 0o755 | 0o600));
        if let Some(t) = time {
            let _ = f.set_modified(t);
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Trouble> {
        for (at, to) in std::mem::take(&mut self.links) {
            self.dir(at.parent().unwrap_or(Path::new("")))?;
            let p = self.root.join(&at);
            if fs::symlink_metadata(&p).is_err() {
                // a FAT stick has no links, and most things do without them
                let _ = std::os::unix::fs::symlink(to, p);
            }
        }
        Ok(())
    }
}

/// The place inside the folder that a name in a packed file stands for. None
/// if it leads elsewhere.
fn inside(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            p if p.contains('\0') => return None,
            p => out.push(p),
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

pub fn untar(from: impl Read, how: Squeeze, out: &mut Out) -> Result<(), Trouble> {
    let mut t = tar::Archive::new(open(from, how).map_err(Trouble::Reading)?);
    let mut any = false;
    for e in t.entries().map_err(Trouble::Reading)? {
        let mut e = e.map_err(Trouble::Reading)?;
        any = true;
        let Some(at) = out.place(&String::from_utf8_lossy(&e.path_bytes())) else { continue };
        let h = e.header();
        let mode = h.mode().unwrap_or(0o644);
        let time = h.mtime().ok().map(|t| SystemTime::UNIX_EPOCH + Duration::from_secs(t.min(1 << 40)));
        use tar::EntryType as T;
        match h.entry_type() {
            T::Directory => out.dir(&at)?,
            T::Regular | T::Continuous | T::GNUSparse => out.file(&at, &mut e, mode, time)?,
            T::Symlink => {
                if let Ok(Some(to)) = e.link_name() {
                    out.links.push((at, to.into_owned()));
                }
            }
            T::Link => {
                // the same file under another name, which came before
                let to = e.link_name_bytes().and_then(|n| inside(&String::from_utf8_lossy(&n)));
                if let Some(to) = to {
                    out.dir(at.parent().unwrap_or(Path::new("")))?;
                    let _ = fs::hard_link(out.root.join(to), out.root.join(&at));
                }
            }
            _ => {} // devices have no business here
        }
    }
    if !any {
        return Err(Trouble::Reading(ErrorKind::InvalidData.into()));
    }
    out.finish()
}

fn unzip(path: &Path, out: &mut Out) -> Result<(), Trouble> {
    let f = File::open(path).map_err(Trouble::Reading)?;
    let mut z = zip::ZipArchive::new(BufReader::new(f)).map_err(|e| Trouble::Said(zip_trouble(e)))?;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| Trouble::Said(zip_trouble(e)))?;
        // some programs for Windows get the slashes wrong
        let n = e.name().map_err(|e| Trouble::Said(zip_trouble(e)))?.into_owned();
        let n = if n.contains('/') { n } else { n.replace('\\', "/") };
        let Some(at) = out.place(&n) else { continue };
        let mode = e.unix_mode().unwrap_or(0o644);
        if e.is_dir() || n.ends_with('/') {
            out.dir(&at)?;
        } else if mode & libc::S_IFMT == libc::S_IFLNK && e.size() < 4096 {
            let mut to = String::new();
            e.read_to_string(&mut to).map_err(Trouble::Reading)?;
            out.links.push((at, to.into()));
        } else {
            // the clock on the wall when it was packed; nobody knows where
            let time = e.last_modified().map(|t| {
                let days = crate::clock::days_from_civil(t.year() as i64, t.month() as i64, t.day() as i64);
                let s = days * 86400 + t.hour() as i64 * 3600 + t.minute() as i64 * 60 + t.second() as i64;
                SystemTime::UNIX_EPOCH + Duration::from_secs(s.max(0) as u64)
            });
            out.file(&at, &mut e, mode, time)?;
        }
    }
    out.finish()
}

/// Unpack a file into `out.root`. What it reads from the packed file is told
/// to `read`, for showing how far along it is.
pub fn unpack(path: &Path, out: &mut Out, read: &dyn Fn(u64)) -> Result<(), Trouble> {
    let input = || File::open(path).map(|f| BufReader::with_capacity(128 << 10, Counted { f, read })).map_err(Trouble::Reading);
    match kind(path) {
        Some(Kind::Zip) => unzip(path, out),
        Some(Kind::Tar(how)) => untar(input()?, how, out),
        Some(Kind::One(how)) => {
            let mut r = open(input()?, how).map_err(Trouble::Reading)?;
            out.file(Path::new(&bare(path)), &mut r, 0o644, None)
        }
        Some(Kind::Other(what)) => Err(Trouble::Said(format!("This is a {what}. Candor cannot unpack those yet."))),
        None => Err(Trouble::Said("This is not a packed file, or it is damaged.".into())),
    }
}

struct Counted<'a> {
    f: File,
    read: &'a dyn Fn(u64),
}

impl Read for Counted<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.f.read(b)?;
        (self.read)(n as u64);
        Ok(n)
    }
}

/// The name without what says that it is packed: "game" for "game.tar.xz".
pub fn bare(path: &Path) -> String {
    let n = name(path);
    let low = n.to_lowercase();
    for end in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tgz", ".txz", ".tbz2", ".tzst", ".zip", ".tar", ".gz", ".xz", ".bz2", ".zst"] {
        if low.ends_with(end) && low.len() > end.len() {
            return n[..n.len() - end.len()].into();
        }
    }
    format!("{n} (unpacked)")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("candor-packed-{n}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn tar_with(entries: &[(&str, tar::EntryType, &str, &[u8], u32)]) -> Vec<u8> {
        let mut b = tar::Builder::new(vec![]);
        for (name, kind, link, data, mode) in entries {
            let mut h = tar::Header::new_gnu();
            // set by hand: the tar crate itself refuses names that lead out
            h.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            h.as_mut_bytes()[157..157 + link.len()].copy_from_slice(link.as_bytes());
            h.set_entry_type(*kind);
            h.set_size(data.len() as u64);
            h.set_mode(*mode);
            h.set_mtime(1_600_000_000);
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap()
    }

    #[test]
    fn names_that_lead_out_do_not() {
        assert_eq!(inside("a/b.txt"), Some("a/b.txt".into()));
        assert_eq!(inside("/etc/passwd"), Some("etc/passwd".into()));
        assert_eq!(inside("./a//b"), Some("a/b".into()));
        for bad in ["../x", "a/../../x", "..", "", "/", "./"] {
            assert_eq!(inside(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_tar_comes_out_whole_and_stays_in_its_folder() {
        use tar::EntryType as T;
        let d = temp("tar");
        let outside = d.join("outside");
        fs::create_dir(&outside).unwrap();
        let t = tar_with(&[
            ("app/", T::Directory, "", b"", 0o700),
            ("app/run", T::Regular, "", b"#!/bin/sh\n", 0o4777),
            ("app/same", T::Link, "app/run", b"", 0o755),
            ("app/link", T::Symlink, "run", b"", 0o777),
            // through a link to somewhere else
            ("app/out", T::Symlink, outside.to_str().unwrap(), b"", 0o777),
            ("app/out/evil", T::Regular, "", b"x", 0o644),
            ("../evil", T::Regular, "", b"x", 0o644),
        ]);
        let into = d.join("in");
        fs::create_dir(&into).unwrap();
        let mut bytes = 0;
        let mut step = |_: &str, n: u64| {
            bytes += n;
            true
        };
        let mut out = Out::new(into.clone(), &mut step);
        untar(&t[..], Squeeze::None, &mut out).unwrap();
        assert_eq!(out.left_out, ["../evil"]);
        assert_eq!(bytes, 11);
        assert_eq!(fs::read(into.join("app/same")).unwrap(), b"#!/bin/sh\n");
        assert_eq!(fs::metadata(into.join("app/run")).unwrap().permissions().mode() & 0o7777, 0o755);
        assert_eq!(fs::read_link(into.join("app/link")).unwrap(), Path::new("run"));
        assert!(fs::read_dir(&outside).unwrap().next().is_none(), "something got out through a link");
        assert!(!d.join("evil").exists(), "something got out by its name");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn kinds_are_told_by_what_is_inside() {
        let d = temp("kind");
        let t = tar_with(&[("a.txt", tar::EntryType::Regular, "", b"hello", 0o644)]);
        let gz = |b: &[u8]| {
            let mut e = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
            e.write_all(b).unwrap();
            e.finish().unwrap()
        };
        let mut z = zip::ZipWriter::new(io::Cursor::new(vec![]));
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file("photos\\one.txt", opt).unwrap();
        z.write_all(b"one").unwrap();
        z.start_file("../up.txt", opt).unwrap();
        z.write_all(b"up").unwrap();
        let z = z.finish().unwrap().into_inner();
        for (n, b, k) in [
            ("a.tar", t.clone(), Some(Kind::Tar(Squeeze::None))),
            ("a.tgz", gz(&t), Some(Kind::Tar(Squeeze::Gz))),
            ("notes.txt.gz", gz(b"just text"), Some(Kind::One(Squeeze::Gz))),
            ("photos.zip", z.clone(), Some(Kind::Zip)),
            ("letter.docx", z.clone(), None),
            ("x.txt", b"nothing special".to_vec(), None),
            ("empty.zip", vec![], None),
        ] {
            fs::write(d.join(n), b).unwrap();
            assert_eq!(kind(&d.join(n)), k, "{n}");
        }
        assert_eq!(look(&d.join("photos.zip")).unwrap(), Contents { files: 2, bytes: 5, locked: false });
        let into = d.join("in");
        for n in ["a.tgz", "photos.zip", "notes.txt.gz"] {
            fs::create_dir_all(&into).unwrap();
            unpack(&d.join(n), &mut Out::new(into.clone(), &mut |_, _| true), &|_| {}).unwrap();
        }
        assert_eq!(fs::read(into.join("a.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(into.join("photos/one.txt")).unwrap(), b"one");
        assert_eq!(fs::read(into.join("notes.txt")).unwrap(), b"just text");
        assert!(!d.join("up.txt").exists());
        // half a file is noticed
        fs::write(d.join("half.tgz"), &gz(&t)[..60]).unwrap();
        assert!(unpack(&d.join("half.tgz"), &mut Out::new(into, &mut |_, _| true), &|_| {}).is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn names_without_the_packing() {
        for (a, b) in [("game.tar.xz", "game"), ("a.zip", "a"), ("Notes.TXT.GZ", "Notes.TXT"), ("x.tgz", "x"), ("thing", "thing (unpacked)"), (".zip", ".zip (unpacked)")] {
            assert_eq!(bare(Path::new(a)), b);
        }
    }
}
