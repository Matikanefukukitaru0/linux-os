//! Is this file a program, and can this PC run it? Judged by what is in it,
//! since a name can say anything. What cannot run gets a reason.

use crate::why::{self, Level};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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
    /// Why not.
    No(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    Itself,
    /// This reads it: a program and what comes before the file's name.
    With(Vec<String>),
    /// An AppImage: it has to be opened first, and is then run from inside.
    Image,
    /// An AppImage that is open in this folder.
    Inside(String),
    /// With Wine.
    Windows(Kind),
}

/// Something for Windows that Wine can run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kind {
    pub file: Form,
    /// It counts on .NET, which is a download of its own.
    pub net: bool,
    /// It has no windows, only text.
    pub console: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Form {
    Program,
    /// An .msi file
    Installer,
    /// An .lnk file
    Shortcut,
}

const LOOK_FOR: &str = "If its maker offers it for Linux, as an AppImage or a “64-bit” or “x86_64” download, that one can probably run here.";

/// The libraries that Candor has.
pub const LIBRARIES: &str = "/usr/lib64";

/// What kind of program this file is, or `None` if it is not one.
pub fn identify(path: &Path) -> Option<Program> {
    // anything else, such as a pipe, might keep us waiting for ever
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let real = std::fs::canonicalize(path).unwrap_or(path.into());
    if extension(&name) == "lnk" {
        return shortcut(path);
    }
    let around = Around { there: &|p| Path::new(p).exists(), load: &load, here: real.parent()?.to_string_lossy().into_owned() };
    examine(&name, &mut File::open(path).ok()?, m.len(), &around)
}

/// A quick look for lists of files: an icon with its colour, and whether it
/// can run here.
pub fn glance(path: &Path) -> Option<(&'static str, u32, bool)> {
    let grey = Some(("app-window", 0x8A93A3, false));
    match extension(&path.to_string_lossy()).as_str() {
        // these have a picture of their own, which whoever shows them looks for
        "exe" | "msi" | "lnk" => return Some(("app-window", 0x2B8A9E, true)),
        "bat" | "cmd" => return Some(("terminal", 0x3E8E7E, true)),
        "msix" | "ps1" | "com" | "deb" | "rpm" | "flatpak" | "flatpakref" | "snap" | "apk" | "jar" | "dmg" => return grey,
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

fn examine(name: &str, f: &mut dyn Source, len: u64, around: &Around) -> Option<Program> {
    let b = part(f, 0, 4096);
    let ext = extension(name);
    let system = |whose: &str| format!("Programs are made for one system, and speak its language. This one was made for {whose}, so Candor cannot run it. {LOOK_FOR}");
    let package = |whose: &str| {
        format!("A package holds one program and relies on {whose} for the rest that it needs. Candor is not built from packages, so there is nothing it could be added to. {LOOK_FOR}")
    };
    match b.as_slice() {
        [0x7F, b'E', b'L', b'F', ..] => return elf(&b, f, len, around),
        [b'M', b'Z', ..] => return windows(&b, f),
        [b'#', b'!', ..] if !matches!(ext.as_str(), "txt" | "md") => return script(&b, around.there),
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
        "bat" | "cmd" if text => Some(Program { kind: "Windows script".into(), facts: vec![], text: true, answer: Answer::Yes(Run::Windows(Kind { file: Form::Program, net: false, console: true })) }),
        "ps1" | "vbs" if text || b.starts_with(&[0xFF, 0xFE]) => {
            let mut p = no("Windows script", "It is a list of commands for a part of Windows that does not exist here. You can read it in Notepad.")?;
            p.text = true;
            Some(p)
        }
        "flatpakref" => no("Flatpak package", &package("Flatpak")),
        "msi" if b.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) => windows_one("Windows installer", Form::Installer, false),
        "msix" | "appx" | "msixbundle" | "appxbundle" if zip => {
            no("app from Microsoft's store", "Only Windows itself can add such an app. If its maker also offers it as an “.exe” or “.msi” file, that one can probably run here.")
        }
        "apk" | "apkm" | "xapk" if zip => no("Android app", &system("Android")),
        "jar" if zip => no("Java program", "Java programs need Java to run them, and Candor does not have it."),
        "snap" if b.starts_with(b"hsqs") => no("Snap package", &package("Snap")),
        "dmg" | "pkg" if part(f, len.saturating_sub(512), 4) == b"koly" || b.starts_with(b"xar!") => no("Mac installer", &system("the Mac")),
        "com" if !text && len < 65280 => no("DOS program", &system("DOS")),
        _ => None,
    }
}

// ---- Linux ----

fn elf(b: &[u8], f: &mut dyn Source, len: u64, around: &Around) -> Option<Program> {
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
            "It was made for {who}. This PC's processor does not understand a word of it. The version you need is called “x86_64” or “amd64”."
        ));
        return Some(p);
    }

    let e = Elf::read(b, f, len);
    if !e.whole {
        p.answer = Answer::No("Part of it is missing. It was probably not copied or downloaded to the end. Try that once more.".into());
        return Some(p);
    }
    if b.get(8..10) == Some(b"AI") && matches!(b.get(10), Some(1 | 2)) {
        p.kind = "AppImage".into();
        p.answer = match image_at(f) {
            Some(_) => Answer::Yes(Run::Image),
            None => Answer::No("It is an AppImage, but packed in a way that Candor cannot open. Its maker may offer another one.".into()),
        };
        return Some(p);
    }
    if !e.starts {
        p.kind = "part of a Linux program".into();
        p.answer = Answer::No("It is not a program, but a part that programs use. There is nothing in it to start.".into());
        return Some(p);
    }
    let Some(loader) = &e.loader else { return Some(p) };
    if !(around.there)(loader) {
        p.answer = Answer::No(if wide {
            format!("It counts on a kind of system that Candor is not, and asks for “{loader}”. {LOOK_FOR}")
        } else {
            format!("It counts on shared libraries: parts that many programs have in common. Candor has them for 64-bit programs only, and this is an older, 32-bit one. {LOOK_FOR}")
        });
        return Some(p);
    }
    let found = e.gather(around);
    if !found.missing.is_empty() {
        let (what, own) = lacking(&found.missing);
        let look = if own { " If there is an AppImage of it, look for that: those bring more along." } else { "" };
        p.answer = Answer::No(format!("{what}{look}"));
        p.facts.push(format!("Missing: {}", list(&found.missing, 6)));
    } else if let Some((library, version)) = found.newer {
        p.answer = Answer::No(format!("It was made for a newer Linux than this version of Candor. An older version of it may run, and so may this one once you have a newer Candor."));
        p.facts.push(format!("It asks {library} for {version}"));
    }
    Some(p)
}

