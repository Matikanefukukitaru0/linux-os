//! Is this file a program, and can this PC run it? Judged by what is in it,
//! since a name can say anything. What cannot run gets a reason.

use crate::why::{self, Level};
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub struct Program {
    /// "Linux program", to go after "a".
    pub kind: String,
    /// Details for whoever wants to know.
    pub facts: Vec<String>,
    /// People can read it, so Notepad can show it.
    pub text: bool,
    pub answer: Answer,
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Yes(Run),
    /// It may work. Why it may not.
    Perhaps(Run, String),
    /// Why not.
    No(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    Itself,
    /// This reads it: a program and what comes before the file's name.
    With(Vec<String>),
}

const NO_LIBRARIES: &str = "It counts on shared libraries: parts that many programs have in common, and that its maker expects the system to bring. Candor does not have them.";
const LOOK_FOR: &str = "If its maker offers a Linux version marked “static” or “musl”, that one brings everything with it and can run here.";

/// What kind of program this file is, or `None` if it is not one.
pub fn identify(path: &Path) -> Option<Program> {
    // anything else, such as a pipe, might keep us waiting for ever
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    examine(&name, &mut File::open(path).ok()?, m.len(), &|p| Path::new(p).exists())
}

/// A quick look for lists of files: an icon with its colour, and whether it
/// can run here.
pub fn glance(path: &Path) -> Option<(&'static str, u32, bool)> {
    let grey = Some(("app-window", 0x8A93A3, false));
    match extension(&path.to_string_lossy()).as_str() {
        "exe" | "msi" | "msix" | "bat" | "cmd" | "ps1" | "com" | "deb" | "rpm" | "flatpak" | "flatpakref" | "snap" | "apk" | "jar" | "appimage" | "dmg" => return grey,
        "txt" | "md" | "csv" | "log" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "pdf" | "mp3" | "mp4" | "zip" | "gz" | "xz" | "html" | "json" | "part" => return None,
        _ => {}
    }
    let p = identify(path)?;
    let icon = if p.text { "terminal" } else { "app-window" };
    Some(if matches!(p.answer, Answer::No(_)) { (icon, 0x8A93A3, false) } else { (icon, if p.text { 0x3E8E7E } else { 0x2B8A9E }, true) })
}

fn extension(name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or(name);
    name.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default()
}

trait Source: Read + Seek {}
impl<T: Read + Seek> Source for T {}

/// Up to `n` bytes from `at`; fewer at the end of the file.
fn part(f: &mut dyn Source, at: u64, n: usize) -> Vec<u8> {
    let mut b = Vec::new();
    if f.seek(SeekFrom::Start(at)).is_ok() {
        let _ = f.take(n as u64).read_to_end(&mut b);
    }
    b
}

/// A little-endian number of `n` bytes; 0 where there is nothing.
fn num(b: &[u8], at: usize, n: usize) -> u64 {
    b.get(at..at.saturating_add(n)).map_or(0, |s| s.iter().rev().fold(0, |a, v| a << 8 | *v as u64))
}

fn no(kind: &str, why: &str) -> Option<Program> {
    Some(Program { kind: kind.into(), facts: vec![], text: false, answer: Answer::No(why.into()) })
}

fn examine(name: &str, f: &mut dyn Source, len: u64, there: &dyn Fn(&str) -> bool) -> Option<Program> {
    let b = part(f, 0, 4096);
    let ext = extension(name);
    let system = |whose: &str| format!("Programs are made for one system, and speak its language. This one was made for {whose}, so Candor cannot run it. {LOOK_FOR}");
    let package = |whose: &str| {
        format!("A package holds one program and relies on {whose} for the rest that it needs. Candor is not built from packages, so there is nothing it could be added to. {LOOK_FOR}")
    };
    match b.as_slice() {
        [0x7F, b'E', b'L', b'F', ..] => return elf(&b, f, len, there),
        [b'M', b'Z', ..] => return windows(&b, f, &system("Windows")),
        [b'#', b'!', ..] if !matches!(ext.as_str(), "txt" | "md") => return script(&b, there),
        [0xCF | 0xCE, 0xFA, 0xED, 0xFE, ..] => return no("Mac program", &system("the Mac")),
        // Java's files begin the same way, but have a larger number there
        [0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, n, ..] if *n < 45 => return no("Mac program", &system("the Mac")),
        [0xCA, 0xFE, 0xBA, 0xBE, ..] => return no("Java program", "Java programs need Java to run them, and Candor does not have it."),
        [0xED, 0xAB, 0xEE, 0xDB, ..] => return no("package for Fedora, openSUSE and the like", &package("that system")),
        _ if b.starts_with(b"!<arch>\ndebian-binary") => return no("package for Debian, Ubuntu and the like", &package("that system")),
        _ if b.starts_with(b"flatpak\0") => return no("Flatpak package", &package("Flatpak")),
        _ => {}
    }
    let zip = b.starts_with(b"PK");
    let text = std::str::from_utf8(&b).map_or_else(|e| e.valid_up_to() + 4 > b.len(), |_| true) && !b.contains(&0);
    let reads = |language: &str| {
        let mut p = no(&format!("{language} script"), &format!("{language} programs need {language} to run them, and Candor does not have it. You can read this one in Notepad."))?;
        p.text = true;
        Some(p)
    };
    match ext.as_str() {
        "sh" if text => Some(Program { kind: "script".into(), facts: vec![], text: true, answer: Answer::Yes(Run::With(vec!["/bin/sh".into()])) }),
        "py" | "pyw" if text => reads("Python"),
        "pl" if text => reads("Perl"),
        "rb" if text => reads("Ruby"),
        "bat" | "cmd" | "ps1" | "vbs" if text || b.starts_with(&[0xFF, 0xFE]) => {
            let mut p = no("Windows script", "It is a list of commands for Windows, and most of them do not exist here. You can read it in Notepad.")?;
            p.text = true;
            Some(p)
        }
        "flatpakref" => no("Flatpak package", &package("Flatpak")),
        "msi" if b.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) => no("Windows installer", &system("Windows")),
        "msix" | "appx" | "msixbundle" | "appxbundle" if zip => no("Windows app", &system("Windows")),
        "apk" | "apkm" | "xapk" if zip => no("Android app", &system("Android")),
        "jar" if zip => no("Java program", "Java programs need Java to run them, and Candor does not have it."),
        "snap" if b.starts_with(b"hsqs") => no("Snap package", &package("Snap")),
        "dmg" | "pkg" if part(f, len.saturating_sub(512), 4) == b"koly" || b.starts_with(b"xar!") => no("Mac installer", &system("the Mac")),
        "com" if !text && len < 65280 => no("DOS program", &system("DOS")),
        _ => None,
    }
}

