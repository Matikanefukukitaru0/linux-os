//! Programs for Windows. Wine runs them, and comes as a file of its own that
//! is fetched when somebody first opens such a program.
//!
//! What can be known without Wine is found out here: what a shortcut leads
//! to, the picture inside a program, and what is installed. So the Start menu
//! and Files show it all at once, and nothing has to run for it.

use crate::settings::home;
use serde::Deserialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

/// The app that keeps Wine's shared part running, while it is needed.
pub const HOST: &str = "wine";
/// There is only ever one of it.
pub const ITS_ID: &str = "wine-0";
/// Where Wine lies while that runs.
pub const OPEN_AT: &str = "/run/images/wine-0";
/// Wine for this version of Candor, and where to get it.
const OFFER: &str = "/usr/share/candor/windows.json";

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Offer {
    /// Such as "Wine 11.0".
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub from: String,
}

pub fn offer() -> Option<Offer> {
    serde_json::from_slice(&std::fs::read(OFFER).ok()?).ok().filter(|o: &Offer| o.size > 0 && o.sha256.len() == 64)
}

/// The folder that has it all: Wine, the C: drive, and the settings of the
/// programs. Whoever removes it has removed everything.
pub fn place() -> PathBuf {
    place_in(&home())
}

pub fn place_in(home: &Path) -> PathBuf {
    home.join("Programs/Windows")
}

/// Wine itself.
pub fn image() -> PathBuf {
    place().join("windows.img")
}

/// Whether Windows programs can be run right now.
pub fn here() -> bool {
    image().is_file()
}

/// What programs made with .NET need. Wine's makers have their own, and it is
/// another large download.
pub const NET: NetOffer = NetOffer {
    name: "Wine Mono 10.4.1",
    size: 85_504_000,
    sha256: "071f4b2887e1c97a11d791ff3d65be9429eed6dec4c2708888bfd546ba358e23",
    from: "https://dl.winehq.org/wine/wine-mono/10.4.1/wine-mono-10.4.1-x86.msi",
};

pub struct NetOffer {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub from: &'static str,
}

impl NetOffer {
    pub fn offer(&self) -> Offer {
        Offer { name: self.name.into(), size: self.size, sha256: self.sha256.into(), from: self.from.into() }
    }
}

pub fn net_here() -> bool {
    place().join("drive_c/windows/mono/mono-2.0").is_dir()
}

/// Where to ask the host whether it is ready. Whoever stays connected keeps it.
pub fn door() -> PathBuf {
    PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user".into())).join("candor-windows")
}

/// What Wine wants to be told.
pub fn environment() -> Vec<(&'static str, String)> {
    vec![
        ("WINEPREFIX", place().to_string_lossy().into_owned()),
        ("DISPLAY", ":0".into()),
        // It tells about everything that it does not do. What went wrong is enough.
        ("WINEDEBUG", "fixme-all".into()),
        // Candor reads the Start menu itself
        ("WINEDLLOVERRIDES", "winemenubuilder.exe=d".into()),
        ("LD_LIBRARY_PATH", format!("{OPEN_AT}/lib")),
    ]
}

pub fn program(name: &str) -> String {
    format!("{OPEN_AT}/bin/{name}")
}

// ---- names ----

/// What Windows programs call this file.
pub fn to_windows(path: &Path) -> String {
    let (drive, rest) = match path.strip_prefix(place().join("drive_c")) {
        Ok(r) => ("C:", r),
        Err(_) => ("Z:", path.strip_prefix("/").unwrap_or(path)),
    };
    format!("{drive}\\{}", rest.to_string_lossy().replace('/', "\\"))
}

/// The file that Windows programs call this. Large and small letters are the
/// same to them.
pub fn from_windows(home: &Path, name: &str) -> Option<PathBuf> {
    let name = expand(name);
    let (drive, rest) = name.split_once(':')?;
    let mut at = match drive.trim_start_matches("\\\\?\\") {
        "c" | "C" => place_in(home).join("drive_c"),
        "z" | "Z" => PathBuf::from("/"),
        _ => return None,
    };
    for part in rest.split(['\\', '/']).filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            return None;
        }
        let exact = at.join(part);
        at = if exact.symlink_metadata().is_ok() {
            exact
        } else {
            let low = part.to_lowercase();
            let like = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().to_lowercase() == low;
            std::fs::read_dir(&at).ok().and_then(|d| d.flatten().take(20_000).find(like)).map_or(exact, |e| e.path())
        };
    }
    Some(at)
}