/// "a, b, c and 4 more"
fn list(all: &[String], most: usize) -> String {
    match all {
        l if l.len() <= most => l.join(", "),
        l => format!("{} and {} more", l[..most - 1].join(", "), l.len() - most + 1),
    }
}

/// What it means that these libraries are not there, and whether there is
/// hope that another version of the program brings them itself.
fn lacking(missing: &[String]) -> (String, bool) {
    let any = |names: &[&str]| missing.iter().any(|m| names.iter().any(|n| m.starts_with(n)));
    if any(&["libvulkan"]) {
        return ("It needs Vulkan, the newer way to 3D graphics. Candor offers only OpenGL so far.".into(), false);
    }
    let what = if any(&["libX11", "libxcb"]) {
        "some of the rarer ones for X11, the older way to show windows"
    } else if any(&["libQt", "libKF"]) {
        "the Qt toolkit"
    } else if any(&["libwebkit", "libjavascriptcore"]) {
        "a web browser as a building block"
    } else if any(&["libgtk-4", "libadwaita"]) {
        "GTK 4 (Candor has GTK 3)"
    } else if any(&["libpipewire", "libjack"]) {
        "another sound system (Candor speaks PulseAudio's language and ALSA's)"
    } else {
        "the ones listed below"
    };
    (format!("It needs parts that neither it nor Candor brings: {what}."), true)
}

/// What a program finds around it.
struct Around<'a> {
    there: &'a dyn Fn(&str) -> bool,
    /// What a library at this path is like.
    load: &'a dyn Fn(&str) -> Option<Arc<Elf>>,
    /// The folder it is in.
    here: String,
}

/// Looks at a library. Ours are looked at once, as every program wants them.
fn load(path: &str) -> Option<Arc<Elf>> {
    static OURS: Mutex<BTreeMap<String, Option<Arc<Elf>>>> = Mutex::new(BTreeMap::new());
    let look = || {
        let len = std::fs::metadata(path).ok().filter(|m| m.is_file())?.len();
        let mut f = File::open(path).ok()?;
        let b = part(&mut f, 0, 4096);
        b.starts_with(b"\x7FELF").then(|| Arc::new(Elf::read(&b, &mut f, len)))
    };
    if !path.starts_with(LIBRARIES) {
        return look();
    }
    let mut ours = OURS.lock().unwrap_or_else(|e| e.into_inner());
    ours.entry(path.to_string()).or_insert_with(look).clone()
}

/// What a Linux program or library says about itself to whoever loads it.
#[derive(Default)]
struct Elf {
    wide: bool,
    whole: bool,
    /// It can be started, rather than only be used by others.
    starts: bool,
    loader: Option<String>,
    needs: Vec<String>,
    /// Where to look for those first, and whether that goes for theirs too.
    folders: Vec<String>,
    handed_down: bool,
    /// Versions that it wants, of which library, and versions that it has.
    wants: Vec<(String, String)>,
    has: Vec<String>,
}

#[derive(Default)]
struct Found {
    missing: Vec<String>,
    newer: Option<(String, String)>,
    names: BTreeSet<String>,
}