// ---- Linux ----

fn elf(b: &[u8], f: &mut dyn Source, len: u64, there: &dyn Fn(&str) -> bool) -> Option<Program> {
    let wide = b.get(4) == Some(&2);
    let machine = if b.get(5) == Some(&2) { num(b, 19, 1) } else { num(b, 18, 2) };
    let bits = if wide { "64-bit" } else { "32-bit" };
    let mut p = Program { kind: format!("Linux program, {bits}"), facts: vec![], text: false, answer: Answer::Yes(Run::Itself) };

    let processor = match (machine, wide) {
        (0x3E, true) | (3, false) => None,
        (0x3E, false) => return no("Linux program", "It was made for an unusual setup called x32, which Candor does not support."),
        (0x28, _) => Some("32-bit ARM processors, as in older phones and the Raspberry Pi"),
        (0xB7, _) => Some("64-bit ARM processors, as in phones, the Raspberry Pi and some laptops"),
        (0xF3, _) => Some("RISC-V processors"),
        (8, _) => Some("MIPS processors, as in many routers"),
        (0x14 | 0x15, _) => Some("PowerPC processors"),
        _ => Some("another kind of processor"),
    };
    if let Some(who) = processor {
        p.kind = "Linux program for other processors".into();
        p.answer = Answer::No(format!(
            "It was made for {who}. This PC's processor does not understand a word of it. The version you need is called “x86_64” or “amd64”, and has to be marked “static” or “musl” as well."
        ));
        return Some(p);
    }

    // where its pieces are: (type, offset, address, size in the file)
    let (at, size, n) = if wide { (num(b, 32, 8), num(b, 54, 2), num(b, 56, 2)) } else { (num(b, 28, 4), num(b, 42, 2), num(b, 44, 2)) };
    let table = part(f, at, (size * n.min(256)) as usize);
    let pieces: Vec<(u64, u64, u64, u64)> = table
        .chunks_exact((size as usize).max(32))
        .map(|h| if wide { (num(h, 0, 4), num(h, 8, 8), num(h, 16, 8), num(h, 32, 8)) } else { (num(h, 0, 4), num(h, 4, 4), num(h, 8, 4), num(h, 16, 4)) })
        .collect();
    let find = |kind| pieces.iter().find(|x| x.0 == kind);
    let kind = num(b, 16, 2);

    let whole = !(matches!(kind, 2 | 3) && pieces.is_empty()) && pieces.iter().all(|x| x.0 != 1 || x.1.saturating_add(x.3) <= len);
    if !whole {
        p.answer = Answer::No("Part of it is missing. It was probably not copied or downloaded to the end. Try that once more.".into());
        return Some(p);
    }
    if b.get(8..11) == Some(b"AI\x02") || b.get(8..11) == Some(b"AI\x01") {
        p.kind = "AppImage".into();
        p.answer = Answer::No(format!("It has most of what it needs packed inside, but not all: the most basic shared libraries still have to come from the system, and Candor does not have them. {LOOK_FOR}"));
        return Some(p);
    }

    // what it says about itself to whoever loads it
    let (mut names, mut soname, mut flags, mut strings) = (vec![], false, 0, 0);
    if let Some(d) = find(2) {
        let w = if wide { 8 } else { 4 };
        for e in part(f, d.1, d.3.min(1 << 16) as usize).chunks_exact(2 * w) {
            match (num(e, 0, w), num(e, w, w)) {
                (0, _) => break,
                (1, v) => names.push(v),
                (5, v) => strings = v,
                (14, _) => soname = true,
                (0x6FFF_FFFB, v) => flags = v,
                _ => {}
            }
        }
    }
    let interpreter = find(3).map(|i| {
        let s = part(f, i.1, i.3.min(4096) as usize);
        String::from_utf8_lossy(&s).trim_end_matches('\0').to_string()
    });
    let entry = if wide { num(b, 24, 8) } else { num(b, 24, 4) };
    let pie = flags & 0x0800_0000 != 0;
    if !matches!(kind, 2 | 3) || kind == 3 && interpreter.is_none() && !pie && (soname || entry == 0) {
        p.kind = "part of a Linux program".into();
        p.answer = Answer::No("It is not a program, but a part that programs use. There is nothing in it to start.".into());
        return Some(p);
    }
    if let Some(i) = interpreter.filter(|i| !there(i)) {
        p.answer = Answer::No(format!("{NO_LIBRARIES} {LOOK_FOR}"));
        // from its address in memory to its place in the file
        let base = pieces.iter().find(|x| x.0 == 1 && (x.2..x.2.saturating_add(x.3)).contains(&strings)).map(|x| strings - x.2 + x.1);
        let mut libraries: Vec<String> = base
            .iter()
            .flat_map(|base| names.iter().take(200).map(move |n| base.saturating_add(*n)))
            .map(|at| part(f, at, 128))
            .map(|s| String::from_utf8_lossy(s.split(|c| *c == 0).next().unwrap_or(&[])).into_owned())
            .filter(|s| !s.is_empty())
            .collect();
        // every such program wants these, so the others say more
        libraries.sort_by_key(|l| ["libc.", "ld-", "libm.", "libdl.", "libpthread.", "librt.", "libgcc_s."].iter().any(|c| l.starts_with(c)));
        p.facts.push(match libraries.as_slice() {
            [] => format!("It asks for {i}"),
            l if l.len() <= 4 => format!("It asks for {}", l.join(", ")),
            l => format!("It asks for {} and {} more", l[..3].join(", "), l.len() - 3),
        });
    }
    Some(p)
}