/// Names such as %ProgramFiles%.
fn expand(name: &str) -> String {
    const KNOWN: &[(&str, &str)] = &[
        ("systemroot", "C:\\windows"),
        ("windir", "C:\\windows"),
        ("systemdrive", "C:"),
        ("programfiles", "C:\\Program Files"),
        ("programw6432", "C:\\Program Files"),
        ("programfiles(x86)", "C:\\Program Files (x86)"),
        ("programdata", "C:\\ProgramData"),
        ("allusersprofile", "C:\\ProgramData"),
        ("userprofile", "C:\\users\\you"),
        ("appdata", "C:\\users\\you\\AppData\\Roaming"),
        ("localappdata", "C:\\users\\you\\AppData\\Local"),
    ];
    if let Some((var, rest)) = name.strip_prefix('%').and_then(|n| n.split_once('%')) {
        if let Some((_, to)) = KNOWN.iter().find(|k| k.0.eq_ignore_ascii_case(var)) {
            return format!("{to}{rest}");
        }
    }
    name.into()
}

// ---- shortcuts ----

/// What a shortcut, a ".lnk file", says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shortcut {
    pub leads_to: PathBuf,
    pub about: String,
    /// What the program is told, and the folder that it starts in.
    pub words: Vec<String>,
    pub folder: Option<PathBuf>,
    /// Where its picture is, and which one of those in there.
    picture: Option<(PathBuf, i32)>,
}

pub fn is_shortcut(b: &[u8]) -> bool {
    b.starts_with(&[0x4C, 0, 0, 0, 1, 0x14, 2, 0])
}

pub fn shortcut(home: &Path, path: &Path) -> Option<Shortcut> {
    read_shortcut(home, &small(path, 64 << 10)?)
}

fn read_shortcut(home: &Path, b: &[u8]) -> Option<Shortcut> {
    if !is_shortcut(b) {
        return None;
    }
    let flags = num(b, 20, 4);
    let has = |bit: u64| flags & bit != 0;
    let mut at = 76;
    if has(1) {
        at += 2 + num(b, at, 2) as usize;
    }
    let mut to = None;
    if has(2) {
        let i = b.get(at..)?;
        let (size, head) = (num(i, 0, 4) as usize, num(i, 4, 4));
        let i = i.get(..size)?;
        if num(i, 8, 4) & 1 != 0 {
            let old = |n: usize| i.get(num(i, n, 4) as usize..).map(narrow).unwrap_or_default();
            let new = |n: usize| i.get(num(i, n, 4) as usize..).map(wide).unwrap_or_default();
            to = Some(if head >= 0x24 { new(0x1C) + &new(0x20) } else { old(0x10) + &old(0x18) });
        }
        at += size;
    }
    let mut words = vec![];
    for bit in [4, 8, 0x10, 0x20, 0x40] {
        if !has(bit) {
            words.push(String::new());
            continue;
        }
        let n = num(b, at, 2) as usize;
        let each = if has(0x80) { 2 } else { 1 };
        let s = b.get(at + 2..at + 2 + n * each)?;
        words.push(if each == 2 { wide(s) } else { narrow(s) });
        at += 2 + n * each;
    }
    // what follows may say it once more, with names such as %ProgramFiles%
    while let size @ 8.. = num(b, at, 4) as usize {
        if num(b, at + 4, 4) == 0xA000_0001 && to.as_ref().is_none_or(|t| t.is_empty()) {
            to = b.get(at + 8 + 260..at + size).map(wide);
        }
        at += size;
    }
    let picture = Some(&words[4]).filter(|p| !p.is_empty()).and_then(|p| Some((from_windows(home, p)?, num(b, 56, 4) as u32 as i32)));
    let folder = from_windows(home, &words[2]).filter(|f| f.is_dir());
    Some(Shortcut { leads_to: from_windows(home, &to.filter(|t| !t.is_empty())?)?, about: std::mem::take(&mut words[0]), words: split(&expand(&words[3])), folder, picture })
}

