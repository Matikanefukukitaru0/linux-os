//! Opens a file that is a program: asks before the first time, runs it, and
//! says plainly why if this PC cannot.
//!
//! Text programs get a window like the Terminal's. For programs that open
//! windows of their own, this stays in the background and passes on how they
//! ended, so that "Why?" can tell about it.

use crate::terminal::Terminal;
use candor_core::keys::Key;
use candor_core::program::{self, Answer, Program, Run, Windows};
use candor_core::proto::{Act, FromSteward, Link, ToSteward};
use candor_core::settings::home;
use candor_core::{installed, windows, words};
use candor_ui::client::{run as window, App};
use candor_ui::geom::rect;
use candor_ui::text::{self, Font};
use candor_ui::ui::{own_picture, tile, Kind, Ui};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn run(args: &[String]) {
    // "--go": the user has just said yes
    // "--anyway": and without something that it should have
    let anyway = args.first().is_some_and(|a| a == "--anyway");
    let go = anyway || args.first().is_some_and(|a| a == "--go");
    let Some(path) = args.get(go as usize).map(PathBuf::from) else { return };
    let known = program::identify(&path);
    match known.as_ref().map(|p| &p.answer) {
        // Whoever cannot run it yet is told what is missing, and gets it with one click.
        Some(Answer::Yes(Run::Windows(k))) if (go || trusted(&path)) && !able(k) && !(anyway && windows::here()) => {
            crate::files::launch(&mut Link::connect().ok(), "windows", &[path.to_string_lossy().into_owned()]);
        }
        Some(Answer::Yes(r)) if go || trusted(&path) => start(&path, r, args.get(go as usize + 1..).unwrap_or(&[])),
        _ => window(Ask::new(path, known)),
    }
}

/// Has there been a yes to this one? Whatever is in the Start menu was put
/// there by something that got one, and renews itself without asking again.
fn trusted(path: &Path) -> bool {
    program::approved(path) || installed::of_file(&home(), path).is_some()
}