/// A script says in its first line what should read it.
fn script(b: &[u8], there: &dyn Fn(&str) -> bool) -> Option<Program> {
    let line = b[2..].split(|c| *c == b'\n').next().unwrap_or(&[]);
    let line = String::from_utf8_lossy(line).into_owned();
    let windows = line.ends_with('\r');
    let mut words: Vec<String> = line.split_whitespace().map(String::from).collect();
    if words.first().is_some_and(|w| w.ends_with("/env")) {
        // "env" finds the program wherever it is, which we do anyway
        words.remove(0);
        words.retain(|w| w != "-S" && !w.contains('='));
    }
    let reader = words.first()?.rsplit('/').next()?.to_string();
    let known = reader.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let language = match known {
        "sh" | "ash" | "dash" | "busybox" => "",
        "bash" => "Bash",
        "python" => "Python",
        "perl" => "Perl",
        "ruby" => "Ruby",
        "node" | "nodejs" => "Node.js",
        "php" => "PHP",
        "lua" => "Lua",
        "zsh" => "Zsh",
        "fish" => "Fish",
        "pwsh" => "PowerShell",
        other => other,
    };
    let place = ["/bin", "/sbin"].iter().map(|d| format!("{d}/{reader}")).find(|p| there(p));
    let with = |p: String| Run::With(std::iter::once(p).chain(words[1..].iter().cloned()).collect());
    let kind = if language.is_empty() { "script".into() } else { format!("{language} script") };
    let answer = match (place, known) {
        _ if windows => Answer::No("Its lines end the way Windows ends them, with one sign too many for what should read it here. It needs to be saved with Linux line endings.".into()),
        (Some(p), _) => Answer::Yes(with(p)),
        (None, "sh" | "ash" | "dash") => Answer::Yes(with("/bin/sh".into())),
        (None, "bash") => Answer::Perhaps(
            with("/bin/sh".into()),
            "It was written for Bash. Candor has a smaller shell that understands most of the same commands, but not all. If it stops halfway, that is probably why.".into(),
        ),
        _ => Answer::No(format!("{language} programs need {language} to run them, and Candor does not have it. You can read this one in Notepad.")),
    };
    Some(Program { kind, facts: vec![], text: true, answer })
}