/// Take a line apart as Windows programs do: blanks separate, except between
/// quotation marks, and a backslash is only special in front of one of those.
fn split(line: &str) -> Vec<String> {
    let mut v = vec![];
    let mut now: Option<String> = None;
    let (mut quoted, mut slashes) = (false, 0);
    for c in line.chars() {
        match c {
            '\\' => {
                now.get_or_insert_default().push(c);
                slashes += 1;
                continue;
            }
            '"' => {
                let w = now.get_or_insert_default();
                w.truncate(w.len() - (slashes + 1) / 2);
                if slashes % 2 == 1 { w.push('"') } else { quoted = !quoted }
            }
            ' ' | '\t' if !quoted => v.extend(now.take()),
            c => now.get_or_insert_default().push(c),
        }
        slashes = 0;
    }
    v.extend(now);
    v
}

/// Text up to the first zero, two bytes for a letter.
fn wide(b: &[u8]) -> String {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).take(1000).collect();
    String::from_utf16_lossy(&w)
}

/// The same with one byte for a letter, as in Western Europe.
fn narrow(b: &[u8]) -> String {
    b.iter().take_while(|c| **c != 0).take(1000).map(|c| *c as char).collect()
}

fn small(path: &Path, most: u64) -> Option<Vec<u8>> {
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file() && m.len() <= most)?;
    let mut b = Vec::with_capacity(m.len() as usize);
    File::open(path).ok()?.take(most).read_to_end(&mut b).ok()?;
    Some(b)
}

/// The shortcuts in the Start menu, by name. Those that lead to texts, web
/// pages and removed programs are left out, as are those for removing one:
/// that has a place of its own.
pub fn start_menu(home: &Path) -> Vec<(String, PathBuf, Shortcut)> {
    let c = place_in(home).join("drive_c");
    let mut v = vec![];
    for menu in ["ProgramData", "users/you/AppData/Roaming"] {
        gather(home, &c.join(menu).join("Microsoft/Windows/Start Menu"), 5, &mut v);
    }
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v.dedup_by(|a, b| a.0 == b.0);
    v
}

fn gather(home: &Path, dir: &Path, deep: u32, v: &mut Vec<(String, PathBuf, Shortcut)>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten().take(500) {
        let (p, Ok(kind)) = (e.path(), e.file_type()) else { continue };
        let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if kind.is_dir() {
            // what starts by itself in Windows
            if deep > 0 && name != "StartUp" && name != "Startup" {
                gather(home, &p, deep - 1, v);
            }
        } else if kind.is_file() && ends(&p, &["lnk"]) && v.len() < 500 {
            let low = name.to_lowercase();
            let removes = low.starts_with("uninstall") || low.starts_with("deinstall") || low.contains("uninstaller");
            if let Some(s) = shortcut(home, &p).filter(|s| !removes && ends(&s.leads_to, &["exe", "bat", "cmd", "msi"]) && s.leads_to.is_file()) {
                v.push((name, p, s));
            }
        }
    }
}

fn ends(p: &Path, with: &[&str]) -> bool {
    p.extension().is_some_and(|e| with.iter().any(|w| e.eq_ignore_ascii_case(w)))
}

// ---- pictures ----

pub enum Picture {
    Png(Vec<u8>),
    /// Width, height, and 0xAARRGGBB for every point.
    Points(u32, u32, Vec<u32>),
}

/// Whether there may be a picture in there.
pub fn may_have_picture(path: &Path) -> bool {
    ends(path, &["exe", "ico", "lnk"])
}

