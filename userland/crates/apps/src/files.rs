//! Files. What sets it apart is the copying: see `candor_core::files`.

use crate::pick::places;
use candor_core::files::{self, bin, Answer, Job, News, Progress, Work};
use candor_core::keys::Key;
use candor_core::proto::{Act, Drive, DriveState, FromSteward, Link, State, ToSteward};
use candor_core::settings::{home, Settings};
use candor_core::program::{self, Answer as CanRun};
use candor_core::{apps, clock, packed, windows, words};
use candor_ui::canvas::rgb;
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::Font;
use candor_ui::ui::{entry, id_of, own_picture, separator, Align, Button, Cmd, Ev, Kind, Ui};
use std::collections::BTreeSet;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

#[derive(Clone, PartialEq, Debug)]
enum Place {
    Pc,
    Bin,
    Dir(PathBuf),
}

struct Item {
    name: String,
    path: PathBuf,
    dir: bool,
    size: u64,
    time: i64,
    /// For things in the bin: where they were.
    from: String,
    /// For programs: icon, colour, and whether it can probably run.
    program: Option<(&'static str, u32, bool)>,
}

struct Running {
    title: String,
    /// The stick it goes to, for the last word on whether it can be unplugged.
    to: Option<PathBuf>,
    news: Receiver<News>,
    answer: Sender<(Answer, bool)>,
    stop: Arc<AtomicBool>,
    p: Progress,
    clash: Option<String>,
    all: bool,
}

enum Box_ {
    Delete(Vec<PathBuf>),
    EmptyBin,
    /// A packed file, what is known about it, and whether it can be unpacked.
    Unpack(PathBuf, String, bool),
    Say(&'static str, String),
    About(String, Vec<(String, String)>),
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Size,
    Time,
}

pub struct Files {
    at: Place,
    back: Vec<Place>,
    forward: Vec<Place>,
    list: Vec<Item>,
    problem: Option<String>,
    picked: BTreeSet<String>,
    /// Where a Shift-selection starts.
    anchor: Option<String>,
    sort: Sort,
    down: bool,
    renaming: Option<(String, String)>,
    menu: Option<((i32, i32), bool)>,
    boxed: Option<Box_>,
    runs: Vec<Running>,
    done: Option<String>,
    link: Option<Link>,
    state: State,
    /// Tells us when the folder changes.
    watch: RawFd,
    /// Helper threads ring this.
    bell: RawFd,
    settings: Settings,
    typed: (String, std::time::Instant),
    /// Go into this folder once it has been unpacked.
    follow: Option<PathBuf>,
}

const ROW: i32 = 32;

impl Files {
    pub fn new(args: &[String]) -> Self {
        let mut f = Files {
            at: Place::Pc,
            back: vec![],
            forward: vec![],
            list: vec![],
            problem: None,
            picked: BTreeSet::new(),
            anchor: None,
            sort: Sort::Name,
            down: false,
            renaming: None,
            menu: None,
            boxed: None,
            runs: vec![],
            done: None,
            link: Link::connect().ok(),
            state: State::default(),
            watch: unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) },
            bell: unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) },
            settings: Settings::load(),
            typed: (String::new(), std::time::Instant::now()),
            follow: None,
        };
        if let Some(l) = &mut f.link {
            l.send(&ToSteward::Watch);
        }
        let to = match args.first().map(String::as_str) {
            Some("pc:") => Place::Pc,
            Some("recycle:") => Place::Bin,
            // a file: show where it is, and what can be done with it
            Some(p) if Path::new(p).is_file() => {
                let p = PathBuf::from(p);
                f.show(Place::Dir(p.parent().unwrap_or(Path::new("/")).into()));
                f.picked = [p.file_name().unwrap_or_default().to_string_lossy().into_owned()].into();
                if packed::kind(&p).is_some() {
                    f.ask_unpack(&p);
                }
                return f;
            }
            Some(p) => Place::Dir(p.into()),
            None => Place::Dir(home()),
        };
        f.show(to);
        f
    }

    fn dir(&self) -> Option<PathBuf> {
        match &self.at {
            Place::Dir(d) => Some(d.clone()),
            Place::Bin => Some(bin().join("files")),
            Place::Pc => None,
        }
    }

    fn go(&mut self, to: Place) {
        if to != self.at {
            self.back.push(self.at.clone());
            self.forward.clear();
        }
        self.show(to);
    }

    fn show(&mut self, to: Place) {
        self.at = to;
        self.picked.clear();
        self.anchor = None;
        self.renaming = None;
        self.done = None;
        // a new inotify descriptor would change what we wait on; swap watches instead
        for wd in 1..64 {
            unsafe { libc::inotify_rm_watch(self.watch, wd) };
        }
        if let Some(d) = self.dir() {
            if self.at == Place::Bin {
                let _ = std::fs::create_dir_all(&d);
            }
            let c = std::ffi::CString::new(d.as_os_str().as_encoded_bytes()).unwrap_or_default();
            let what = libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVE | libc::IN_CLOSE_WRITE | libc::IN_DELETE_SELF | libc::IN_ATTRIB;
            unsafe { libc::inotify_add_watch(self.watch, c.as_ptr(), what) };
        }
        self.read();
    }

    fn read(&mut self) {
        self.list.clear();
        self.problem = None;
        let Some(d) = self.dir() else { return };
        match std::fs::read_dir(&d) {
            Err(e) => {
                self.problem = Some(match e.raw_os_error() {
                    Some(libc::ENOENT) => "This folder is not there any more.".into(),
                    Some(libc::EACCES) => "You are not allowed to look in this folder.".into(),
                    _ => files::plain(&e, &d.file_name().unwrap_or_default().to_string_lossy()),
                });
            }
            Ok(r) => {
                // looking into files takes time on a slow stick, so not into thousands
                let mut looks = 300;
                for e in r.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let path = e.path();
                    if name.starts_with('.') || name == "System Volume Information" || name == "lost+found" {
                        continue;
                    }
                    let m = std::fs::metadata(&path).or_else(|_| e.metadata());
                    let from = if self.at == Place::Bin {
                        files::origin_of(&path).and_then(|p| Some(p.parent()?.to_string_lossy().into_owned())).unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let dir = m.as_ref().is_ok_and(|m| m.is_dir());
                    let program = if dir || looks == 0 { None } else { program::glance(&path) };
                    looks -= !dir as u32 * (looks > 0) as u32;
                    self.list.push(Item {
                        dir,
                        program,
                        size: m.as_ref().map_or(0, |m| m.len()),
                        time: m.as_ref().map_or(0, std::os::unix::fs::MetadataExt::mtime),
                        name,
                        path,
                        from,
                    });
                }
            }
        }
        self.order();
        let names: BTreeSet<&String> = self.list.iter().map(|i| &i.name).collect();
        self.picked.retain(|p| names.contains(p));
    }

    fn order(&mut self) {
        let (sort, down) = (self.sort, self.down);
        self.list.sort_by(|a, b| {
            let o = match sort {
                Sort::Name => natural(&a.name).cmp(&natural(&b.name)),
                Sort::Size => a.size.cmp(&b.size),
                Sort::Time => a.time.cmp(&b.time),
            };
            b.dir.cmp(&a.dir).then(if down { o.reverse() } else { o })
        });
    }

    fn chosen(&self) -> Vec<PathBuf> {
        self.list.iter().filter(|i| self.picked.contains(&i.name)).map(|i| i.path.clone()).collect()
    }

    fn open_item(&mut self, path: &Path, dir: bool) {
        if dir {
            return self.go(Place::Dir(path.into()));
        }
        if self.at == Place::Bin {
            self.boxed = Some(trouble("Put it back first, then you can open it.".into()));
            return;
        }
        let (app, args) = apps::opener(path);
        if app == "files" {
            return self.ask_unpack(path);
        }
        launch(&mut self.link, &app, &args);
    }

    /// Programs inside a packed file do not find what lies next to them, and
    /// what is changed in there is easily lost. So there is no looking around
    /// in it: it is unpacked first, and that is said.
    fn ask_unpack(&mut self, p: &Path) {
        let (mut text, mut can) = ("Its contents are put next to it, in a folder of their own.".to_string(), true);
        match packed::kind(p) {
            Some(packed::Kind::Zip) => match packed::look(p) {
                Ok(c) if c.locked => (text, can) = ("It is locked with a password. Candor cannot open those yet.".into(), false),
                Ok(c) => text = format!("It holds {}, {} in all. They are put next to it, in a folder of their own.", if c.files == 1 { "one file".into() } else { format!("{} files", c.files) }, words::size(c.bytes)),
                Err(e) => (text, can) = (e, false),
            },
            Some(packed::Kind::One(_)) => text = format!("It holds one file, “{}”, which is put next to it.", packed::bare(p)),
            Some(packed::Kind::Other(what)) => (text, can) = (format!("This is a {what}. Candor cannot unpack those yet, only .zip, .tar, .gz, .xz, .bz2 and .zst."), false),
            _ => {}
        }
        self.boxed = Some(Box_::Unpack(p.into(), text, can));
    }

    fn start(&mut self, title: String, job: Job) {
        let (nt, news) = channel();
        let (answer, answers) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let bell = self.bell;
        let to = match &job {
            Job::Copy { to, .. } | Job::Move { to, .. } => Some(to.clone()),
            Job::Unpack(p) => p.parent().map(Path::to_path_buf),
            _ => None,
        };
        let w = Work {
            stop: stop.clone(),
            tell: Box::new(move |n| {
                let _ = nt.send(n);
                unsafe { libc::write(bell, 1u64.to_ne_bytes().as_ptr().cast(), 8) };
            }),
            answers,
        };
        std::thread::spawn(move || files::run(job, w));
        self.done = None;
        self.runs.push(Running { title, to, news, answer, stop, p: Progress::default(), clash: None, all: false });
    }

    fn remove(&mut self) {
        let v = self.chosen();
        if v.is_empty() {
            return;
        }
        if self.at == Place::Bin || !v.iter().all(|p| files::recyclable(p)) {
            self.boxed = Some(Box_::Delete(v));
        } else {
            self.start(format!("Moving {} to the Recycle Bin", things(&v)), Job::Recycle(v));
        }
    }

    fn paste(&mut self, cut: bool, v: Vec<String>) {
        let (Place::Dir(to), false) = (&self.at, v.is_empty()) else { return };
        let from: Vec<PathBuf> = v.into_iter().map(PathBuf::from).collect();
        let (to, what) = (to.clone(), things(&from));
        if cut {
            self.start(format!("Moving {what}"), Job::Move { from, to });
        } else {
            self.start(format!("Copying {what}"), Job::Copy { from, to });
        }
    }

    fn new_folder(&mut self) {
        let Place::Dir(d) = &self.at else { return };
        let p = files::free_name(&d.join("New folder"));
        match std::fs::create_dir(&p) {
            Ok(()) => {
                let n = p.file_name().unwrap().to_string_lossy().into_owned();
                self.read();
                self.picked = [n.clone()].into();
                self.renaming = Some((n.clone(), n));
            }
            Err(e) => self.boxed = Some(trouble(files::plain(&e, "New folder"))),
        }
    }

    fn begin_rename(&mut self) {
        if self.at != Place::Bin && self.picked.len() == 1 {
            let n = self.picked.first().unwrap().clone();
            self.renaming = Some((n.clone(), n));
        }
    }

    fn rename(&mut self) {
        let Some((old, new)) = self.renaming.take() else { return };
        let new = new.trim().to_string();
        let Some(d) = self.dir() else { return };
        if new.is_empty() || new == old {
            return;
        }
        let (a, b) = (d.join(&old), d.join(&new));
        // changing only the case of a name is fine on a FAT stick, where both are the same file
        let same = std::fs::canonicalize(&a).ok().is_some_and(|x| std::fs::canonicalize(&b).is_ok_and(|y| x == y)) || new.to_lowercase() == old.to_lowercase();
        if new.contains('/') {
            self.boxed = Some(trouble("A name cannot contain a / because that separates folders.".into()));
        } else if b.symlink_metadata().is_ok() && !same {
            self.boxed = Some(trouble(format!("There is already something called “{new}” here.")));
        } else if let Err(e) = std::fs::rename(&a, &b) {
            self.boxed = Some(trouble(files::plain(&e, &new)));
        } else {
            self.read();
            self.picked = [new].into();
        }
    }

    fn drive_of(&self, p: &Path) -> Option<&Drive> {
        self.state.drives.iter().find(|d| !d.path.is_empty() && p.starts_with(&d.path))
    }

    fn select(&mut self, name: &str, ctrl: bool, shift: bool) {
        if shift {
            let at = |n: &str| self.list.iter().position(|i| i.name == n);
            let (a, b) = (self.anchor.as_deref().and_then(at).unwrap_or(0), at(name).unwrap_or(0));
            self.picked = self.list[a.min(b)..=a.max(b)].iter().map(|i| i.name.clone()).collect();
            return;
        }
        if ctrl {
            if !self.picked.remove(name) {
                self.picked.insert(name.into());
            }
        } else {
            self.picked = [name.to_string()].into();
        }
        self.anchor = Some(name.into());
    }

    fn keys(&mut self, ui: &mut Ui, view: i32) {
        match &ui.ev {
            Some(Ev::PasteFiles { cut, files }) => {
                let (c, f) = (*cut, files.clone());
                self.paste(c, f);
                ui.ev = None;
                return;
            }
            Some(Ev::Key(_)) => {}
            _ => return,
        }
        let Some(k) = ui.key().cloned() else { return };
        let ctrl = k.mods.only_ctrl();
        match k.key {
            Key::Char('c') | Key::Char('x') if ctrl => self.clip(ui, k.key == Key::Char('x')),
            Key::Char('a') if ctrl => self.picked = self.list.iter().map(|i| i.name.clone()).collect(),
            Key::Char('n') if k.mods.ctrl && k.mods.shift => self.new_folder(),
            Key::F(2) => self.begin_rename(),
            Key::F(5) => self.read(),
            Key::Delete if k.mods.shift && !self.picked.is_empty() => self.boxed = Some(Box_::Delete(self.chosen())),
            Key::Delete => self.remove(),
            Key::Left if k.mods.alt => self.go_back(),
            Key::Right if k.mods.alt => self.go_forward(),
            Key::Up if k.mods.alt => self.up(),
            Key::Backspace => self.go_back(),
            Key::Enter => {
                if let Some(i) = self.list.iter().find(|i| self.picked.contains(&i.name)) {
                    let (p, d) = (i.path.clone(), i.dir);
                    self.open_item(&p, d);
                }
            }
            Key::Up | Key::Down | Key::Home | Key::End if !self.list.is_empty() => {
                let last = self.list.len() - 1;
                let at = self.anchor.as_ref().and_then(|a| self.list.iter().position(|i| i.name == *a));
                let to = match (k.key, at) {
                    (Key::Home, _) | (Key::Down, None) => 0,
                    (Key::End, _) | (Key::Up, None) => last,
                    (Key::Down, Some(i)) => (i + 1).min(last),
                    (_, Some(i)) => i.saturating_sub(1),
                    _ => 0,
                };
                let n = self.list[to].name.clone();
                self.picked = [n.clone()].into();
                self.anchor = Some(n);
                ui.scroll_to("files", to as i32 * ROW, ROW, view);
            }
            // typing a name jumps to it
            _ if k.mods.none() || k.mods.shift && !k.mods.ctrl => {
                let Some(t) = &k.text else { return };
                if self.typed.1.elapsed().as_millis() > 900 {
                    self.typed.0.clear();
                }
                self.typed.0 += &t.to_lowercase();
                self.typed.1 = std::time::Instant::now();
                if let Some(i) = self.list.iter().position(|i| i.name.to_lowercase().starts_with(&self.typed.0)) {
                    let n = self.list[i].name.clone();
                    self.picked = [n.clone()].into();
                    self.anchor = Some(n);
                    ui.scroll_to("files", i as i32 * ROW, ROW, view);
                }
            }
            _ => return,
        }
        ui.ev = None;
    }

    fn clip(&mut self, ui: &mut Ui, cut: bool) {
        let files: Vec<String> = self.chosen().iter().map(|p| p.to_string_lossy().into_owned()).collect();
        if !files.is_empty() {
            ui.mem.cmds.push(Cmd::CopyFiles { cut, files });
        }
    }

    fn go_back(&mut self) {
        if let Some(p) = self.back.pop() {
            self.forward.push(self.at.clone());
            self.show(p);
        }
    }
    fn go_forward(&mut self) {
        if let Some(p) = self.forward.pop() {
            self.back.push(self.at.clone());
            self.show(p);
        }
    }
    fn up(&mut self) {
        let to = match &self.at {
            Place::Pc => return,
            Place::Bin => Place::Pc,
            Place::Dir(d) if *d == home() || d.parent() == Some(Path::new("/media")) => Place::Pc,
            Place::Dir(d) => d.parent().map_or(Place::Pc, |p| Place::Dir(p.into())),
        };
        self.go(to);
    }

    fn heading(&self) -> String {
        match &self.at {
            Place::Pc => "This PC".into(),
            Place::Bin => "Recycle Bin".into(),
            Place::Dir(d) if *d == home() => "Home".into(),
            Place::Dir(d) => d.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned()),
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, mut r: Rect) {
        let th = ui.th;
        ui.cv.fill(rect(r.right() - 1, r.y, 1, r.h), th.line);
        r = r.inset2(8, 8);
        let mut to = None;
        let mut row = |ui: &mut Ui, r: &mut Rect, name: &str, ic: &str, p: Place, now: &Place| {
            let mut c = r.cut_top(34);
            if ui.item(id_of(("side", name)), c, *now == p).click {
                to = Some(p);
            }
            let i = c.cut_left(36);
            ui.icon(i, ic, 18, th.dim);
            ui.label(c, name);
        };
        row(ui, &mut r, "This PC", "cpu", Place::Pc, &self.at);
        row(ui, &mut r, "Home", "house", Place::Dir(home()), &self.at);
        for (n, ic, p) in places().into_iter().take(4) {
            row(ui, &mut r, &n, ic, Place::Dir(p), &self.at);
        }
        row(ui, &mut r, "Recycle Bin", "trash-2", Place::Bin, &self.at);
        r.cut_top(8);
        ui.line(rect(r.x + 6, r.y, r.w - 12, 1));
        r.cut_top(8);
        for d in self.state.drives.iter().filter(|d| !d.path.is_empty()) {
            row(ui, &mut r, &d.name, drive_icon(d), Place::Dir(PathBuf::from(&d.path)), &self.at);
        }
        if let Some(p) = to {
            self.go(p);
        }
    }

    fn pc(&mut self, ui: &mut Ui, mut r: Rect) {
        let th = ui.th;
        r = r.inset(20);
        let s = &self.state;
        let mut to = None;
        let h = r.cut_top(26);
        ui.heading(h, "Disks");
        r.cut_top(8);
        let mut card = |ui: &mut Ui, r: &mut Rect, name: &str, ic: &str, total: u64, free: u64, note: (&str, u32), open: Option<Place>| {
            let mut c = r.cut_top(84);
            r.cut_top(10);
            c.w = c.w.min(560);
            ui.card(c);
            if ui.hit(id_of(("disk", name)), c).click {
                to = open;
            }
            c = c.inset2(16, 12);
            let i = c.cut_left(48);
            ui.icon(i, ic, 32, th.accent);
            c.cut_left(8);
            let mut l = c.cut_top(22);
            let right = l.cut_right(230);
            ui.text(l, name, Font::Bold, 15.0, th.text, Align::Left);
            ui.text(right, note.0, Font::Ui, 13.0, note.1, Align::Right);
            c.cut_top(6);
            let p = c.cut_top(8);
            if total > 0 {
                ui.progress(p, 1.0 - free as f32 / total as f32);
                ui.dim(c, &format!("{} free of {}", words::size(free), words::size(total)));
            } else {
                ui.dim(c, "");
            }
        };
        let own = if s.trying { "Your files, for this session" } else { "Your files" };
        let note = if s.trying { "Kept in memory, gone when switched off" } else { "" };
        card(ui, &mut r, own, "hard-drive", s.disk_total, s.disk_free, (note, th.busy), Some(Place::Dir(home())));
        for d in &s.drives {
            let (text, color) = drive_word(d, th);
            let open = (!d.path.is_empty()).then(|| Place::Dir(PathBuf::from(&d.path)));
            card(ui, &mut r, &d.name, drive_icon(d), d.total, d.free, (&text, color), open);
        }
        if s.drives.is_empty() {
            ui.dim(r.cut_top(24), "USB sticks show up here as soon as you plug them in.");
        }
        if let Some(p) = to {
            self.go(p);
        }
    }

    fn listing(&mut self, ui: &mut Ui, mut r: Rect) {
        let th = ui.th;
        let bin = self.at == Place::Bin;
        // columns
        let mut head = r.cut_top(28);
        ui.cv.fill(rect(head.x, head.bottom() - 1, head.w, 1), th.line);
        head = head.inset2(12, 0);
        head.cut_right(12);
        let cols = if r.w > 560 { [150, 90] } else { [0, 90] };
        let mut again = None;
        let mut col = |ui: &mut Ui, c: Rect, name: &str, s: Sort, align: Align| {
            if ui.item(id_of(("col", name)), c.inset(2), false).click {
                again = Some(s);
            }
            let t = c.inset2(6, 0);
            ui.text(t, name, Font::Ui, 12.5, th.dim, align);
            if self.sort == s {
                let w = candor_ui::text::measure(Font::Ui, 12.5, name) as i32;
                let x = if align == Align::Right { t.right() - w - 18 } else { t.x + w + 4 };
                ui.icon(rect(x, t.y, 14, t.h), if self.down { "chevron-down" } else { "chevron-up" }, 13, th.dim);
            }
        };
        let c = head.cut_right(cols[1]);
        col(ui, c, "Size", Sort::Size, Align::Right);
        if cols[0] > 0 {
            let c = head.cut_right(cols[0]);
            if bin {
                ui.text(c.inset2(6, 0), "Was in", Font::Ui, 12.5, th.dim, Align::Left);
            } else {
                col(ui, c, "Changed", Sort::Time, Align::Left);
            }
        }
        col(ui, head, "Name", Sort::Name, Align::Left);
        if let Some(s) = again {
            self.down = self.sort == s && !self.down;
            self.sort = s;
            self.order();
        }

        let empty = match (&self.problem, self.list.is_empty()) {
            (Some(p), _) => Some(p.clone()),
            (None, true) if bin => Some("The Recycle Bin is empty".into()),
            (None, true) => Some("Nothing here yet".into()),
            _ => None,
        };
        if let Some(t) = &empty {
            ui.text(rect(r.x, r.y + 60, r.w, 30), t, Font::Ui, 15.0, th.dim, Align::Center);
        }
        // background first, so that rows on top of it win
        let back = ui.hit(id_of("background"), r);
        let mut hit_row = false;
        let mut open = None;
        let mut pick = None;
        let mut rename_done = None;
        let zone = &self.settings.zone;
        let h24 = self.settings.clock_24h;
        let now = clock::now();
        let mut renaming = self.renaming.take();
        ui.scroll("files", r, self.list.len() as i32 * ROW + 8, |ui, mut c| {
            c.cut_top(4);
            for it in &self.list {
                let row = c.cut_top(ROW);
                if row.bottom() < r.y || row.y > r.bottom() {
                    continue;
                }
                let on = self.picked.contains(&it.name);
                let mut l = row.inset2(8, 1);
                let h = ui.item(id_of(("file", &it.name)), l, on);
                if h.hover {
                    match &ui.ev {
                        Some(Ev::Down { button, .. }) => {
                            hit_row = true;
                            pick = Some((it.name.clone(), *button == Button::Right && on));
                        }
                        Some(Ev::Up { .. }) => hit_row = true,
                        _ => {}
                    }
                }
                if h.double {
                    open = Some((it.path.clone(), it.dir));
                }
                l = l.inset2(4, 0);
                let i = l.cut_left(32);
                let (ic, color) = it.program.map_or_else(|| kind_icon(&it.name, it.dir, th.dim), |p| (p.0, rgb(p.1)));
                let pic = rect(i.x + (i.w - 20) / 2, i.y + (i.h - 20) / 2, 20, 20);
                if !(it.program.is_some() && windows::may_have_picture(&it.path) && own_picture(&mut ui.cv, pic, &it.path.to_string_lossy())) {
                    ui.icon(i, ic, 19, color);
                }
                let size = l.cut_right(cols[1]).inset2(6, 0);
                if !it.dir {
                    ui.text(size, &words::size(it.size), Font::Ui, 13.0, th.dim, Align::Right);
                }
                if cols[0] > 0 {
                    let t = l.cut_right(cols[0]).inset2(6, 0);
                    let text = if bin {
                        it.from.replace(&*home().to_string_lossy(), "Home")
                    } else {
                        when(zone, it.time, now, h24)
                    };
                    ui.dim(t, &text);
                }
                match &mut renaming {
                    Some((old, new)) if *old == it.name => {
                        if !ui.has_focus("rename") && ui.mem.focus != 1 {
                            let stem = if it.dir { new.len() } else { new.rfind('.').filter(|i| *i > 0).unwrap_or(new.len()) };
                            ui.focus_field("rename", &new.clone(), stem);
                        }
                        let t = ui.field("rename", l.inset2(-4, 1), new, "");
                        if t.done || t.cancelled || (matches!(ui.ev, Some(Ev::Down { .. })) && !ui.has_focus("rename")) {
                            rename_done = Some(!t.cancelled);
                        }
                    }
                    _ => ui.label(l, &it.name),
                }
            }
        });
        self.renaming = renaming;
        if let Some(ok) = rename_done {
            ui.mem.focus = 0;
            if ok {
                self.rename();
            } else {
                self.renaming = None;
            }
        }
        if let Some((n, keep)) = pick {
            if !keep && self.renaming.is_none() {
                let m = ui.mem.mods;
                self.select(&n, m.ctrl, m.shift);
            }
        }
        if let Some((p, d)) = open {
            self.open_item(&p, d);
        }
        if back.hover && !hit_row && matches!(ui.ev, Some(Ev::Down { .. })) {
            self.picked.clear();
        }
        if back.hover || hit_row {
            if let Some(Ev::Up { button: Button::Right }) = ui.ev {
                self.menu = Some((ui.mouse, hit_row));
            }
        }
        if self.renaming.is_none() {
            self.keys(ui, r.h);
        }
    }

    fn menus(&mut self, ui: &mut Ui) {
        let Some((at, on)) = self.menu else { return };
        let one = self.picked.len() == 1;
        let own = matches!(self.at, Place::Dir(_));
        let items: Vec<(candor_ui::ui::MenuItem, u8)> = match (&self.at, on) {
            (Place::Bin, true) => vec![(entry("undo-2", "Put back", "", true), 1), (separator(), 0), (entry("trash-2", "Delete for good", "Del", true), 2)],
            (Place::Bin, false) => vec![(entry("trash-2", "Empty the Recycle Bin", "", !self.list.is_empty()), 3)],
            (_, true) => vec![
                if one && self.list.iter().any(|i| self.picked.contains(&i.name) && i.program.is_some_and(|p| p.2)) {
                    (entry("play", "Run", "Enter", true), 4)
                } else if one && self.chosen().first().is_some_and(|p| packed::kind(p).is_some()) {
                    (entry("file-archive", "Unpack", "Enter", true), 4)
                } else {
                    (entry("folder-open", "Open", "Enter", one), 4)
                },
                (entry("notebook-pen", "Open in Notepad", "", one), 5),
                (separator(), 0),
                (entry("scissors", "Cut", "Ctrl+X", true), 6),
                (entry("copy", "Copy", "Ctrl+C", true), 7),
                (entry("pencil", "Rename", "F2", one), 8),
                (entry("trash-2", "Delete", "Del", true), 2),
                (separator(), 0),
                (entry("info", "Properties", "", one), 9),
            ],
            _ => vec![
                (entry("plus", "New folder", "Ctrl+Shift+N", own), 10),
                (entry("file-text", "New text file", "", own), 11),
                (separator(), 0),
                (entry("clipboard-paste", "Paste", "Ctrl+V", false), 0),
                (entry("terminal", "Open a terminal here", "", own), 12),
            ],
        };
        let (menu, codes): (Vec<_>, Vec<_>) = items.into_iter().unzip();
        let Some(chosen) = ui.menu(at, &menu) else { return };
        self.menu = None;
        let Some(code) = chosen.map(|i| codes[i]) else { return };
        let first = self.chosen().into_iter().next();
        match code {
            1 => {
                let v = self.chosen();
                self.start(format!("Putting back {}", things(&v)), Job::Restore(v));
            }
            2 => self.remove(),
            3 => self.boxed = Some(Box_::EmptyBin),
            4 => {
                if let Some(p) = first {
                    let d = p.is_dir();
                    self.open_item(&p, d);
                }
            }
            5 => {
                if let Some(p) = first {
                    launch(&mut self.link, "notepad", &[p.to_string_lossy().into_owned()]);
                }
            }
            6 | 7 => self.clip(ui, code == 6),
            8 => self.begin_rename(),
            9 => {
                if let Some(p) = first {
                    self.about(&p);
                }
            }
            10 => self.new_folder(),
            11 => {
                if let Some(d) = self.dir() {
                    let p = files::free_name(&d.join("New text file.txt"));
                    match std::fs::write(&p, "") {
                        Ok(()) => {
                            let n = p.file_name().unwrap().to_string_lossy().into_owned();
                            self.read();
                            self.picked = [n.clone()].into();
                            self.renaming = Some((n.clone(), n));
                        }
                        Err(e) => self.boxed = Some(trouble(files::plain(&e, "New text file.txt"))),
                    }
                }
            }
            12 => {
                if let Some(d) = self.dir() {
                    launch(&mut self.link, "terminal", &[d.to_string_lossy().into_owned()]);
                }
            }
            _ => {}
        }
    }

    fn about(&mut self, p: &Path) {
        let (size, n) = files::measure(p);
        let m = std::fs::metadata(p);
        let mut v = vec![
            ("Kind".to_string(), if p.is_dir() { "Folder".into() } else { kind_word(p) }),
            ("Size".into(), format!("{}{}", words::size(size), if p.is_dir() { format!(" in {n} files") } else { String::new() })),
            ("Exactly".into(), format!("{size} bytes")),
            ("Place".into(), p.parent().map_or(String::new(), |d| d.to_string_lossy().into_owned())),
        ];
        if let Some(q) = program::identify(p) {
            v[0].1 = capital(&q.kind);
            v.insert(1, ("Runs here".into(), match q.answer { CanRun::Yes(_) => "Yes", CanRun::No(_) => "No. Open it to see why" }.into()));
        }
        if let Ok(t) = m.map(|m| std::os::unix::fs::MetadataExt::mtime(&m)) {
            let l = clock::local(&self.settings.zone, t);
            v.push(("Changed".into(), format!("{}, {}", l.date(), l.time(self.settings.clock_24h))));
        }
        self.boxed = Some(Box_::About(p.file_name().unwrap_or_default().to_string_lossy().into_owned(), v));
    }

    fn boxes(&mut self, ui: &mut Ui) {
        let Some(b) = self.boxed.take() else { return };
        let mut answer = None;
        let ask = |ui: &mut Ui, title: &str, text: &str, yes: &str| {
            let mut a = None;
            ui.dialog(430, 190, |ui, mut r| {
                let h = r.cut_top(28);
                ui.heading(h, title);
                r.cut_top(6);
                ui.para(r, text, 14.0, ui.th.text);
                let mut f = r.cut_bottom(34);
                let w = Ui::button_width(yes);
                let b = f.cut_right(w);
                if ui.button(b, yes, Kind::Danger) {
                    a = Some(true);
                }
                f.cut_right(8);
                let b = f.cut_right(90);
                if ui.button(b, "Cancel", Kind::Normal) || ui.shortcut(Key::Escape, false, false) {
                    a = Some(false);
                }
            });
            a
        };
        match &b {
            Box_::Delete(v) => {
                let text = if self.at == Place::Bin {
                    format!("{} will be gone for good.", capital(&things(v)))
                } else {
                    format!("{} will be gone for good. Only things on this PC's own disk go to the Recycle Bin.", capital(&things(v)))
                };
                answer = ask(ui, "Delete for good?", &text, "Delete");
                if answer == Some(true) {
                    if self.at == Place::Bin {
                        for p in v {
                            let i = bin().join("info").join(format!("{}.trashinfo", p.file_name().unwrap_or_default().to_string_lossy()));
                            let _ = std::fs::remove_file(i);
                        }
                    }
                    self.start(format!("Deleting {}", things(v)), Job::Delete(v.clone()));
                }
            }
            Box_::EmptyBin => {
                let size: u64 = self.list.iter().map(|i| files::measure(&i.path).0).sum();
                let text = format!("Everything in it will be gone for good. That frees {}.", words::size(size));
                answer = ask(ui, "Empty the Recycle Bin?", &text, "Empty it");
                if answer == Some(true) {
                    let v: Vec<PathBuf> = [bin().join("files"), bin().join("info")]
                        .iter()
                        .flat_map(|d| std::fs::read_dir(d).map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>()).unwrap_or_default())
                        .collect();
                    self.start("Emptying the Recycle Bin".into(), Job::Delete(v));
                }
            }
            Box_::Unpack(p, text, can) => ui.dialog(460, 200, |ui, mut r| {
                let h = r.cut_top(28);
                let n = p.file_name().unwrap_or_default().to_string_lossy();
                ui.heading(h, &if *can { format!("Unpack “{n}”?") } else { format!("“{n}” cannot be unpacked") });
                r.cut_top(6);
                ui.para(r, text, 14.0, ui.th.text);
                let mut f = r.cut_bottom(34);
                if *can {
                    let b = f.cut_right(Ui::button_width("Unpack"));
                    f.cut_right(8);
                    if ui.button(b, "Unpack", Kind::Main) || ui.shortcut(Key::Enter, false, false) {
                        answer = Some(true);
                    }
                }
                let b = f.cut_right(90);
                if ui.button(b, if *can { "Cancel" } else { "OK" }, if *can { Kind::Normal } else { Kind::Main }) || ui.shortcut(Key::Escape, false, false) {
                    answer = Some(false);
                }
            }),
            Box_::Say(title, t) => ui.dialog(430, 200, |ui, mut r| {
                let h = r.cut_top(28);
                ui.heading(h, title);
                r.cut_top(6);
                ui.para(r, t, 14.0, ui.th.text);
                let mut f = r.cut_bottom(34);
                let b = f.cut_right(90);
                if ui.button(b, "OK", Kind::Main) || ui.shortcut(Key::Escape, false, false) || ui.shortcut(Key::Enter, false, false) {
                    answer = Some(false);
                }
            }),
            Box_::About(name, rows) => ui.dialog(440, 122 + rows.len() as i32 * 26, |ui, mut r| {
                let h = r.cut_top(32);
                ui.heading(h, name);
                for (k, v) in rows {
                    let mut l = r.cut_top(26);
                    let a = l.cut_left(90);
                    ui.dim(a, k);
                    ui.label(l, v);
                }
                let mut f = r.cut_bottom(34);
                let b = f.cut_right(90);
                if ui.button(b, "Close", Kind::Main) || ui.shortcut(Key::Escape, false, false) {
                    answer = Some(false);
                }
            }),
        }
        match (answer, b) {
            (None, b) => self.boxed = Some(b),
            (Some(true), Box_::Unpack(p, ..)) => self.start(format!("Unpacking {}", things(std::slice::from_ref(&p))), Job::Unpack(p)),
            _ => {}
        }
    }

    /// The strip at the bottom: what is being copied, and how it is really going.
    fn running(&mut self, ui: &mut Ui, r: &mut Rect) {
        let th = ui.th;
        for i in (0..self.runs.len()).rev() {
            let drive = self.runs[i].to.clone().and_then(|t| self.drive_of(&t).map(|d| d.name.clone()));
            let run = &mut self.runs[i];
            // quick jobs come and go without a flash
            if run.p.total == 0 && run.clash.is_none() {
                continue;
            }
            let mut c = r.cut_bottom(76);
            ui.cv.fill(c, th.card);
            ui.line(c);
            c = c.inset2(16, 10);
            let mut l = c.cut_top(20);
            let b = l.cut_right(80);
            ui.text(l, &run.title, Font::Bold, 14.0, th.text, Align::Left);
            if ui.button(rect(b.x, b.y - 2, b.w, 26), "Stop", Kind::Normal) {
                run.stop.store(true, Relaxed);
                let _ = run.answer.send((Answer::Skip, true));
            }
            c.cut_top(5);
            let p = c.cut_top(8);
            ui.progress(p, run.p.done as f32 / run.p.total.max(1) as f32);
            c.cut_top(3);
            let text = if run.p.finishing {
                match drive {
                    Some(d) => format!("All handed over. Waiting for “{d}” to confirm it has everything…"),
                    None => "Waiting for the disk to confirm it has everything…".into(),
                }
            } else {
                let left = (run.p.total - run.p.done.min(run.p.total)) as f64 / run.p.per_second.max(1.0);
                let pace = if run.p.per_second > 0.0 {
                    format!(" at {}, {} left", words::speed(run.p.per_second), words::duration(left))
                } else {
                    String::new() // too early to tell
                };
                format!("{} of {}{pace}", words::size(run.p.done), words::size(run.p.total))
            };
            ui.dim(c, &text);
        }
        if let Some(t) = &self.done {
            let c = r.cut_bottom(34);
            ui.cv.fill(c, th.good_soft);
            let mut c = c.inset2(12, 0);
            let i = c.cut_left(24);
            ui.icon(i, "circle-check", 18, th.good);
            c.cut_left(6);
            ui.label(c, t);
        }
    }

    fn clashes(&mut self, ui: &mut Ui) {
        let Some(run) = self.runs.iter_mut().find(|r| r.clash.is_some()) else { return };
        let name = run.clash.clone().unwrap();
        let mut a = None;
        ui.dialog(500, 220, |ui, mut r| {
            let h = r.cut_top(28);
            ui.heading(h, "It is already there");
            r.cut_top(6);
            let used = ui.para(r, &format!("There is already something called “{name}” in this folder."), 14.0, ui.th.text);
            r.cut_top(used + 14);
            let mut l = r.cut_top(28);
            let t = l.cut_left(44);
            ui.toggle(t, "all", &mut run.all);
            l.cut_left(10);
            ui.label(l, "Do the same for everything else");
            let mut f = r.cut_bottom(34);
            for (label, kind, ans) in [("Keep both", Kind::Main, Answer::KeepBoth), ("Skip", Kind::Normal, Answer::Skip), ("Replace", Kind::Normal, Answer::Replace)] {
                let w = Ui::button_width(label);
                let b = f.cut_right(w);
                f.cut_right(8);
                if ui.button(b, label, kind) {
                    a = Some(ans);
                }
            }
        });
        if let Some(a) = a {
            run.clash = None;
            let _ = run.answer.send((a, run.all));
        }
    }

    fn hear_runs(&mut self) -> bool {
        candor_ui::client::drain(self.bell);
        let mut any = false;
        let mut ended = Vec::new();
        for (i, run) in self.runs.iter_mut().enumerate() {
            while let Ok(n) = run.news.try_recv() {
                any = true;
                match n {
                    News::Progress(p) => run.p = p,
                    News::Clash { name } => run.clash = Some(name),
                    News::Made(p, left_out) => {
                        self.follow = Some(p);
                        if let Some(first) = left_out.first() {
                            let which = if left_out.len() == 1 { format!("“{first}” was") } else { format!("“{first}” and {} more were", left_out.len() - 1) };
                            let why = format!("{which} left out, because the name leads out of the folder. That is a mistake of whoever packed it, or an attempt to harm you. The rest is here.");
                            self.boxed = Some(Box_::Say("Not everything was unpacked".into(), why));
                        }
                    }
                    News::End(e) => ended.push((i, e)),
                }
            }
        }
        if any {
            // what is arriving grows, and the folder does not tell us
            for f in self.list.iter_mut().filter(|f| f.name.ends_with(".part")) {
                f.size = std::fs::metadata(&f.path).map_or(f.size, |m| m.len());
            }
        }
        for (i, e) in ended.into_iter().rev() {
            let run = self.runs.remove(i);
            match e {
                Err(t) => self.boxed = Some(trouble(t)),
                Ok(()) if run.stop.load(Relaxed) && run.title.starts_with("Unpacking") => self.done = Some("Stopped. Nothing was unpacked.".into()),
                Ok(()) if run.stop.load(Relaxed) => self.done = Some("Stopped. What was already copied is complete.".into()),
                Ok(()) => {
                    let stick = run.to.as_ref().and_then(|t| self.drive_of(t)).map(|d| d.name.clone());
                    let what = run.title.replace("Copying ", "").replace("Moving ", "").replace("Unpacking ", "");
                    if let Some(d) = stick {
                        self.done = Some(format!("Done. “{d}” has confirmed it has everything: {what}"));
                    }
                }
            }
            self.read();
            if let Some(p) = self.follow.take() {
                // go in, unless they went elsewhere meanwhile
                if self.dir().as_deref() == p.parent() {
                    if p.is_dir() {
                        let said = self.done.take();
                        self.go(Place::Dir(p));
                        self.done = said;
                    } else {
                        self.picked = [p.file_name().unwrap_or_default().to_string_lossy().into_owned()].into();
                    }
                }
            }
        }
        any
    }
}