// ---- Windows ----

fn windows(b: &[u8], f: &mut dyn Source, why: &str) -> Option<Program> {
    let at = num(b, 0x3C, 4);
    let h = part(f, at, 264);
    match h.get(..2) {
        Some(b"PE") => {}
        Some(b"NE" | b"LE" | b"LX") => return no("program for old Windows", why),
        _ => return no("DOS program", &why.replace("Windows", "DOS")),
    }
    let machine = num(&h, 4, 2);
    let (sections, flags, optional) = (num(&h, 6, 2), num(&h, 22, 2), num(&h, 20, 2));
    let part_of = no("part of a Windows program", "It is not a program, but a part that Windows programs use. There is nothing in it to start.");
    match num(&h, 24 + 68, 2) {
        10..=13 => return no("program for the PC's firmware", "It runs before any system is started, not inside one."),
        1 => return part_of, // a driver
        _ if flags & 0x2000 != 0 => return part_of,
        _ => {}
    }
    let bits = match machine {
        0x14C => ", 32-bit",
        0x8664 => ", 64-bit",
        0xAA64 | 0x1C0 | 0x1C4 => " for ARM processors",
        _ => "",
    };
    let mut p = no(&format!("Windows program{bits}"), why)?;
    // it may say what it is, in a section called .rsrc
    let table = part(f, at + 24 + optional, 40 * sections.min(96) as usize);
    if let Some(s) = table.chunks_exact(40).find(|s| s.starts_with(b".rsrc")) {
        let r = part(f, num(s, 20, 4), num(s, 16, 4).min(8 << 20) as usize);
        let of = |key| version_word(&r, key);
        if let Some(product) = of("ProductName").or_else(|| of("FileDescription")) {
            p.facts.push(match of("CompanyName") {
                Some(c) => format!("It calls itself “{product}”, by {c}"),
                None => format!("It calls itself “{product}”"),
            });
        }
    }
    Some(p)
}

