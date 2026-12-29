//! Programs from elsewhere that have a place in the Start menu.
//!
//! They say so in the way that is usual on Linux: with a small text file, a
//! ".desktop file", in a folder in the user's home. Candor writes one when it
//! fetches a browser, and many programs write their own when they are first
//! run. Whatever can write there has been run before, so starting it from
//! there asks no more questions.

use crate::windows;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Installed {
    pub name: String,
    pub about: String,
    /// Other words to find it by, lower case.
    pub words: String,
    pub file: PathBuf,
    /// What follows the program on its command line. None stands for whatever
    /// it is asked to open.
    args: Vec<Option<String>>,
    /// A PNG picture, or something of Windows' that has one in it.
    pub icon: Option<PathBuf>,
    /// The kinds of files and links that it opens.
    pub opens: Vec<String>,
    /// Where it says all this.
    pub entry: PathBuf,
}

pub fn folder() -> PathBuf {
    folder_of(&crate::settings::home())
}

pub fn folder_of(home: &Path) -> PathBuf {
    home.join(".local/share/applications")
}

/// All that are there, by name.
pub fn list() -> Vec<Installed> {
    list_of(&crate::settings::home())
}

pub fn list_of(home: &Path) -> Vec<Installed> {
    let entries = std::fs::read_dir(folder_of(home)).into_iter().flatten().flatten().take(500);
    let mut v: Vec<Installed> = entries.filter_map(|e| read(&e.path(), home)).collect();
    if windows::place_in(home).join("windows.img").exists() {
        v.extend(windows::start_menu(home).into_iter().map(|(name, link, s)| Installed {
            name: name.chars().take(80).collect(),
            about: s.about.chars().take(200).collect(),
            words: "windows".into(),
            icon: Some(link.clone()),
            file: link.clone(),
            entry: link,
            ..Default::default()
        }));
    }
    v.sort_by_key(|i| (i.name.to_lowercase(), i.entry.clone()));
    v
}

pub fn of_file(home: &Path, file: &Path) -> Option<Installed> {
    list_of(home).into_iter().find(|i| i.file == file)
}

/// Where it is written down which program opens what, for all to read.
const USUAL: &str = ".config/mimeapps.list";

/// The one to show web pages with. If there are several, the one that the
/// user or the program itself made the usual one.
pub fn browser() -> Option<Installed> {
    const WEB: &str = "x-scheme-handler/https";
    let v: Vec<Installed> = list().into_iter().filter(|i| i.opens.iter().any(|o| o == WEB)).collect();
    let usual = small_text(&crate::settings::home().join(USUAL)).and_then(|t| {
        let line = t.lines().find_map(|l| l.trim().strip_prefix(WEB)?.trim_start().strip_prefix('=').map(str::to_string))?;
        Some(line.split(';').next()?.trim().to_string())
    });
    // Some programs that make themselves the usual one add an entry of their own
    // for it, which is not in the menu. It leads to the same place.
    let there = usual.and_then(|u| starts(&small_text(&folder().join(u))?));
    v.iter().find(|i| there.as_ref().is_some_and(|t| i.file == *t || i.file.parent() == t.parent())).or(v.first()).cloned()
}

/// Take out whatever leads to programs in this folder, which is about to go.
pub fn forget(dir: &Path) -> std::io::Result<()> {
    forget_in(&crate::settings::home(), dir)
}