impl App for Files {
    fn id(&self) -> &'static str {
        "files"
    }
    fn title(&self) -> String {
        format!("{} - Files", self.heading())
    }
    fn size(&self) -> (i32, i32) {
        (860, 560)
    }
    fn min_size(&self) -> (i32, i32) {
        (480, 320)
    }
    fn settings(&mut self, s: &Settings) {
        self.settings = s.clone();
    }

    fn fds(&self) -> Vec<(RawFd, bool)> {
        let mut v = vec![(self.watch, false), (self.bell, false)];
        v.extend(self.link.as_ref().map(|l| (l.fd(), l.wants_write())));
        v
    }

    fn ready(&mut self) -> bool {
        let mut any = self.hear_runs();
        let mut b = [0u8; 8192];
        let mut changed = false;
        while unsafe { libc::read(self.watch, b.as_mut_ptr().cast(), b.len()) } > 0 {
            changed = true;
        }
        if changed {
            self.read();
            any = true;
        }
        if let Some(l) = &mut self.link {
            l.flush();
            for m in l.receive::<FromSteward>() {
                if let FromSteward::State(s) = m {
                    let gone = matches!(&self.at, Place::Dir(d) if d.starts_with("/media") && !d.exists());
                    any |= s.drives != self.state.drives || s.disk_free != self.state.disk_free;
                    self.state = *s;
                    if gone {
                        self.at = Place::Pc;
                        any = true;
                    }
                }
            }
            if l.closed {
                self.link = None;
            }
        }
        any
    }

    fn closing(&mut self) -> bool {
        // a copy is not abandoned halfway because a window was closed
        if !self.runs.is_empty() {
            self.boxed = Some(Box_::Say("Not yet", "It is still copying. Wait for it, or press Stop first.".into()));
            return false;
        }
        true
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full();
        let mut bar = r.cut_top(46);
        ui.cv.fill(rect(0, bar.bottom() - 1, bar.w, 1), th.line);
        bar = bar.inset2(8, 6);
        let mut act = 0;
        for (ic, name, on, code) in [
            ("arrow-left", "Back", !self.back.is_empty(), 1),
            ("arrow-right", "Forward", !self.forward.is_empty(), 2),
            ("arrow-up", "Up", self.at != Place::Pc, 3),
        ] {
            let b = bar.cut_left(34);
            if ui.icon_button(b, ic, name, on) {
                act = code;
            }
            bar.cut_left(2);
        }
        let dir = matches!(self.at, Place::Dir(_));
        let some = !self.picked.is_empty();
        if self.at == Place::Bin {
            let b = bar.cut_right(110);
            if ui.button_with(b, Some("trash-2"), "Empty", Kind::Quiet, !self.list.is_empty()) {
                self.boxed = Some(Box_::EmptyBin);
            }
            let b = bar.cut_right(110);
            if ui.button_with(b, Some("undo-2"), "Put back", Kind::Quiet, some) {
                let v = self.chosen();
                self.start(format!("Putting back {}", things(&v)), Job::Restore(v));
            }
        } else if dir {
            for (ic, name, on, code) in [("trash-2", "Delete", some, 7), ("pencil", "Rename", self.picked.len() == 1, 6), ("copy", "Copy", some, 5), ("scissors", "Cut", some, 4)] {
                let b = bar.cut_right(34);
                if ui.icon_button(b, ic, name, on) {
                    act = code;
                }
                bar.cut_right(2);
            }
            bar.cut_right(6);
            let b = bar.cut_right(126);
            if ui.button_with(b, Some("plus"), "New folder", Kind::Quiet, true) {
                act = 8;
            }
        }
        bar.cut_left(8);
        // where we are, one clickable step at a time
        let mut steps = vec![];
        if let Place::Dir(d) = &self.at {
            let mut p = Some(d.as_path());
            while let Some(x) = p {
                if x == home() {
                    steps.push(("Home".to_string(), x.to_path_buf()));
                    break;
                }
                if x == Path::new("/media") || x == Path::new("/") {
                    break;
                }
                steps.push((x.file_name().unwrap_or_default().to_string_lossy().into_owned(), x.to_path_buf()));
                p = x.parent();
            }
            steps.reverse();
        } else {
            steps.push((self.heading(), PathBuf::new()));
        }
        let last = steps.len() - 1;
        let mut to = None;
        ui.clipped(bar, |ui| {
            for (i, (n, p)) in steps.iter().enumerate() {
                let font = if i == last { Font::Bold } else { Font::Ui };
                let w = candor_ui::text::measure(font, 14.0, n) as i32 + 14;
                let b = bar.cut_left(w);
                if i < last && ui.item(id_of(("step", i)), b, false).click {
                    to = Some(p.clone());
                }
                ui.text(b, n, font, 14.0, th.text, Align::Center);
                if i < last {
                    let c = bar.cut_left(16);
                    ui.icon(c, "chevron-right", 14, th.dim);
                }
            }
        });
        if let Some(p) = to {
            self.go(Place::Dir(p));
        }
        match act {
            1 => self.go_back(),
            2 => self.go_forward(),
            3 => self.up(),
            4 | 5 => self.clip(ui, act == 4),
            6 => self.begin_rename(),
            7 => self.remove(),
            8 => self.new_folder(),
            _ => {}
        }

        self.running(ui, &mut r);
        if r.w > 560 {
            let side = r.cut_left(180);
            self.sidebar(ui, side);
        }
        if self.at == Place::Pc {
            self.pc(ui, r);
        } else {
            ui.cv.fill(r, th.card);
            let foot = r.cut_bottom(26);
            self.listing(ui, r);
            ui.cv.fill(foot, th.back);
            ui.line(foot);
            let mut foot = foot.inset2(12, 0);
            let text = if self.picked.is_empty() {
                match self.list.len() {
                    1 => "1 item".into(),
                    n => format!("{n} items"),
                }
            } else {
                let size: u64 = self.list.iter().filter(|i| self.picked.contains(&i.name)).map(|i| i.size).sum();
                format!("{} selected, {}", self.picked.len(), words::size(size))
            };
            let mut word = String::new();
            let mut color = th.dim;
            if let Place::Dir(d) = &self.at {
                if let Some(d) = self.drive_of(d) {
                    (word, color) = drive_word(d, th);
                }
            }
            let right = foot.cut_right(300);
            ui.text(right, &word, Font::Ui, 13.0, color, Align::Right);
            ui.dim(foot, &text);
        }
        self.menus(ui);
        self.boxes(ui);
        self.clashes(ui);
    }
}