/// The text after `key` in a Windows version description.
fn version_word(r: &[u8], key: &str) -> Option<String> {
    let k: Vec<u8> = key.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let at = r.windows(k.len()).position(|w| w == k)? + k.len();
    let word: Vec<u16> = r[at..]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .skip_while(|c| *c == 0) // it starts at a multiple of four
        .take_while(|c| *c != 0)
        .take(80)
        .collect();
    let s: String = String::from_utf16_lossy(&word).chars().filter(|c| !c.is_control()).collect();
    Some(s.trim().to_string()).filter(|s| !s.is_empty())
}

// ---- running it ----

/// Whether a program may open a window of its own. Those that can do so have
/// to look for the desktop by this name.
pub fn knows_windows(path: &Path) -> bool {
    let name = b"WAYLAND_DISPLAY";
    let Ok(mut f) = File::open(path) else { return false };
    let mut b = vec![0; 1 << 18];
    let mut kept = 0;
    while let Ok(n) = f.read(&mut b[kept..]) {
        if n == 0 {
            break;
        }
        let end = kept + n;
        if b[..end].windows(name.len()).any(|w| w == name) {
            return true;
        }
        // it may lie across two pieces
        kept = end.min(name.len() - 1);
        b.copy_within(end - kept..end, 0);
    }
    false
}

/// The user said yes to a file once. The note sticks to the file itself, and
/// is worth nothing once its contents change. Sticks cannot keep such notes.
const NOTE: &std::ffi::CStr = c"user.candor.run";

fn note_for(path: &Path) -> Option<(CString, String)> {
    let m = std::fs::metadata(path).ok()?;
    Some((CString::new(path.as_os_str().as_encoded_bytes()).ok()?, format!("{} {}.{:09}", m.len(), m.mtime(), m.mtime_nsec())))
}

pub fn approved(path: &Path) -> bool {
    let Some((p, want)) = note_for(path) else { return false };
    let mut b = [0u8; 128];
    let n = unsafe { libc::getxattr(p.as_ptr(), NOTE.as_ptr(), b.as_mut_ptr().cast(), b.len()) };
    n > 0 && &b[..n as usize] == want.as_bytes()
}

/// Remember the yes. False if this disk cannot.
pub fn approve(path: &Path) -> bool {
    let Some((p, note)) = note_for(path) else { return false };
    unsafe { libc::setxattr(p.as_ptr(), NOTE.as_ptr(), note.as_ptr().cast(), note.len(), 0) == 0 }
}

/// The command that runs it. Downloaded files are not marked as programs, so
/// that is put right here.
pub fn command(path: &Path, run: &Run) -> Vec<String> {
    let file = path.to_string_lossy().into_owned();
    match run {
        Run::With(w) => w.iter().cloned().chain([file]).collect(),
        Run::Itself => {
            if let Ok(m) = std::fs::metadata(path) {
                let mode = m.permissions().mode();
                if mode & 0o100 == 0 {
                    let _ = std::fs::set_permissions(path, PermissionsExt::from_mode(mode | (mode & 0o444) >> 2));
                }
            }
            vec![file]
        }
    }
}

/// Why the system would not even start it.
pub fn refused(errno: i32) -> &'static str {
    match errno {
        libc::ETXTBSY => "It is still being written to. Wait until it is copied or downloaded to the end.",
        libc::EACCES | libc::EPERM => "This file may not be run, and it is not yours to change. Copy it to your own files and try there.",
        libc::ENOENT => "It is gone, or something that it needs to start is missing.",
        libc::ENOMEM => "There is not enough memory for it.",
        libc::EIO => "The disk it is on cannot be read.",
        _ => "It is damaged, or not a program after all.",
    }
}