fn forget_in(home: &Path, dir: &Path) -> std::io::Result<()> {
    let mut gone = Vec::new();
    for e in std::fs::read_dir(folder_of(home)).into_iter().flatten().flatten() {
        let entry = e.path().extension().is_some_and(|x| x == "desktop");
        if entry && small_text(&e.path()).and_then(|t| starts(&t)).is_some_and(|f| f.starts_with(dir)) {
            std::fs::remove_file(e.path())?;
            gone.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    let list = home.join(USUAL);
    let Some(old) = small_text(&list) else { return Ok(()) };
    let mut out = String::new();
    for l in old.lines() {
        match l.split_once('=') {
            Some((what, by)) if by.split(';').any(|b| gone.iter().any(|g| g == b.trim())) => {
                let rest: Vec<&str> = by.split(';').filter(|b| !b.is_empty() && !gone.iter().any(|g| g == b.trim())).collect();
                if !rest.is_empty() {
                    out += &format!("{what}={};\n", rest.join(";"));
                }
            }
            _ => out += &format!("{l}\n"),
        }
    }
    crate::settings::write_atomically(&list, out.as_bytes())
}

/// Make the program with this entry the one that opens these.
pub fn make_usual(entry: &str, opens: &[&str]) -> std::io::Result<()> {
    make_usual_in(&crate::settings::home().join(USUAL), entry, opens)
}

fn make_usual_in(list: &Path, entry: &str, opens: &[&str]) -> std::io::Result<()> {
    const HEAD: &str = "[Default Applications]";
    let old = small_text(list).unwrap_or_default();
    let ours = |l: &str| l.split_once('=').is_some_and(|(k, _)| opens.contains(&k.trim()));
    let (mut out, mut inside, mut said) = (String::new(), false, false);
    for l in old.lines() {
        if l.trim().starts_with('[') {
            inside = l.trim() == HEAD;
        }
        if !(inside && ours(l)) {
            out += &format!("{l}\n");
        }
        if inside && !said {
            said = true;
            out.extend(opens.iter().map(|o| format!("{o}={entry}\n")));
        }
    }
    if !said {
        out += &format!("{HEAD}\n");
        out.extend(opens.iter().map(|o| format!("{o}={entry}\n")));
    }
    crate::settings::write_atomically(list, out.as_bytes())
}

impl Installed {
    /// What to give the app "program" to start it, with something to open or not.
    pub fn args(&self, what: Option<&str>) -> Vec<String> {
        let rest = self.args.iter().filter_map(|a| a.clone().or(what.map(String::from)));
        let mut v = vec![self.file.to_string_lossy().into_owned()];
        v.extend(rest);
        if let (Some(w), true) = (what, self.args.iter().all(|a| a.is_some())) {
            v.push(w.into()); // it did not say where, so at the end
        }
        v
    }

    /// A Windows program: its removal is up to the program itself.
    pub fn for_windows(&self) -> bool {
        self.entry.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
    }

    /// The picture's path for `app_tile`, or else the sign all programs share.
    pub fn sign(&self) -> String {
        self.icon.as_ref().map_or("program".into(), |i| i.to_string_lossy().into_owned())
    }
}

/// Those that a search for `query` means, best first. `strong`: only by name.
pub fn search<'a>(list: &'a [Installed], query: &str, strong: bool) -> Vec<&'a Installed> {
    let q = query.trim().to_lowercase();
    let named = |i: &&Installed| i.name.to_lowercase().starts_with(&q);
    let about = |i: &&Installed| i.name.to_lowercase().contains(&q) || i.words.split_whitespace().any(|w| w.starts_with(&q));
    if strong { list.iter().filter(named).collect() } else { list.iter().filter(|i| !named(i) && about(i)).collect() }
}

/// Read a small file. Not a link, a pipe or a device: the steward reads these
/// too, and is not to be led astray or kept waiting.
fn small_text(p: &Path) -> Option<String> {
    let f = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(p).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut b = Vec::new();
    f.take(100_000).read_to_end(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b).into_owned())
}

fn read(p: &Path, home: &Path) -> Option<Installed> {
    if p.extension()? != "desktop" {
        return None;
    }
    let mut i = parse(&small_text(p)?, home)?;
    i.entry = p.into();
    Some(i)
}

/// Only the first part is about the program itself.
fn pairs(text: &str) -> Vec<(&str, &str)> {
    let lines = text.lines().map(str::trim).skip_while(|l| *l != "[Desktop Entry]").skip(1).take_while(|l| !l.starts_with('['));
    lines.filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect()
}

/// The program that an entry starts, whether it is in the menu or not.
fn starts(text: &str) -> Option<PathBuf> {
    let exec = pairs(text).into_iter().find(|p| p.0 == "Exec")?.1;
    split(exec).map(|s| s.0)
}

/// The program, and what follows it.
fn split(exec: &str) -> Option<(PathBuf, impl Iterator<Item = String>)> {
    let mut words = command(exec).into_iter();
    let mut file = words.next()?;
    if file == "env" || file.ends_with("/env") {
        file = words.find(|w| !w.contains('='))?;
    }
    Some((file.into(), words))
}

fn parse(text: &str, home: &Path) -> Option<Installed> {
    let pairs = pairs(text);
    let get = |k: &str| pairs.iter().find(|p| p.0 == k).map(|p| p.1).unwrap_or("");
    if get("Type") != "Application" || get("NoDisplay") == "true" || get("Hidden") == "true" {
        return None;
    }
    let (file, words) = split(get("Exec"))?;
    if !file.is_absolute() || !file.is_file() {
        return None; // it is gone
    }
    let args = words.filter_map(|w| match w.as_str() {
        "%u" | "%U" | "%f" | "%F" => Some(None),
        "%i" | "%c" | "%k" => None,
        _ => Some(Some(w.replace("%%", "%"))),
    });
    let name = match get("Name") {
        "" => file.file_name()?.to_string_lossy().into_owned(),
        n => n.chars().take(80).collect(),
    };
    let about = if get("Comment").is_empty() { get("GenericName") } else { get("Comment") };
    Some(Installed {
        name,
        about: about.chars().take(200).collect(),
        words: format!("{} {}", get("Keywords"), get("GenericName")).to_lowercase().replace(';', " "),
        args: args.collect(),
        icon: icon(get("Icon"), home),
        opens: get("MimeType").split(';').filter(|m| !m.is_empty()).map(String::from).collect(),
        file,
        entry: PathBuf::new(),
    })
}