impl Elf {
    fn read(b: &[u8], f: &mut dyn Source, len: u64) -> Elf {
        let wide = b.get(4) == Some(&2);
        let mut e = Elf { wide, ..Default::default() };
        // where its pieces are: (type, offset, address, size in the file)
        let (at, size, n) = if wide { (num(b, 32, 8), num(b, 54, 2), num(b, 56, 2)) } else { (num(b, 28, 4), num(b, 42, 2), num(b, 44, 2)) };
        let table = part(f, at, (size * n.min(256)) as usize);
        let pieces: Vec<(u64, u64, u64, u64)> = table
            .chunks_exact((size as usize).max(32))
            .map(|h| if wide { (num(h, 0, 4), num(h, 8, 8), num(h, 16, 8), num(h, 32, 8)) } else { (num(h, 0, 4), num(h, 4, 4), num(h, 8, 4), num(h, 16, 4)) })
            .collect();
        let find = |kind| pieces.iter().find(|x| x.0 == kind);
        let kind = num(b, 16, 2);
        e.whole = !(matches!(kind, 2 | 3) && pieces.is_empty()) && pieces.iter().all(|x| x.0 != 1 || x.1.saturating_add(x.3) <= len);
        if !e.whole {
            return e;
        }

        let (mut needs, mut folders, mut soname, mut flags, mut strings) = (vec![], vec![], false, 0, 0);
        let (mut wants, mut has) = ((0, 0), (0, 0));
        if let Some(d) = find(2) {
            let w = if wide { 8 } else { 4 };
            for t in part(f, d.1, d.3.min(1 << 16) as usize).chunks_exact(2 * w) {
                let v = num(t, w, w);
                match num(t, 0, w) {
                    0 => break,
                    1 => needs.push(v),
                    5 => strings = v,
                    14 => soname = true,
                    15 if folders.is_empty() => (folders, e.handed_down) = (vec![v], true),
                    29 => (folders, e.handed_down) = (vec![v], false),
                    0x6FFF_FFFB => flags = v,
                    0x6FFF_FFFC => has.0 = v,
                    0x6FFF_FFFD => has.1 = v,
                    0x6FFF_FFFE => wants.0 = v,
                    0x6FFF_FFFF => wants.1 = v,
                    _ => {}
                }
            }
        }
        e.loader = find(3).map(|i| {
            let s = part(f, i.1, i.3.min(4096) as usize);
            String::from_utf8_lossy(&s).trim_end_matches('\0').to_string()
        });
        let entry = if wide { num(b, 24, 8) } else { num(b, 24, 4) };
        let pie = flags & 0x0800_0000 != 0;
        e.starts = kind == 2 || kind == 3 && (e.loader.is_some() || pie || !soname && entry != 0);

        // from an address in memory to the place in the file
        let place = |a: u64| pieces.iter().find(|x| x.0 == 1 && (x.2..x.2.saturating_add(x.3)).contains(&a)).map(|x| a - x.2 + x.1);
        let Some(base) = place(strings) else { return e };
        let mut text = |at: u64| {
            let s = part(f, base.saturating_add(at), 512);
            String::from_utf8_lossy(s.split(|c| *c == 0).next().unwrap_or(&[])).into_owned()
        };
        e.needs = needs.into_iter().take(300).map(&mut text).filter(|s| !s.is_empty()).collect();
        e.folders = folders.into_iter().map(&mut text).flat_map(|s| s.split(':').map(String::from).collect::<Vec<_>>()).filter(|s| !s.is_empty()).collect();

        // lists within a list, each entry saying how far it is to the next
        if let Some(at) = place(wants.0).filter(|_| wants.1 > 0) {
            let t = part(f, at, 1 << 16);
            let mut o = 0;
            for _ in 0..wants.1.min(200) {
                let mut x = o + num(&t, o + 8, 4) as usize;
                let library = num(&t, o + 4, 4);
                for _ in 0..num(&t, o + 2, 2) {
                    // some can be done without
                    if num(&t, x + 4, 2) & 2 == 0 {
                        e.wants.push((library.to_string(), num(&t, x + 8, 4).to_string()));
                    }
                    x += num(&t, x + 12, 4) as usize;
                }
                o += num(&t, o + 12, 4) as usize;
            }
        }
        let mut names = vec![];
        if let Some(at) = place(has.0).filter(|_| has.1 > 0) {
            let t = part(f, at, 1 << 17);
            let mut o = 0;
            for _ in 0..has.1.min(2000) {
                names.push(num(&t, o + num(&t, o + 12, 4) as usize, 4));
                o += num(&t, o + 16, 4) as usize;
            }
        }
        let mut text = |at: u64| {
            let s = part(f, base.saturating_add(at), 128);
            String::from_utf8_lossy(s.split(|c| *c == 0).next().unwrap_or(&[])).into_owned()
        };
        for (l, v) in &mut e.wants {
            (*l, *v) = (text(l.parse().unwrap_or(0)), text(v.parse().unwrap_or(0)));
        }
        e.has = names.into_iter().map(text).collect();
        e
    }