/// How it ended, in words, and how bad that is.
pub fn ended(name: &str, path: &Path, signal: Option<i32>, code: i32, silent: bool) -> (String, Level) {
    match (signal, code) {
        (Some(libc::SIGBUS | libc::SIGSEGV | libc::SIGKILL), _) if !path.exists() => (format!("“{name}” cannot go on, because the file it ran from is gone."), Level::Trouble),
        (Some(s), _) => match why::ending(name, Some(s), 0, false, "") {
            Some((title, text)) => (format!("{title}. {text}"), Level::Trouble),
            None => (format!("“{name}” was ended."), Level::Good),
        },
        (None, 0) if silent => (format!("“{name}” has ended without saying anything."), Level::Good),
        (None, 0) => (format!("“{name}” has ended."), Level::Good),
        (None, c) => (format!("“{name}” has ended, and reports that something was not right (code {c})."), Level::Busy),
    }
}

/// Where it is, in words.
pub fn place(path: &Path) -> String {
    let dir = path.parent().unwrap_or(Path::new("/"));
    if let Some(s) = stick(path) {
        return format!("on “{s}”");
    }
    match dir.strip_prefix(crate::settings::home()) {
        Ok(d) if d == PathBuf::new() => "in Home".into(),
        Ok(d) => format!("in {}", d.display()),
        Err(_) => format!("in {}", dir.display()),
    }
}