/// Is all here that such a program needs?
fn able(k: &program::Kind) -> bool {
    windows::here() && (!k.net || windows::net_here())
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

// ---- the question, or the explanation ----

struct Ask {
    path: PathBuf,
    runs: bool,
    text: bool,
    console: bool,
    title: String,
    /// What it is, how large, and where.
    about: String,
    words: Vec<String>,
    facts: Vec<String>,
    height: i32,
    link: Option<Link>,
    shown: Option<Instant>,
}

const WIDTH: i32 = 480;
const SIDE: i32 = 24;
const ROOM: i32 = WIDTH - 2 * SIDE;
const GAP: i32 = 10;

impl Ask {
    fn new(path: PathBuf, known: Option<Program>) -> Ask {
        let name = name_of(&path);
        let mut a = Ask { runs: false, text: false, console: false, title: format!("“{name}” cannot run here"), about: String::new(), words: vec![], facts: vec![], height: 0, link: Link::connect().ok(), shown: None, path };
        let size = std::fs::metadata(&a.path).map_or(String::new(), |m| words::size(m.len()));
        let Some(p) = known else {
            a.words.push(if a.path.exists() { "There is nothing in this file that could be run." } else { "This file is not there any more." }.into());
            a.height = a.measure();
            return a;
        };
        a.about = format!("{}, {size}, {}", capital(&p.kind), program::place(&a.path));
        (a.text, a.facts) = (p.text, p.facts);
        match p.answer {
            Answer::No(why) => a.words.push(why),
            Answer::Yes(how) => {
                a.runs = true;
                if let Run::Windows(k) = how {
                    a.console = k.console;
                    if !able(&k) {
                        a.facts.push("It takes something that this PC does not have yet. Candor offers to get it next.".into());
                    }
                }
                a.title = format!("Run “{name}”?");
                a.words.push("Only run what you trust. Like every app, it can read, change and delete your files and use the internet. It cannot change Candor itself.".into());
                a.facts.push(match program::stick(&a.path) {
                    Some(s) => format!("Things on “{s}” are asked about every time."),
                    None => "You are only asked again if the file changes.".into(),
                });
            }
        }
        a.height = a.measure();
        a
    }

    fn measure(&self) -> i32 {
        let of = |s: &String, size: f32| text::wrap(Font::Ui, size, s, ROOM as f32).len() as i32 * text::line_height(size) + GAP;
        SIDE + 48 + 16 + self.words.iter().map(|w| of(w, 14.0)).sum::<i32>() + self.facts.iter().map(|w| of(w, 13.0)).sum::<i32>() + 8 + 34 + SIDE - 4
    }
}

impl App for Ask {
    fn id(&self) -> &'static str {
        "program"
    }
    fn title(&self) -> String {
        name_of(&self.path)
    }
    fn size(&self) -> (i32, i32) {
        (WIDTH, self.height)
    }
    fn min_size(&self) -> (i32, i32) {
        (WIDTH, self.height)
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full().inset2(SIDE, 0);
        r.cut_top(SIDE);
        let mut head = r.cut_top(48);
        let pic = head.cut_left(48);
        let (ic, color) = match (self.runs, self.text || self.console) {
            (true, false) => ("app-window", 0x2B8A9E),
            (true, true) => ("terminal", 0x3E8E7E),
            _ => ("app-window", 0x8A93A3),
        };
        let own = windows::may_have_picture(&self.path) && own_picture(&mut ui.cv, pic, &self.path.to_string_lossy());
        if !own {
            tile(&mut ui.cv, pic, ic, color);
        }
        head.cut_left(14);
        let top = head.cut_top(26);
        ui.heading(top, &self.title);
        ui.dim(rect(head.x, head.y, head.w, 20), &self.about);
        r.cut_top(16);
        for w in &self.words {
            let used = ui.para(r, w, 14.0, th.text);
            r.cut_top(used + GAP);
        }
        for w in &self.facts {
            let used = ui.para(r, w, 13.0, th.dim);
            r.cut_top(used + GAP);
        }
        let full = ui.full();
        let mut f = rect(SIDE, full.bottom() - SIDE + 4 - 34, full.w - 2 * SIDE, 34);
        let mut buttons = vec![];
        if self.runs {
            buttons.push(("Run", Kind::Main, 1));
            buttons.push(("Cancel", Kind::Normal, 0));
        } else {
            buttons.push(("Close", if self.text { Kind::Normal } else { Kind::Main }, 0));
        }
        if self.text {
            buttons.insert(self.runs as usize, ("Open in Notepad", if self.runs { Kind::Normal } else { Kind::Main }, 2));
        }
        let mut chosen = None;
        let first = buttons[0].2;
        for (label, kind, what) in buttons {
            let b = f.cut_right(Ui::button_width(label));
            f.cut_right(8);
            if ui.button(b, label, kind) {
                chosen = Some(what);
            }
        }
        // the key that opened the file must not answer the question as well
        let ready = self.shown.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(500);
        if ui.shortcut(Key::Enter, false, false) && (ready || !self.runs) {
            chosen = Some(first);
        }
        if ui.shortcut(Key::Escape, false, false) {
            chosen = Some(0);
        }
        let file = self.path.to_string_lossy().into_owned();
        match chosen {
            Some(1) => {
                program::approve(&self.path);
                crate::files::launch(&mut self.link, "program", &["--go".into(), file]);
            }
            Some(2) => crate::files::launch(&mut self.link, "notepad", &[file]),
            Some(_) => {}
            None => return,
        }
        ui.close();
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

// ---- running it ----

fn start(path: &Path, how: &Run, more: &[String]) {
    wait_for_bus();
    let mut how = how.clone();
    let mut _image = None;
    if how == Run::Image {
        // the steward may only open it while it is open here
        _image = std::fs::File::open(path).ok();
        how = match _image.as_ref().map_or(Err("It is gone.".into()), |f| open_image(f.as_raw_fd())) {
            Ok(folder) => Run::Inside(folder),
            Err(why) => {
                let p = Program { kind: "AppImage".into(), facts: vec![], text: false, answer: Answer::No(why) };
                return window(Ask::new(path.into(), Some(p)));
            }
        };
    }
    // what they share has to be there for as long as this one runs
    let mut _shared = None;
    if let Run::Windows(_) = how {
        match crate::wine::ready() {
            Ok(s) => _shared = Some(s),
            Err(why) => {
                let p = Program { kind: "Windows program".into(), facts: vec![], text: false, answer: Answer::No(why) };
                return window(Ask::new(path.into(), Some(p)));
            }
        }
    } else {
        crate::x11::attend();
    }
    let mut t = Terminal::program(path, &how, more);
    let sure = program::knows_windows(path, &how);
    let mut first = false;
    if opens_windows(&mut t, sure, path, &mut first) {
        t.leave_likewise();
    }
    // The first copy may be gone by now, for example because of what it was
    // told. The steward explains that, and this one has nothing to add.
    if sure != Windows::No && t.over() && (show_first_copy(path) || first && t.went_well()) {
        return;
    }
    window(t);
}

/// The message bus is started together with the first program that may use it.
fn wait_for_bus() {
    let Some(at) = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().and_then(|a| a.strip_prefix("unix:path=").map(PathBuf::from)) else { return };
    let began = Instant::now();
    while std::os::unix::net::UnixStream::connect(&at).is_err() && began.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Some programs only run once: a second copy tells the first one what it was
/// asked to do, and leaves. Then the first one is what the user wants to see.
fn show_first_copy(path: &Path) -> bool {
    let Ok(mut link) = Link::connect() else { return false };
    link.send(&ToSteward::Watch);
    let me = own_id();
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(3) && !link.closed {
        for m in link.receive::<FromSteward>() {
            if let FromSteward::State(s) = m {
                let first = s.apps.iter().find(|a| a.id != me && a.is(path));
                if let Some(a) = first.filter(|a| !a.starting) {
                    link.send(&ToSteward::Do(Act::Show(a.id.clone())));
                }
                return first.is_some();
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// What the steward calls this app.
fn own_id() -> String {
    let me = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    me.trim().rsplit('/').next().unwrap_or("").to_string()
}

pub fn open_image(fd: i32) -> Result<String, String> {
    let mut link = Link::connect().map_err(|e| format!("The steward does not answer: {e}"))?;
    link.send(&ToSteward::OpenImage { fd });
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(60) && !link.closed {
        let mut p = libc::pollfd { fd: link.fd(), events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut p, 1, 1000) };
        link.flush();
        for m in link.receive::<FromSteward>() {
            if let FromSteward::Image(r) = m {
                return r;
            }
        }
    }
    Err("It could not be opened: there was no answer.".into())
}

/// Wait and see whether it opens a window. If it does, this only returns when
/// it is over, and with it whatever it started that has a window or is busy.
/// False if it turns out to be a text program after all.
/// `first` becomes true if another copy of it was running already.
fn opens_windows(t: &mut Terminal, sure: Windows, path: &Path, first: &mut bool) -> bool {
    t.stay(true);
    let seen = watch(t, sure, path, first);
    t.stay(false);
    seen
}

fn watch(t: &mut Terminal, sure: Windows, path: &Path, first: &mut bool) -> bool {
    let for_windows = program::for_windows(path);
    let me = own_id();
    let connect = || {
        let mut l = Link::connect().ok()?;
        l.send(&ToSteward::Watch);
        Some(l)
    };
    let mut link = connect();
    let began = Instant::now();
    let mut seen = false;
    // when anything last happened after the program itself had ended
    let mut busy: Option<Instant> = None;
    let mut worked = began;
    loop {
        let over = t.over();
        if over && !t.left_something() {
            return seen;
        }
        // once it has a window, only its end is of interest
        if seen && !over {
            link = None;
        } else if link.is_none() {
            link = connect();
        }
        let news = link.iter().map(|l| (l.fd(), l.wants_write()));
        let mut fds: Vec<libc::pollfd> = t
            .fds()
            .into_iter()
            .chain(news)
            .map(|(fd, out)| libc::pollfd { fd, events: libc::POLLIN | if out { libc::POLLOUT } else { 0 }, revents: 0 })
            .collect();
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, if seen && !over { -1 } else { 200 }) };
        t.ready();
        let Some(l) = &mut link else {
            if over || !seen {
                return seen; // the steward is gone, and so are we soon
            }
            continue;
        };
        l.flush();
        if l.closed {
            return seen;
        }
        for m in l.receive::<FromSteward>() {
            if let FromSteward::State(s) = m {
                *first |= s.apps.iter().any(|a| a.id != me && a.is(path));
                // we have no window, so any window has to be its own
                let Some(a) = s.apps.iter().find(|a| a.id == me) else { continue };
                seen |= a.open;
                if a.open || a.cpu > 0.02 || a.disk > 0.0 {
                    busy = None;
                    worked = Instant::now();
                }
            }
        }
        if t.over() && busy.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(10) {
            return seen; // some helper that was never told to go
        }
        // Large programs take their time on a small PC, and many print
        // something along the way. One that wants single keys is a text program.
        // One that knows nothing of windows may still be there only to start one that does.
        let working = worked.elapsed() < Duration::from_secs(2);
        let (talking, silent) = match sure {
            // what Wine says is seldom about the program
            Windows::Yes if for_windows => (120, 180),
            Windows::Yes => (45, 60),
            _ if t.over() => (2, 60),
            Windows::Maybe => (2, if working { 30 } else { 12 }),
            Windows::No => (0, if working { 12 } else { 2 }),
        };
        let waited = began.elapsed().as_secs();
        if !seen && (t.wants_keys() || t.spoke() && waited >= talking || waited >= silent) {
            return false;
        }
    }
}