/// The picture of a program, a shortcut or an .ico file, suited for being
/// shown about `size` points wide.
pub fn picture(path: &Path, size: u32) -> Option<Picture> {
    if ends(path, &["lnk"]) {
        let s = shortcut(&home(), path)?;
        let own = s.picture.and_then(|(p, n)| from_file(&p, n, size));
        return own.or_else(|| from_file(&s.leads_to, 0, size));
    }
    from_file(path, 0, size)
}

fn from_file(path: &Path, which: i32, size: u32) -> Option<Picture> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None; // a pipe would keep us waiting
    }
    let mut f = File::open(path).ok()?;
    let mut head = [0; 4];
    f.read_exact(&mut head).ok()?;
    if head[..2] == *b"MZ" {
        return Resources::read(&mut f)?.picture(which, size);
    }
    if head != [0, 0, 1, 0] {
        return None;
    }
    let b = small(path, 4 << 20)?;
    let n = best(&b, 16, size)?;
    let at = 6 + 16 * n;
    let from = num(&b, at + 12, 4) as usize;
    points(b.get(from..from.checked_add(num(&b, at + 8, 4) as usize)?)?)
}

/// Out of a list of the same picture in several sizes: which one to take.
fn best(list: &[u8], each: usize, size: u32) -> Option<usize> {
    let all = (0..num(list, 4, 2) as usize).take(64).filter_map(|n| list.get(6 + each * n..6 + each * (n + 1)).map(|e| (n, e)));
    let wide = |e: &[u8]| if e[0] == 0 { 256 } else { e[0] as u32 };
    // the smallest that is large enough, or else the largest, and in many colours
    all.max_by_key(|(_, e)| (wide(e) >= size, if wide(e) >= size { -(wide(e) as i64) } else { wide(e) as i64 }, num(e, 6, 2))).map(|x| x.0)
}

/// What a Windows program carries besides its code.
pub struct Resources {
    b: Vec<u8>,
    /// What the places in there are counted from.
    base: u64,
}

impl Resources {
    pub fn read(f: &mut (impl Read + Seek + ?Sized)) -> Option<Resources> {
        let head = piece(f, 0, 4096);
        let pe = num(&head, 0x3C, 4);
        let h = piece(f, pe, 24);
        if !h.starts_with(b"PE\0\0") {
            return None;
        }
        let table = piece(f, pe + 24 + num(&h, 20, 2), 40 * num(&h, 6, 2).min(96));
        let s = table.chunks_exact(40).find(|s| s.starts_with(b".rsrc"))?;
        // some have hundreds of megabytes there, and the pictures behind it all
        let b = piece(f, num(s, 20, 4), num(s, 16, 4).min(48 << 20));
        Some(Resources { b, base: num(s, 12, 4) })
    }

    /// What is in one folder: names (or numbers) and where they lead.
    fn folder(&self, at: u64) -> Vec<(u64, u64)> {
        let at = at as usize;
        let n = num(&self.b, at + 12, 2) + num(&self.b, at + 14, 2);
        (0..n.min(4096) as usize).map(|i| (num(&self.b, at + 16 + 8 * i, 4), num(&self.b, at + 20 + 8 * i, 4))).collect()
    }

    /// The thing itself, in whatever language comes first.
    fn thing(&self, mut to: u64) -> Option<&[u8]> {
        for _ in 0..3 {
            if to & 0x8000_0000 == 0 {
                let at = num(&self.b, to as usize, 4).checked_sub(self.base)? as usize;
                return self.b.get(at..at.checked_add(num(&self.b, to as usize + 4, 4) as usize)?);
            }
            to = self.folder(to & 0x7FFF_FFFF).first()?.1;
        }
        None
    }

    fn kind(&self, kind: u64) -> Vec<(u64, u64)> {
        let k = self.folder(0).into_iter().find(|k| k.0 == kind);
        k.filter(|k| k.1 & 0x8000_0000 != 0).map(|k| self.folder(k.1 & 0x7FFF_FFFF)).unwrap_or_default()
    }