fn trouble(text: String) -> Box_ {
    Box_::Say("That did not work", text)
}

/// Ask the steward to open an app, or open it ourselves without one.
pub fn launch(link: &mut Option<Link>, app: &str, args: &[String]) {
    match link {
        Some(l) => l.send(&ToSteward::Do(Act::Open { app: app.into(), args: args.to_vec() })),
        None => {
            let me = std::env::current_exe().unwrap_or_else(|_| "/bin/candor".into());
            let _ = std::process::Command::new(me).arg(app).args(args).spawn();
        }
    }
}

fn things(v: &[PathBuf]) -> String {
    match v {
        [one] => format!("“{}”", one.file_name().unwrap_or_default().to_string_lossy()),
        _ => format!("{} items", v.len()),
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

fn drive_icon(d: &Drive) -> &'static str {
    match d.device.as_str() {
        x if x.starts_with("sr") => "disc-3",
        _ if d.state == DriveState::ReadOnly => "hard-drive",
        _ => "usb",
    }
}

fn drive_word(d: &Drive, th: &candor_ui::theme::Theme) -> (String, u32) {
    match &d.state {
        DriveState::Safe => ("Safe to unplug".into(), th.good),
        DriveState::Writing { .. } => ("Do not unplug yet".to_string(), th.busy),
        DriveState::ReadOnly => ("Look, but not change".into(), th.dim),
        DriveState::Unreadable => ("Candor cannot read what is on it".into(), th.trouble),
    }
}

fn kind_icon(name: &str, dir: bool, dim: u32) -> (&'static str, u32) {
    if dir {
        return ("folder", rgb(0xE0A02B));
    }
    match name.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" => ("image", rgb(0x8A5BC7)),
        "txt" | "md" | "log" | "csv" | "doc" | "docx" | "pdf" | "odt" => ("file-text", rgb(0x2F7FC1)),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => ("music", rgb(0xD0577E)),
        "mp4" | "mkv" | "avi" | "mov" | "webm" => ("film", rgb(0xC2452D)),
        "zip" | "gz" | "xz" | "7z" | "rar" | "tar" | "iso" => ("file-archive", rgb(0x9A6B2F)),
        "rs" | "c" | "h" | "py" | "sh" | "js" | "html" | "css" | "json" | "xml" => ("file-code", rgb(0x3E8E7E)),
        _ => ("file", dim),
    }
}