/// The name of the stick or disk it is on, if it is not our own.
pub fn stick(path: &Path) -> Option<String> {
    Some(path.strip_prefix("/media").ok()?.components().next()?.as_os_str().to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn look(name: &str, b: &[u8]) -> Option<Program> {
        let there = |p: &str| ["/bin/sh", "/bin/awk"].contains(&p);
        examine(name, &mut Cursor::new(b), b.len() as u64, &there)
    }

    fn why_not(p: Option<Program>) -> String {
        match p.unwrap().answer {
            Answer::No(w) => w,
            a => panic!("{a:?}"),
        }
    }

    fn put(b: &mut Vec<u8>, at: usize, v: u64, n: usize) {
        if b.len() < at + n {
            b.resize(at + n, 0);
        }
        b[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
    }

    /// A program with the given pieces: (type, offset, size).
    fn elf_file(kind: u64, machine: u64, wide: bool, pieces: &[(u64, u64, u64)]) -> Vec<u8> {
        let mut b = vec![0x7F, b'E', b'L', b'F', 1 + wide as u8, 1, 1];
        put(&mut b, 16, kind, 2);
        put(&mut b, 18, machine, 2);
        put(&mut b, 24, 0x1000, 4);
        let (head, size) = if wide { (64, 56) } else { (52, 32) };
        put(&mut b, if wide { 32 } else { 28 }, head, 4);
        put(&mut b, if wide { 54 } else { 42 }, size, 2);
        put(&mut b, if wide { 56 } else { 44 }, pieces.len() as u64, 2);
        for (i, (t, at, n)) in pieces.iter().enumerate() {
            let h = (head + size * i as u64) as usize;
            put(&mut b, h, *t, 4);
            put(&mut b, h + if wide { 8 } else { 4 }, *at, 4);
            put(&mut b, h + if wide { 16 } else { 8 }, *at, 4);
            put(&mut b, h + if wide { 32 } else { 16 }, *n, 4);
        }
        b.resize(2048, 0);
        b
    }

    #[test]
    fn linux_programs() {
        for (wide, machine) in [(true, 0x3E), (false, 3)] {
            let p = look("tool", &elf_file(2, machine, wide, &[(1, 0, 2048)])).unwrap();
            assert_eq!(p.answer, Answer::Yes(Run::Itself));
            // one that asks for a loader and two libraries
            let mut b = elf_file(3, machine, wide, &[(1, 0, 2048), (3, 1024, 28), (2, 1100, 128)]);
            b[1024..1051].copy_from_slice(b"/lib64/ld-linux-x86-64.so.2");
            let w = if wide { 8 } else { 4 };
            for (i, (k, v)) in [(1, 1), (1, 11), (5, 1300)].into_iter().enumerate() {
                put(&mut b, 1100 + i * 2 * w, k, w);
                put(&mut b, 1100 + (i * 2 + 1) * w, v, w);
            }
            b[1301..1324].copy_from_slice(b"libc.so.6\0libgtk-3.so.0");
            let p = look("tool", &b).unwrap();
            assert_eq!(p.facts, ["It asks for libgtk-3.so.0, libc.so.6"]);
            assert!(why_not(Some(p)).contains("shared libraries"));
        }
        assert!(why_not(look("tool", &elf_file(2, 0xB7, true, &[(1, 0, 2048)]))).contains("ARM"));
        assert!(why_not(look("tool", &elf_file(2, 0x3E, true, &[(1, 0, 9999)]))).contains("missing"));
        assert!(why_not(look("x.o", &elf_file(1, 0x3E, true, &[]))).contains("not a program"));
        let mut image = elf_file(2, 0x3E, true, &[(1, 0, 2048)]);
        image[8..11].copy_from_slice(b"AI\x02");
        assert_eq!(look("x", &image).unwrap().kind, "AppImage");
    }

    #[test]
    fn libraries_are_not_programs_but_static_pie_is() {
        for (tag, value, runs) in [(14, 1, false), (0x6FFF_FFFB, 0x0800_0000, true)] {
            let mut b = elf_file(3, 0x3E, true, &[(1, 0, 2048), (2, 1100, 128)]);
            put(&mut b, 1100, tag, 8);
            put(&mut b, 1108, value, 8);
            assert_eq!(matches!(look("x", &b).unwrap().answer, Answer::Yes(_)), runs);
        }
    }

    #[test]
    fn scripts() {
        let run = |s: &str| look("x", s.as_bytes()).unwrap().answer;
        let sh = |more: &[&str]| Run::With(std::iter::once("/bin/sh").chain(more.iter().copied()).map(String::from).collect());
        assert_eq!(run("#!/bin/sh\necho"), Answer::Yes(sh(&[])));
        assert_eq!(run("#! /usr/bin/env sh -e\necho"), Answer::Yes(sh(&["-e"])));
        assert_eq!(run("#!/usr/bin/awk -f\n"), Answer::Yes(Run::With(vec!["/bin/awk".into(), "-f".into()])));
        assert!(matches!(run("#!/usr/bin/env bash\n"), Answer::Perhaps(r, _) if r == sh(&[])));
        assert!(matches!(run("#!/usr/bin/env -S python3.11 -u\n"), Answer::No(w) if w.starts_with("Python programs")));
        assert!(matches!(run("#!/bin/sh\r\necho\r\n"), Answer::No(w) if w.contains("Windows")));
        assert_eq!(look("x.sh", b"echo hi\n").unwrap().answer, Answer::Yes(sh(&[])));
        assert!(look("x.py", b"print('hi')\n").unwrap().text);
        assert!(look("x.bat", b"@echo off\r\n").unwrap().text);
        assert_eq!(look("notes.txt", b"#!/bin/sh is how a script begins\n"), None);
    }

    #[test]
    fn what_other_systems_run() {
        let mut b = b"MZ".to_vec();
        put(&mut b, 0x3C, 128, 4);
        b.resize(1024, 0);
        assert_eq!(look("x.exe", &b).unwrap().kind, "DOS program");
        b[128..130].copy_from_slice(b"PE");
        put(&mut b, 132, 0x8664, 2);
        put(&mut b, 134, 1, 2);
        put(&mut b, 148, 240, 2);
        put(&mut b, 24 + 128 + 68, 2, 2);
        let s = 128 + 24 + 240;
        b[s..s + 5].copy_from_slice(b".rsrc");
        put(&mut b, s + 16, 400, 4);
        put(&mut b, s + 20, 600, 4);
        let wide = |t: &str| t.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let words = [wide("CompanyName\0"), wide("\0Sam\0"), wide("ProductName\0"), wide("Mail & More\0")].concat();
        b[600..600 + words.len()].copy_from_slice(&words);
        let p = look("no-ending", &b).unwrap();
        assert_eq!((p.kind.as_str(), p.facts[0].as_str()), ("Windows program, 64-bit", "It calls itself “Mail & More”, by Sam"));
        put(&mut b, 150, 0x2000, 2);
        assert_eq!(look("x.dll", &b).unwrap().kind, "part of a Windows program");

        assert!(why_not(look("x.deb", b"!<arch>\ndebian-binary   ")).contains("package"));
        assert_eq!(look("X.APK", b"PK\x03\x04").unwrap().kind, "Android app");
        assert_eq!(look("x", &[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 2]).unwrap().kind, "Mac program");
        assert_eq!(look("x", &[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 61]).unwrap().kind, "Java program");
    }

    #[test]
    fn everything_else_is_left_alone() {
        for (name, b) in [("a.txt", &b"hello"[..]), ("a.zip", b"PK\x03\x04"), ("a", b""), ("a.png", b"\x89PNG"), ("M", b"M"), ("#", b"#")] {
            assert_eq!(look(name, b), None, "{name}");
        }
    }

    #[test]
    fn rubbish_does_not_trip_it_up() {
        let mut seed = 7u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        let good = [
            elf_file(3, 0x3E, true, &[(1, 0, 2048), (3, 1024, 28), (2, 1100, 128)]),
            elf_file(2, 3, false, &[(1, 0, 2048), (2, 1100, 128)]),
            [b"MZ".to_vec(), vec![0; 58], vec![64, 0, 0, 0], b"PE\0\0".to_vec(), vec![0; 900]].concat(),
            b"#!/usr/bin/env -S x=1 \xFF\r".to_vec(),
            b"#!".to_vec(),
        ];
        for i in 0..20_000 {
            let mut b = good[i % good.len()].clone();
            for _ in 0..next() % 12 {
                let at = next() as usize % b.len().min(200);
                b[at] = [0, 1, 0xFF, 0x7F, next() as u8][next() as usize % 5];
            }
            b.truncate(1 + next() as usize % (b.len() * 2));
            let _ = look(["a", "a.sh", "a.exe"][i % 3], &b);
        }
    }

    #[test]
    fn a_yes_counts_for_this_file_as_it_is() {
        let p = std::env::temp_dir().join(format!("candor-program-{}", std::process::id()));
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        assert!(!approved(&p));
        if approve(&p) {
            assert!(approved(&p));
            std::fs::write(&p, "#!/bin/sh\nrm -r ~\n").unwrap();
            assert!(!approved(&p), "it was changed since");
        }
        assert_eq!(command(&p, &Run::Itself).len(), 1);
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o111, 0o111);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn programs_with_windows_are_told_apart() {
        let p = std::env::temp_dir().join(format!("candor-windows-{}", std::process::id()));
        for (at, there) in [(5usize, true), ((1 << 18) - 7, true), (0, false)] {
            let mut b = vec![b'.'; 1 << 19];
            if there {
                b[at..at + 15].copy_from_slice(b"WAYLAND_DISPLAY");
            }
            std::fs::write(&p, b).unwrap();
            assert_eq!(knows_windows(&p), there, "{at}");
        }
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn endings_are_told_plainly() {
        let here = Path::new("/");
        assert_eq!(ended("x", here, None, 0, false), ("“x” has ended.".into(), Level::Good));
        assert!(ended("x", here, None, 3, false).0.contains("code 3"));
        assert!(ended("x", here, Some(libc::SIGSEGV), 0, false).0.contains("not something you did"));
        assert!(ended("x", Path::new("/media/GONE/x"), Some(libc::SIGBUS), 0, false).0.contains("is gone"));
    }
}