    fn picture(&self, which: i32, size: u32) -> Option<Picture> {
        let all = self.kind(14);
        let to = if which < 0 { all.iter().find(|g| g.0 == which.unsigned_abs() as u64) } else { all.get(which as usize) };
        let list = self.thing(to.or(all.first())?.1)?;
        let n = best(list, 14, size)?;
        let number = num(list, 6 + 14 * n + 12, 2);
        points(self.thing(self.kind(3).into_iter().find(|p| p.0 == number)?.1)?)
    }
}

fn points(b: &[u8]) -> Option<Picture> {
    if b.starts_with(b"\x89PNG") {
        return Some(Picture::Png(b.to_vec()));
    }
    let (w, h, deep) = (num(b, 4, 4) as usize, num(b, 8, 4) as usize / 2, num(b, 14, 2) as usize);
    if !(1..=512).contains(&w) || !(1..=512).contains(&h) || ![1, 4, 8, 24, 32].contains(&deep) || num(b, 16, 4) != 0 {
        return None;
    }
    let colours = if deep > 8 { 0 } else { Some(num(b, 32, 4) as usize).filter(|n| *n > 0 && *n <= 256).unwrap_or(1 << deep) };
    let palette = num(b, 0, 4) as usize;
    let rows = palette.checked_add(colours * 4)?;
    let line = |bits: usize| (w * bits).div_ceil(32) * 4;
    let mask = rows + line(deep) * h;
    let mut px = Vec::with_capacity(w * h);
    for y in (0..h).rev() {
        let row = b.get(rows + line(deep) * y..rows + line(deep) * (y + 1))?;
        let hidden = b.get(mask + line(1) * y..mask + line(1) * (y + 1));
        for x in 0..w {
            let c = match deep {
                32 => num(row, 4 * x, 4) as u32,
                24 => num(row, 3 * x, 3) as u32,
                _ => {
                    let n = row[x * deep / 8] >> (8 - deep - x * deep % 8) & ((1u32 << deep) - 1) as u8;
                    num(b, palette + 4 * n as usize, 4) as u32 & 0xFFFFFF
                }
            };
            let gone = hidden.is_some_and(|m| m[x / 8] & 0x80 >> (x % 8) != 0);
            px.push(if deep == 32 { c } else { c | if gone { 0 } else { 0xFF00_0000 } });
        }
    }
    if deep == 32 && px.iter().all(|p| p >> 24 == 0) {
        // older ones leave that part empty, and rely on the other list
        for (i, p) in px.iter_mut().enumerate() {
            let (x, y) = (i % w, h - 1 - i / w);
            let gone = b.get(mask + line(1) * y + x / 8).is_some_and(|m| m & 0x80 >> (x % 8) != 0);
            *p |= if gone { 0 } else { 0xFF00_0000 };
        }
    }
    Some(Picture::Points(w as u32, h as u32, px))
}

fn piece(f: &mut (impl Read + Seek + ?Sized), at: u64, n: u64) -> Vec<u8> {
    let mut b = vec![];
    if f.seek(SeekFrom::Start(at)).is_ok() {
        let _ = f.take(n).read_to_end(&mut b);
    }
    b
}

/// A little-endian number of `n` bytes; 0 where there is nothing.
fn num(b: &[u8], at: usize, n: usize) -> u64 {
    b.get(at..at.saturating_add(n)).map_or(0, |s| s.iter().rev().fold(0, |a, v| a << 8 | *v as u64))
}

// ---- what is installed ----

/// A program that was installed, and can be removed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Installed {
    /// What Wine's own remover calls it.
    pub key: String,
    pub name: String,
    pub version: String,
    pub maker: String,
}

/// Where Candor keeps the list of them.
pub fn list_file() -> PathBuf {
    place().join("installed.txt")
}

/// All that can be removed, by name.
pub fn installed() -> Vec<Installed> {
    installed_in(&small(&list_file(), 4 << 20).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default())
}

/// The lines are those of tools/windows-desk.c.
fn installed_in(list: &str) -> Vec<Installed> {
    let one = |l: &str| {
        let mut f = l.split('\t').map(|t| t.trim().chars().take(200).collect::<String>());
        Some(Installed { key: f.next()?, name: f.next()?, version: f.next()?, maker: f.next()? })
    };
    let mut v: Vec<Installed> = list.lines().filter_map(one).collect();
    v.sort_by_key(|i| i.name.to_lowercase());
    v.dedup_by(|a, b| a.key == b.key);
    v
}