fn kind_word(p: &Path) -> String {
    match p.extension() {
        Some(e) => format!("{} file", e.to_string_lossy().to_uppercase()),
        None => "File".into(),
    }
}

/// "file 10" after "file 9": digits are compared as numbers.
pub fn natural(s: &str) -> Vec<(bool, u64, String)> {
    let low = s.to_lowercase();
    let mut out = Vec::new();
    let mut rest = low.as_str();
    while let Some(c) = rest.chars().next() {
        let digit = c.is_ascii_digit();
        let end = rest.find(|c: char| c.is_ascii_digit() != digit).unwrap_or(rest.len());
        let (piece, tail) = rest.split_at(end);
        out.push(if digit { (false, piece.parse().unwrap_or(u64::MAX), String::new()) } else { (true, 0, piece.to_string()) });
        rest = tail;
    }
    out
}

pub fn when(zone: &str, t: i64, now: i64, h24: bool) -> String {
    let (a, b) = (clock::local(zone, t), clock::local(zone, now));
    if (a.year, a.month, a.day) == (b.year, b.month, b.day) {
        format!("Today {}", a.time(h24))
    } else {
        a.short_date()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_as_people_expect() {
        let mut v = vec!["file 10.txt", "File 9.txt", "a", "file 9.txt", "10", "9"];
        v.sort_by_key(|n| natural(n));
        assert_eq!(v, ["9", "10", "a", "File 9.txt", "file 9.txt", "file 10.txt"]);
    }
}