/// Take a command line apart: words, with "quotes" and \ as in the standard.
fn command(s: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted) = (vec![], None::<String>, false);
    let mut c = s.chars();
    while let Some(x) = c.next() {
        match x {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' => word.get_or_insert_default().extend(c.next()),
            ' ' | '\t' if !quoted => out.extend(word.take()),
            x => word.get_or_insert_default().push(x),
        }
    }
    out.extend(word);
    out
}

fn icon(name: &str, home: &Path) -> Option<PathBuf> {
    let p = PathBuf::from(name);
    if p.is_absolute() {
        return (p.extension().is_some_and(|e| e == "png") && p.is_file()).then_some(p);
    }
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let at = |size: &str| home.join(format!(".local/share/icons/hicolor/{size}/apps/{name}.png"));
    ["128x128", "256x256", "64x64", "48x48", "512x512", "32x32"].iter().map(|s| at(s)).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_introduces_itself() {
        let d = std::env::temp_dir().join(format!("candor-installed-{}", std::process::id()));
        let apps = folder_of(&d);
        std::fs::create_dir_all(&apps).unwrap();
        let exe = d.join("My Games/fox");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "x").unwrap();
        std::fs::write(d.join("pic.png"), "x").unwrap();
        let text = format!(
            "# hello\n[Desktop Entry]\nType=Application\nName=Fox\nName[de]=Fuchs\nComment=Runs about\nKeywords=animal;Red;\n\
             Exec=env A=1 \"{}\" --new-window %u --rate=50%%\nIcon={}\nMimeType=text/html;x-scheme-handler/https;\n\n[Desktop Action x]\nName=Other\n",
            exe.display(),
            d.join("pic.png").display()
        );
        std::fs::write(apps.join("fox.desktop"), &text).unwrap();
        std::fs::write(apps.join("gone.desktop"), "[Desktop Entry]\nType=Application\nName=Gone\nExec=/nowhere/at/all\n").unwrap();
        std::fs::write(apps.join("hidden.desktop"), text.replace("Name=Fox", "NoDisplay=true")).unwrap();
        std::fs::write(apps.join("notes.txt"), &text).unwrap();
        // nothing to read here, and no waiting for it either
        let pipe = std::ffi::CString::new(apps.join("pipe.desktop").to_string_lossy().into_owned()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);

        let v = list_of(&d);
        assert_eq!(v.len(), 1, "{v:?}");
        let f = &v[0];
        assert_eq!((f.name.as_str(), f.about.as_str()), ("Fox", "Runs about"));
        assert!(f.words.contains("red"));
        assert_eq!(f.icon, Some(d.join("pic.png")));
        let exe = exe.to_string_lossy().into_owned();
        assert_eq!(f.args(None), [exe.clone(), "--new-window".into(), "--rate=50%".into()]);
        assert_eq!(f.args(Some("https://x.example/")), [exe, "--new-window".into(), "https://x.example/".into(), "--rate=50%".into()]);
        assert_eq!(of_file(&d, &f.file).unwrap().name, "Fox");
        let found = |q, strong| search(&v, q, strong).len();
        assert_eq!((found("fo", true), found("fo", false), found("red", false), found("blue", false)), (1, 0, 1, 0));

        // and when the program goes, so does all that leads to it
        std::fs::create_dir_all(d.join(".config")).unwrap();
        std::fs::write(d.join(USUAL), "[Default Applications]\na/b=fox.desktop\nc/d=hidden.desktop;gone.desktop;\ne/f=gone.desktop\n").unwrap();
        forget_in(&d, &d.join("My Games")).unwrap();
        assert!(!apps.join("fox.desktop").exists() && !apps.join("hidden.desktop").exists());
        assert!(apps.join("gone.desktop").exists() && apps.join("notes.txt").exists());
        assert_eq!(std::fs::read_to_string(d.join(USUAL)).unwrap(), "[Default Applications]\nc/d=gone.desktop;\ne/f=gone.desktop\n");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn who_opens_what_is_written_down_once() {
        let p = std::env::temp_dir().join(format!("candor-usual-{}", std::process::id()));
        std::fs::write(&p, "[Added Associations]\ntext/html=a.desktop\n[Default Applications]\ntext/html=b.desktop\ntext/plain=c.desktop\n").unwrap();
        for _ in 0..2 {
            make_usual_in(&p, "fox.desktop", &["text/html", "x-scheme-handler/https"]).unwrap();
            let t = std::fs::read_to_string(&p).unwrap();
            assert_eq!(t, "[Added Associations]\ntext/html=a.desktop\n[Default Applications]\ntext/html=fox.desktop\nx-scheme-handler/https=fox.desktop\ntext/plain=c.desktop\n");
        }
        std::fs::remove_file(&p).unwrap();
        make_usual_in(&p, "fox.desktop", &["text/html"]).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "[Default Applications]\ntext/html=fox.desktop\n");
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn command_lines() {
        assert_eq!(command(r#"/a/b  "c d" e\ f "" "x\"y""#), ["/a/b", "c d", "e f", "", "x\"y"]);
        assert!(command("  ").is_empty());
    }
}