/// Whether this lies where Windows programs are installed to.
pub fn is_inside(path: &Path) -> bool {
    path.starts_with(place()) && !path.components().any(|c| c == Component::ParentDir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn link(to: &str, about: &str, picture: Option<(&str, i32)>) -> Vec<u8> {
        let flags = 2 | 4 | 0x80 | if picture.is_some() { 0x40 } else { 0u32 };
        let mut b = vec![0u8; 76];
        b[..8].copy_from_slice(&[0x4C, 0, 0, 0, 1, 0x14, 2, 0]);
        b[20..24].copy_from_slice(&flags.to_le_bytes());
        b[56..60].copy_from_slice(&picture.map_or(0, |p| p.1).to_le_bytes());
        let info = [0x1C + to.len() as u32 + 2, 0x1C, 1, 0, 0x1C, 0, 0x1C + to.len() as u32 + 1];
        b.extend(info.iter().flat_map(|n| n.to_le_bytes()));
        b.extend(to.as_bytes());
        b.extend([0, 0]);
        for s in [Some(about), picture.map(|p| p.0)].into_iter().flatten() {
            b.extend((s.encode_utf16().count() as u16).to_le_bytes());
            b.extend(text(s));
        }
        b.extend([0; 4]);
        b
    }

    /// A program with nothing in it but one picture, two points wide.
    pub fn exe() -> Vec<u8> {
        let mut b = vec![0u8; 0x400];
        b[..2].copy_from_slice(b"MZ");
        b[0x3C] = 0x80;
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x86] = 1; // one section
        b[0x98..0x9D].copy_from_slice(b".rsrc");
        let put = |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut b, 0x98 + 12, 0x1000);
        put(&mut b, 0x98 + 16, 0x200);
        put(&mut b, 0x98 + 20, 0x200);
        let r = 0x200;
        let mut folder = |at: usize, list: &[(u32, u32)]| {
            b[r + at + 14] = list.len() as u8;
            for (i, (name, to)) in list.iter().enumerate() {
                b[r + at + 16 + 8 * i..][..4].copy_from_slice(&name.to_le_bytes());
                b[r + at + 20 + 8 * i..][..4].copy_from_slice(&to.to_le_bytes());
            }
        };
        const DOWN: u32 = 1 << 31;
        folder(0, &[(3, DOWN | 0x20), (14, DOWN | 0x38)]);
        folder(0x20, &[(7, DOWN | 0x50)]);
        folder(0x38, &[(1, DOWN | 0x68)]);
        folder(0x50, &[(1033, 0x80)]);
        folder(0x68, &[(1033, 0x90)]);
        for (at, v) in [(0x80, 0x10A0), (0x84, 40 + 16 + 8), (0x90, 0x1100), (0x94, 20)] {
            put(&mut b, r + at, v);
        }
        // the picture: red, green / blue, nothing
        put(&mut b, r + 0xA0, 40);
        put(&mut b, r + 0xA4, 2);
        put(&mut b, r + 0xA8, 4);
        b[r + 0xAE] = 32;
        for (i, v) in [0xFF0000FFu32, 0, 0xFFFF0000, 0xFF00FF00].iter().enumerate() {
            put(&mut b, r + 0xC8 + 4 * i, *v);
        }
        // the list of its sizes
        b[r + 0x102] = 1;
        b[r + 0x104] = 1;
        b[r + 0x106] = 2;
        b[r + 0x107] = 2;
        b[r + 0x112] = 7;
        b
    }

    #[test]
    fn lines_are_taken_apart_as_in_windows() {
        for (line, words) in [
            ("", &[][..]),
            (r#"/a  "b c" d"#, &["/a", "b c", "d"]),
            (r#""C:\Some dir\\" x\y"#, &["C:\\Some dir\\", "x\\y"]),
            (r#"a\"b "" c\\"d e""#, &["a\"b", "", "c\\d e"]),
        ] {
            assert_eq!(split(line), words, "{line}");
        }
    }

    #[test]
    fn shortcuts_lead_somewhere_and_pictures_are_found() {
        let d = std::env::temp_dir().join(format!("candor-shortcuts-{}", std::process::id()));
        let c = place_in(&d).join("drive_c");
        let menu = c.join("ProgramData/Microsoft/Windows/Start Menu/Programs/Fox");
        std::fs::create_dir_all(&menu).unwrap();
        std::fs::create_dir_all(c.join("Program Files/Fox")).unwrap();
        std::fs::write(c.join("Program Files/Fox/Fox.EXE"), exe()).unwrap();
        std::fs::write(c.join("Program Files/Fox/read.txt"), "x").unwrap();
        std::fs::write(menu.join("Fox.lnk"), link("c:\\program files\\FOX\\fox.exe", "Runs about", Some(("%ProgramFiles%\\Fox\\Fox.exe", -1)))).unwrap();
        std::fs::write(menu.join("Uninstall Fox.lnk"), link("C:\\Program Files\\Fox\\Fox.EXE", "", None)).unwrap();
        std::fs::write(menu.join("Read me.lnk"), link("C:\\Program Files\\Fox\\read.txt", "", None)).unwrap();
        std::fs::write(menu.join("Gone.lnk"), link("C:\\Program Files\\Gone\\gone.exe", "", None)).unwrap();
        std::fs::write(menu.join("Broken.lnk"), &link("C:\\x.exe", "", None)[..80]).unwrap();

        let v = start_menu(&d);
        assert_eq!(v.len(), 1, "{v:?}");
        let (name, _, s) = &v[0];
        assert_eq!((name.as_str(), s.about.as_str()), ("Fox", "Runs about"));
        assert_eq!(s.leads_to, c.join("Program Files/Fox/Fox.EXE"));
        let (p, n) = s.picture.clone().unwrap();
        match from_file(&p, n, 48) {
            Some(Picture::Points(2, 2, px)) => assert_eq!(px, [0xFFFF0000, 0xFF00FF00, 0xFF0000FF, 0]),
            _ => panic!("no picture"),
        }
        assert_eq!(from_windows(&d, "C:\\..\\..\\etc"), None);
        assert_eq!(from_windows(&d, "z:\\home\\you"), Some("/home/you".into()));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// The desktop itself reads these files, so nothing in them may upset it.
    #[test]
    fn damaged_files_do_no_harm() {
        let (good, l) = (exe(), link("C:\\a.exe", "about", Some(("C:\\b.ico", 3))));
        let mut seed = 1u32;
        let mut dice = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 8) as usize % n
        };
        for _ in 0..60_000 {
            let (mut a, mut b) = (good.clone(), l.clone());
            for _ in 0..1 + dice(6) {
                let (i, j) = (dice(a.len()), dice(b.len()));
                a[i] = [0, 1, 0x7F, 0x80, 0xFF, dice(256) as u8][dice(6)];
                b[j] = [0, 1, 0x7F, 0x80, 0xFF, dice(256) as u8][dice(6)];
            }
            a.truncate(a.len() - dice(3) * dice(200));
            if let Some(r) = Resources::read(&mut std::io::Cursor::new(&a)) {
                r.picture(dice(3) as i32 - 1, 48);
            }
            points(a.get(0x2A0..).unwrap_or_default());
            best(&a, 16, 48);
            read_shortcut(Path::new("/nowhere"), &b);
        }
    }

    #[test]
    fn what_can_be_removed_is_listed_by_name() {
        let v = installed_in("{1-2}\tzoo\t\t\nFox_is1\tFox für alle\t2.0\tA & B\nhalf a line\nFox_is1\tFox für alle\t2.0\tA & B\r\n");
        assert_eq!(v[0], Installed { key: "Fox_is1".into(), name: "Fox für alle".into(), version: "2.0".into(), maker: "A & B".into() });
        assert_eq!((v.len(), v[1].name.as_str(), v[1].maker.as_str()), (2, "zoo", ""));
    }
}