    /// Look for everything it needs, and what that needs, where the system
    /// would look for it.
    fn gather(&self, around: &Around) -> Found {
        let expand = |folders: &[String], here: &str| folders.iter().map(|f| f.replace("${ORIGIN}", here).replace("$ORIGIN", here)).collect::<Vec<_>>();
        let mut found = Found::default();
        // (what is needed, folders to look in)
        let mut open: VecDeque<(String, Vec<String>, Vec<String>)> = VecDeque::new();
        let mut wants = self.wants.clone();
        let mut has: BTreeMap<String, Arc<Elf>> = BTreeMap::new();
        let own = expand(&self.folders, &around.here);
        let down = if self.handed_down { own.clone() } else { vec![] };
        open.extend(self.needs.iter().map(|n| (n.clone(), own.clone(), down.clone())));
        while let Some((name, folders, down)) = open.pop_front() {
            if found.names.len() > 1000 || !found.names.insert(name.clone()) {
                continue;
            }
            let places = if name.contains('/') { vec![name.clone()] } else { folders.iter().map(|d| format!("{d}/{name}")).chain([format!("{LIBRARIES}/{name}"), format!("/lib64/{name}")]).collect() };
            let Some((at, lib)) = places.into_iter().find_map(|p| (around.load)(&p).filter(|l| l.wide == self.wide).map(|l| (p, l))) else {
                found.missing.push(name);
                continue;
            };
            let here = at.rsplit_once('/').map_or("", |x| x.0);
            let mut look = expand(&lib.folders, here);
            let mut next = down.clone();
            if lib.handed_down {
                next.extend(look.clone());
            }
            look.extend(down);
            open.extend(lib.needs.iter().map(|n| (n.clone(), look.clone(), next.clone())));
            wants.extend(lib.wants.iter().cloned());
            has.insert(name, lib);
        }
        found.newer = wants.into_iter().find(|(l, v)| has.get(l).is_some_and(|x| !x.has.is_empty() && !x.has.contains(v)));
        found
    }
}

/// Where in an AppImage its contents begin: right after the program that is
/// at its front.
/// Wine has nothing at its front.
pub fn image_at(f: &mut (impl Read + Seek + ?Sized)) -> Option<u64> {
    let mut b = [0; 64];
    f.seek(SeekFrom::Start(0)).ok()?;
    f.read_exact(&mut b).ok()?;
    if b.starts_with(b"hsqs") {
        return Some(0);
    }
    let at = if b[4] == 2 { num(&b, 40, 8).checked_add(num(&b, 58, 2) * num(&b, 60, 2)) } else { Some(num(&b, 32, 4) + num(&b, 46, 2) * num(&b, 48, 2)) }?;
    f.seek(SeekFrom::Start(at)).ok()?;
    let mut m = [0; 4];
    f.read_exact(&mut m).ok()?;
    (b.starts_with(b"\x7FELF") && &m == b"hsqs").then_some(at)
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
        _ => Answer::No(format!("{language} programs need {language} to run them, and Candor does not have it. You can read this one in Notepad.")),
    };
    Some(Program { kind, facts: vec![], text: true, answer })
}

// ---- Windows ----

/// Something that Wine runs.
pub fn for_windows(path: &Path) -> bool {
    ["exe", "msi", "lnk", "bat", "cmd"].contains(&extension(&path.to_string_lossy()).as_str())
}

pub fn needs_net(path: &Path) -> bool {
    matches!(identify(path), Some(Program { answer: Answer::Yes(Run::Windows(Kind { net: true, .. })), .. }))
}

fn windows_one(kind: &str, file: Form, net: bool) -> Option<Program> {
    Some(Program { kind: kind.into(), facts: vec![], text: false, answer: Answer::Yes(Run::Windows(Kind { file, net, console: false })) })
}

fn windows(b: &[u8], f: &mut dyn Source) -> Option<Program> {
    let at = num(b, 0x3C, 4);
    let h = part(f, at, 264);
    match h.get(..2) {
        Some(b"PE") => {}
        Some(b"NE") if num(&h, 0x36, 1) != 1 => {
            // a flag says that it is not a program, but something for others
            return if num(&h, 0x0C, 2) & 0x8000 != 0 { part_of_windows() } else { windows_one("program for Windows from before 1995", Form::Program, false) };
        }
        Some(b"NE" | b"LX") => return no("program for OS/2", "It was made for a system that nobody has made since 2001. Candor cannot run it."),
        Some(b"LE") => return part_of_windows(),
        _ => return no("DOS program", "It was made for DOS, which came before Windows. For games there is DOSBox, which may be had as an AppImage, and runs most of them."),
    }
    let machine = num(&h, 4, 2);
    let (sections, flags, optional) = (num(&h, 6, 2), num(&h, 22, 2), num(&h, 20, 2));
    let kind = num(&h, 24 + 68, 2);
    match kind {
        10..=13 => return no("program for the PC's firmware", "It runs before any system is started, not inside one."),
        1 => return part_of_windows(), // a driver
        _ if flags & 0x2000 != 0 => return part_of_windows(),
        _ => {}
    }
    let bits = match machine {
        0x14C => "Windows program, 32-bit",
        0x8664 => "Windows program, 64-bit",
        0xAA64 | 0x1C0 | 0x1C4 => {
            let who = "It was made for Windows on ARM processors. This PC's processor does not understand a word of it. The version you need is called “x64” or “x86”.";
            return no("Windows program for other processors", who);
        }
        _ => return no("Windows program for other processors", "It was made for a kind of processor that this PC does not have."),
    };
    let table = part(f, at + 24 + optional, 40 * sections.min(96) as usize);
    // where in the file something is that has this place in memory
    let find = |rva: u64| {
        let s = table.chunks_exact(40).find(|s| (num(s, 12, 4)..num(s, 12, 4) + num(s, 16, 4)).contains(&rva))?;
        Some(rva - num(s, 12, 4) + num(s, 20, 4))
    };
    let folders = 24 + if num(&h, 24, 2) == 0x20B { 112 } else { 96 };
    let folder = |n: usize| if folders + 8 * n + 4 > 24 + optional as usize { 0 } else { num(&h, folders + 8 * n, 4) };
    // programs for .NET say so in the fifteenth
    let mut p = windows_one(bits, Form::Program, folder(14) != 0)?;
    p.answer = Answer::Yes(Run::Windows(Kind { file: Form::Program, net: folder(14) != 0, console: kind == 3 }));
    // it may say what it is, in a section called .rsrc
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
    // which libraries it asks for, as far as that says something
    let list = find(folder(1)).filter(|_| folder(1) != 0).map(|at| part(f, at, 20 * 200)).unwrap_or_default();
    let mut name = |n: u64| find(n).map(|at| part(f, at, 32)).map(|b| b.iter().take_while(|c| **c != 0).map(|c| c.to_ascii_lowercase() as char).collect::<String>()).unwrap_or_default();
    if list.chunks_exact(20).map(|e| num(e, 12, 4)).take_while(|n| *n != 0).any(|n| name(n) == "d3d12.dll") {
        p.facts.push("It draws with DirectX 12. Candor has nothing for that yet, only for the versions before, so it may not get far.".into());
    }
    Some(p)
}

fn part_of_windows() -> Option<Program> {
    no("part of a Windows program", "It is not a program, but a part that Windows programs use. There is nothing in it to start.")
}

/// A shortcut is what it leads to.
fn shortcut(path: &Path) -> Option<Program> {
    const KIND: &str = "Windows shortcut";
    let s = crate::windows::shortcut(&crate::settings::home(), path)?;
    if !s.leads_to.exists() {
        return no(KIND, &format!("It only leads to a program, and that is not here: “{}”.", s.leads_to.display()));
    }
    if extension(&s.leads_to.to_string_lossy()) == "lnk" {
        return None;
    }
    match identify(&s.leads_to) {
        Some(Program { answer: Answer::Yes(Run::Windows(k)), mut facts, text, .. }) => {
            facts.insert(0, format!("It leads to “{}”", s.leads_to.display()));
            Some(Program { kind: KIND.into(), facts, text, answer: Answer::Yes(Run::Windows(Kind { file: Form::Shortcut, ..k })) })
        }
        Some(mut p) => {
            p.answer = Answer::No(format!("It only leads to “{}”. Open that instead.", s.leads_to.display()));
            Some(p)
        }
        None => no(KIND, &format!("It only leads to “{}”. Open that instead.", s.leads_to.display())),
    }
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

/// The libraries that a program uses, as far as it says so.
fn uses(path: &Path) -> BTreeSet<String> {
    let Some(e) = load(&path.to_string_lossy()) else { return BTreeSet::new() };
    let real = std::fs::canonicalize(path).unwrap_or(path.into());
    e.gather(&Around { there: &|_| true, load: &load, here: real.parent().unwrap_or(Path::new("/")).to_string_lossy().into_owned() }).names
}

/// Whoever uses one of these can open windows.
const SHOWING: [&str; 5] = ["libwayland-client.so.0", "libgtk-3.so.0", "libgdk-3.so.0", "libX11.so.6", "libxcb.so.1"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Windows {
    No,
    /// It can tell whether there is a desktop, as some text programs also do.
    Maybe,
    Yes,
}

/// Whether a program may open a window of its own.
pub fn knows_windows(path: &Path, how: &Run) -> Windows {
    match how {
        Run::With(_) => return Windows::No,
        Run::Image | Run::Inside(_) => return Windows::Yes,
        Run::Windows(k) => return if k.console { Windows::No } else { Windows::Yes },
        Run::Itself => {}
    }
    let shows = |p: &Path| uses(p).iter().any(|l| SHOWING.contains(&l.as_str()));
    // Many are only a small starter for a library that lies beside it.
    let beside = || {
        let Some(dir) = path.parent().and_then(|d| std::fs::read_dir(d).ok()) else { return false };
        dir.flatten().take(500).map(|e| e.path()).filter(|p| extension(&p.to_string_lossy()) == "so").take(60).any(|p| shows(&p))
    };
    if shows(path) || load(&path.to_string_lossy()).is_some_and(|e| e.loader.is_some()) && beside() {
        Windows::Yes
    } else if mentions(path) {
        Windows::Maybe
    } else {
        Windows::No
    }
}

/// Those that open windows without help have to look for the desktop, or for
/// what helps with that, by name.
fn mentions(path: &Path) -> bool {
    const NAMES: [&[u8]; 2] = [b"WAYLAND_DISPLAY", b"libX11.so"];
    let Ok(mut f) = File::open(path) else { return false };
    let mut b = vec![0; 1 << 18];
    let mut kept = 0;
    while let Ok(n) = f.read(&mut b[kept..]) {
        if n == 0 {
            break;
        }
        let end = kept + n;
        if NAMES.iter().any(|name| b[..end].windows(name.len()).any(|w| w == *name)) {
            return true;
        }
        // it may lie across two pieces
        kept = end.min(NAMES[0].len() - 1);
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
        Run::Inside(dir) => vec![format!("{dir}/AppRun")],
        // a shortcut to what is not there any more has not come this far
        Run::Windows(Kind { file: Form::Shortcut, .. }) => match crate::windows::shortcut(&crate::settings::home(), path) {
            Some(s) => {
                let file = if extension(&s.leads_to.to_string_lossy()) == "msi" { Form::Installer } else { Form::Program };
                let mut v = command(&s.leads_to, &Run::Windows(Kind { file, net: false, console: false }));
                v.extend(s.words);
                v
            }
            None => vec![file],
        },
        Run::Windows(k) => {
            let wine = crate::windows::program("wine");
            let words: &[&str] = match (k.file, extension(&file).as_str()) {
                (Form::Installer, _) => &["msiexec", "/i"],
                (_, "bat" | "cmd") => &["cmd", "/c"],
                _ => &[],
            };
            // Wine knows a name with slashes by itself, the others do not
            let file = if words.is_empty() { file } else { crate::windows::to_windows(path) };
            std::iter::once(wine.as_str()).chain(words.iter().copied()).chain([file.as_str()]).map(String::from).collect()
        }
        Run::Itself | Run::Image => {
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

/// The folder that it expects to start in.
pub fn folder(path: &Path, run: &Run) -> PathBuf {
    let own = match run {
        Run::Windows(Kind { file: Form::Shortcut, .. }) => crate::windows::shortcut(&crate::settings::home(), path).and_then(|s| s.folder.or(Some(s.leads_to.parent()?.into()))),
        _ => None,
    };
    own.or(path.parent().map(PathBuf::from)).unwrap_or("/".into())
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

/// What its last words mean, if they are known ones.
pub fn hint(said: &str) -> Option<String> {
    if let Some((_, l)) = said.split_once("error while loading shared libraries: ") {
        let l = l.split(|c: char| c == ':' || c.is_whitespace()).next().unwrap_or(l).to_string();
        return Some(format!("{} It asked for {l}.", lacking(std::slice::from_ref(&l)).0.replace(": the ones listed below", "")));
    }
    // Some go looking only once they run. That is what they stumbled over if it
    // is among the last things they say.
    let from = said.char_indices().rev().nth(400).map_or(0, |(i, _)| i);
    if let Some((before, _)) = said[from..].rsplit_once(": cannot open shared object file") {
        let l = before.rsplit(|c: char| c.is_whitespace() || "'\"`:(".contains(c)).next().unwrap_or("").to_string();
        if l.contains(".so") {
            return Some(format!("{} Shortly before the end it looked for {l}.", lacking(std::slice::from_ref(&l)).0.replace(": the ones listed below", "")));
        }
    }
    // Wine says what a Windows program did not find
    if let Some((_, l)) = said.split_once(":import_dll Library ") {
        let l = l.split_whitespace().next().unwrap_or("");
        return Some(match l.to_ascii_lowercase().as_str() {
            n if n.starts_with("d3d12") => "It draws with DirectX 12, and Candor has nothing for that yet.".into(),
            n if n.starts_with("vcruntime") || n.starts_with("msvc") || n.starts_with("mfc") => format!("It counts on a part that Microsoft offers for download, called “Visual C++ Redistributable”. That can be installed here too. It asked for {l}."),
            _ => format!("It needs a part that is not there: {l}. Often that has to lie next to it, and was left behind when it was copied, or it has to be installed first."),
        });
    }
    if let Some(why) = said.lines().find_map(|l| l.split_once("wine: ").filter(|w| w.1.contains(" at address "))).map(|w| w.1) {
        let why = why.strip_prefix("Unhandled ").unwrap_or(why);
        let mistake = "That is a mistake in the program, or in Wine, and not something you did.";
        return Some(if why.starts_with("page fault") {
            format!("It tried to use memory that does not belong to it. {mistake}")
        } else if let Some(f) = why.strip_prefix("Unimplemented function ") {
            format!("It uses something that Windows has and Wine does not yet: {}.", f.split(" called").next().unwrap_or(f))
        } else {
            format!("It ended with “{}”. {mistake}", why.split(" at address").next().unwrap_or(""))
        });
    }
    let said = said.to_lowercase();
    let display = ["cannot open display", "could not open display", "can't open display", "could not connect to display", "no display", "missing x server", "no x11 display", "x11 display variable"];
    display.iter().any(|d| said.contains(d)).then(|| "It wants to show a window the older way, with X11, and got no answer from what Candor has for that.".into())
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
        beside(name, b, &[])
    }

    /// The same with libraries around it, by their full path.
    fn beside(name: &str, b: &[u8], libraries: &[(&str, &[u8])]) -> Option<Program> {
        let there = |p: &str| ["/bin/sh", "/bin/awk"].contains(&p) || p == "/lib64/ld-linux-x86-64.so.2" && !libraries.is_empty();
        let load = |p: &str| libraries.iter().find(|l| l.0 == p).map(|l| Arc::new(Elf::read(l.1, &mut Cursor::new(l.1), l.1.len() as u64)));
        examine(name, &mut Cursor::new(b), b.len() as u64, &Around { there: &there, load: &load, here: "/home/you/tool".into() })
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
            // one that counts on a loader that is not there
            let mut b = elf_file(3, machine, wide, &[(1, 0, 2048), (3, 1024, 28)]);
            b[1024..1051].copy_from_slice(b"/lib64/ld-linux-x86-64.so.2");
            assert!(why_not(look("tool", &b)).contains(if wide { "ld-linux" } else { "64-bit programs only" }));
        }
        assert!(why_not(look("tool", &elf_file(2, 0xB7, true, &[(1, 0, 2048)]))).contains("ARM"));
        assert!(why_not(look("tool", &elf_file(2, 0x3E, true, &[(1, 0, 9999)]))).contains("missing"));
        assert!(why_not(look("x.o", &elf_file(1, 0x3E, true, &[]))).contains("not a program"));
        let mut image = elf_file(2, 0x3E, true, &[(1, 0, 2048)]);
        image[8..11].copy_from_slice(b"AI\x02");
        assert_eq!(look("x", &image).unwrap().kind, "AppImage");
    }

    /// A program or library with these entries for the loader: (tag, value).
    /// A text as the value stands for its place among the strings.
    fn dynamic(tags: &[(u64, &str)], wants: Option<(&str, &str)>, has: Option<&str>) -> Vec<u8> {
        let mut b = elf_file(3, 0x3E, true, &[(1, 0, 2048), (3, 1024, 28), (2, 1100, 320)]);
        b[1024..1051].copy_from_slice(b"/lib64/ld-linux-x86-64.so.2");
        let mut end = 1501;
        let mut text = |b: &mut Vec<u8>, t: &str| {
            let at = end;
            b[at..at + t.len()].copy_from_slice(t.as_bytes());
            end += t.len() + 1;
            at as u64 - 1500
        };
        let mut all = vec![(5, 1500)];
        for (k, t) in tags {
            all.push((*k, text(&mut b, t)));
        }
        if let Some((l, v)) = wants {
            all.extend([(0x6FFF_FFFE, 1440), (0x6FFF_FFFF, 1)]);
            let (l, v) = (text(&mut b, l), text(&mut b, v));
            for (at, n, x) in [(2, 2, 1), (4, 4, l), (8, 4, 16), (24, 4, v)] {
                put(&mut b, 1440 + at, x, n);
            }
        }
        if let Some(v) = has {
            all.extend([(0x6FFF_FFFC, 1472), (0x6FFF_FFFD, 1)]);
            let v = text(&mut b, v);
            put(&mut b, 1472 + 12, 20, 4);
            put(&mut b, 1472 + 20, v, 4);
        }
        for (i, (k, v)) in all.into_iter().enumerate() {
            put(&mut b, 1100 + i * 16, k, 8);
            put(&mut b, 1108 + i * 16, v, 8);
        }
        b
    }

    #[test]
    fn shared_libraries_are_looked_for_where_the_system_would() {
        let libc = dynamic(&[(14, "libc.so.6")], None, Some("GLIBC_2.44"));
        let ours: (&str, &[u8]) = ("/usr/lib64/libc.so.6", &libc);
        let yes = Answer::Yes(Run::Itself);
        assert_eq!(beside("x", &dynamic(&[(1, "libc.so.6")], None, None), &[ours]).unwrap().answer, yes);

        // one that lies beside the program, and needs another itself
        let own = dynamic(&[(1, "libdeep.so")], None, None);
        let deep = dynamic(&[(1, "libc.so.6")], None, None);
        let x = dynamic(&[(1, "libown.so"), (29, "$ORIGIN/lib")], None, None);
        let p = beside("x", &x, &[ours, ("/home/you/tool/lib/libown.so", &own)]).unwrap();
        assert_eq!(p.facts, ["Missing: libdeep.so"]);
        // the newer kind of note about folders is not handed down, the older is
        let both: [(&str, &[u8]); 3] = [ours, ("/home/you/tool/lib/libown.so", &own), ("/home/you/tool/lib/libdeep.so", &deep)];
        assert!(matches!(beside("x", &x, &both).unwrap().answer, Answer::No(_)));
        let x = dynamic(&[(1, "libown.so"), (15, "$ORIGIN/lib")], None, None);
        assert_eq!(beside("x", &x, &both).unwrap().answer, yes);

        let p = beside("x", &dynamic(&[(1, "libc.so.6"), (1, "libvulkan.so.1")], None, None), &[ours]);
        assert!(why_not(p).contains("Vulkan"));
        for (version, runs) in [("GLIBC_2.44", true), ("GLIBC_2.99", false)] {
            let p = beside("x", &dynamic(&[(1, "libc.so.6")], Some(("libc.so.6", version)), None), &[ours]).unwrap();
            assert_eq!(p.answer == yes, runs, "{version}");
            assert_eq!(p.facts.len(), !runs as usize);
        }
    }

    #[test]
    fn appimages_are_opened() {
        let mut b = elf_file(2, 0x3E, true, &[(1, 0, 2048)]);
        b[8..11].copy_from_slice(b"AI\x02");
        assert!(why_not(look("x", &b)).contains("packed in a way"));
        put(&mut b, 40, 2048 - 64, 8);
        put(&mut b, 58, 64, 2);
        put(&mut b, 60, 1, 2);
        b.extend(b"hsqs....");
        let p = look("x", &b).unwrap();
        assert_eq!((p.kind.as_str(), p.answer), ("AppImage", Answer::Yes(Run::Image)));
    }

    #[test]
    fn known_last_words_are_explained() {
        let h = hint("game: error while loading shared libraries: libvulkan.so.1: cannot open shared object file: No such file").unwrap();
        assert!(h.contains("Vulkan") && h.ends_with("libvulkan.so.1."), "{h}");
        assert_eq!(hint("x: error while loading shared libraries: libfoo.so.3: cannot").unwrap(), "It needs parts that neither it nor Candor brings. It asked for libfoo.so.3.");
        assert!(hint("Gtk-WARNING: cannot open display: ").unwrap().contains("X11"));
        let h = hint("implib-gen: libvulkan.so.1: failed to load library 'libvulkan.so.1' via dlopen: libvulkan.so.1: cannot open shared object file: No such file or directory\nIt: Assertion `0' failed.").unwrap();
        assert!(h.contains("Vulkan") && h.ends_with("it looked for libvulkan.so.1."), "{h}");
        assert_eq!(hint(&format!("cannot load libvulkan.so.1: cannot open shared object file\n{}", "it goes on without. ".repeat(30))), None);
        let h = hint("0024:err:module:import_dll Library FOX.dll (which is needed by L\"Z:\\\\x.exe\") not found\n0024:err:x").unwrap();
        assert!(h.contains("not there: FOX.dll."), "{h}");
        let h = hint("wine: Unhandled page fault on read access to 0000000000000000 at address 0000000140001480 (thread 00d4), starting debugger...\n00f4:err:x").unwrap();
assert!(h.contains("memory that does not belong"), "{h}");
        assert!(hint("wine: Unimplemented function a.dll.b called at address 0014 (thread 1)").unwrap().ends_with("yet: a.dll.b."));
        assert!(hint("wine: Unhandled division by zero at address 0014 (thread 1), starting").unwrap().contains("“division by zero”"));
        assert_eq!(hint("all is well"), None);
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
        assert!(matches!(run("#!/usr/bin/env bash\n"), Answer::No(w) if w.contains("does not have it")));
        assert!(matches!(run("#!/usr/bin/env -S python3.11 -u\n"), Answer::No(w) if w.starts_with("Python programs")));
        assert!(matches!(run("#!/bin/sh\r\necho\r\n"), Answer::No(w) if w.contains("Windows")));
        assert_eq!(look("x.sh", b"echo hi\n").unwrap().answer, Answer::Yes(sh(&[])));
        assert!(look("x.py", b"print('hi')\n").unwrap().text);
        let p = look("x.bat", b"@echo off\r\n").unwrap();
        assert!(p.text && matches!(p.answer, Answer::Yes(Run::Windows(_))));
        assert!(matches!(look("x.ps1", b"Write-Host hi\r\n").unwrap().answer, Answer::No(_)));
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
        let runs = |net| Answer::Yes(Run::Windows(Kind { file: Form::Program, net, console: net }));
        assert_eq!(p.answer, runs(false));
        // one for a black window, for .NET, that asks for a library
        put(&mut b, 24 + 128 + 68, 3, 2);
        put(&mut b, 24 + 128, 0x20B, 2);
        put(&mut b, 24 + 128 + 112 + 14 * 8, 1, 4);
        put(&mut b, 24 + 128 + 112 + 8, 0x1000 + 300, 4);
        put(&mut b, s + 12, 0x1000, 4);
        put(&mut b, 900 + 12, 0x1000 + 350, 4);
        b[950..960].copy_from_slice(b"D3D12.dll\0");
        let p = look("x.exe", &b).unwrap();
        assert_eq!(p.answer, runs(true));
        assert!(p.facts[1].contains("DirectX 12"));
        put(&mut b, 150, 0x2000, 2);
        assert_eq!(look("x.dll", &b).unwrap().kind, "part of a Windows program");

        let mut b = [b"MZ".to_vec(), vec![0; 58], vec![64, 0, 0, 0], b"NE".to_vec(), vec![0; 200]].concat();
        assert_eq!(look("x.exe", &b).unwrap().answer, runs(false));
        b[64 + 0x36] = 1;
        assert_eq!(look("x.exe", &b).unwrap().kind, "program for OS/2");
        assert!(matches!(look("x.msi", &[0xD0, 0xCF, 0x11, 0xE0]).unwrap().answer, Answer::Yes(_)));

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
            assert_eq!(knows_windows(&p, &Run::Itself) == Windows::Maybe, there, "{at}");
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
