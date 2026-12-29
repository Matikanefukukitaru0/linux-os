//! Windows programs: what it takes to run them, and which ones are installed.
//! Wine is what runs them. It is not in the image, as not everybody needs it;
//! this fetches it when somebody does, and checks that it is exactly what
//! belongs to this version of Candor. Installed programs are removed here as
//! well, as in Windows, by whatever they brought along for that.

use crate::fetch::{Fault, Flow, Web};
use crate::wine;
use candor_core::keys::Key;
use candor_core::proto::{Act, FromSteward, Link, State, ToSteward};
use candor_core::windows::{self, Installed, Offer};
use candor_core::{files, words};
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::Font;
use candor_ui::ui::{app_tile, Align, Kind, Ui};
use ring::digest::{Context, SHA256};
use std::io::{Read, Write};
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Which one is here, beside Wine itself.
const HERE: &str = "windows.json";
/// What the C: drive takes at first, and a little to breathe.
const DRIVE: u64 = 200 << 20;

/// What can be fetched.
#[derive(Clone, Copy, PartialEq)]
enum What {
    Wine,
    Net,
}

impl What {
    fn offer(self) -> Option<Offer> {
        match self {
            What::Wine => windows::offer(),
            What::Net => Some(windows::NET.offer()),
        }
    }
    /// Who has it.
    fn who(self) -> &'static str {
        if self == What::Wine { "GitHub" } else { "WineHQ" }
    }
}

fn which_is_here() -> Option<Offer> {
    serde_json::from_slice(&std::fs::read(windows::place().join(HERE)).ok()?).ok()
}

/// A newer Candor may come with a newer Wine.
fn newer() -> Option<Offer> {
    let o = windows::offer()?;
    (windows::here() && which_is_here().is_none_or(|h| h.sha256 != o.sha256)).then_some(o)
}

// ---- the work, on a thread of its own ----

enum News {
    Doing(String),
    Flow(Flow),
    /// `Err` with nothing in it: it was stopped.
    End(Result<(), String>),
}

fn get(what: What, stop: &AtomicBool, tell: &dyn Fn(News)) -> Result<(), String> {
    let o = what.offer().ok_or("This Candor was built without knowing where to get Wine.")?;
    let place = windows::place();
    std::fs::create_dir_all(&place).map_err(|e| files::plain(&e, "Programs"))?;
    clean();
    let part = place.join(format!(".{}.part", std::process::id()));
    let r = fetch(what, &o, &part, stop, tell).and_then(|()| {
        let disk = |e: std::io::Error| files::plain(&e, "Windows");
        if what == What::Net {
            tell(News::Doing("Setting it up".into()));
            return set_up_net(&part);
        }
        std::fs::rename(&part, windows::image()).map_err(disk)?;
        let about = serde_json::json!({ "name": o.name, "size": o.size, "sha256": o.sha256, "from": o.from });
        candor_core::settings::write_atomically(&place.join(HERE), about.to_string().as_bytes()).map_err(disk)?;
        // the first time takes a while, and this is a good moment for it
        tell(News::Doing("Setting up the C: drive that they expect".into()));
        wine::ready().map(drop)
    });
    let _ = std::fs::remove_file(&part);
    if stop.load(Relaxed) { Err(String::new()) } else { r }
}

fn fetch(what: What, o: &Offer, part: &Path, stop: &AtomicBool, tell: &dyn Fn(News)) -> Result<(), String> {
    let plain = |f: Fault| f.plain(what.who());
    tell(News::Doing(format!("Fetching {}", o.name)));
    let web = Web::new().map_err(plain)?;
    let flow = |f| tell(News::Flow(f));
    let start = || web.stream(&o.from, stop, &flow);
    let mut stream = match start() {
        Err(Fault::Clock) if crate::browser::clock_was_set(stop) => start(),
        r => r,
    }
    .map_err(plain)?;
    let wrong = "What arrived is not what it should be, so Candor threw it away. Something on the way damaged it. Try again.";
    if stream.total != o.size {
        return Err(wrong.into());
    }
    let disk = |e: std::io::Error| files::plain(&e, "Windows");
    let mut out = std::fs::File::create(part).map_err(disk)?;
    let (mut sum, mut b) = (Context::new(&SHA256), vec![0; 128 << 10]);
    loop {
        let n = stream.read(&mut b).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        sum.update(&b[..n]);
        out.write_all(&b[..n]).map_err(disk)?;
    }
    tell(News::Doing("Checking that it is what it should be".into()));
    if candor_core::net::hex(sum.finish().as_ref()) != o.sha256 {
        return Err(wrong.into());
    }
    out.sync_all().map_err(disk)
}

/// Wine's makers pack it as an installer for Windows.
fn set_up_net(part: &Path) -> Result<(), String> {
    let _host = wine::ready()?;
    let msi = part.with_extension("msi");
    std::fs::rename(part, &msi).map_err(|e| files::plain(&e, "Windows"))?;
    let r = wine::tool("msiexec").arg("/i").arg(windows::to_windows(&msi)).arg("/qn").status();
    let _ = std::fs::remove_file(&msi);
    match r {
        Ok(s) if s.success() && windows::net_here() => Ok(()),
        Ok(s) => Err(format!("It arrived as it should, but Wine could not install it ({s}).")),
        Err(e) => Err(format!("Wine could not be started: {e}.")),
    }
}

/// Remove what an earlier try left behind when the power went.
fn clean() {
    let at_work = |pid: &str| pid != std::process::id().to_string() && std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c.split(|b| *b == 0).any(|w| w == b"windows"));
    for e in std::fs::read_dir(windows::place()).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = n.strip_prefix('.').and_then(|n| n.strip_suffix(".part").or(n.strip_suffix(".msi"))) else { continue };
        if !at_work(pid) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Have a program remove itself.
fn uninstall(i: &Installed) -> Result<(), String> {
    let _host = wine::ready()?;
    let r = wine::tool("uninstaller").arg("--remove").arg(&i.key).status();
    // some only start their remover, and that goes on for a while
    let begun = Instant::now();
    let there = || windows::installed().iter().any(|n| n.key == i.key);
    while there() && begun.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(200));
    }
    match r {
        Err(e) => Err(format!("Wine could not be started: {e}.")),
        Ok(_) => Ok(()),
    }
}

/// All of it: Wine, the C: drive, and every program on it.
fn remove_all() -> Result<(), String> {
    wine::end();
    let gone = windows::place().with_file_name(format!(".Windows.{}.gone", std::process::id()));
    std::fs::rename(windows::place(), &gone).and_then(|()| std::fs::remove_dir_all(&gone)).map_err(|e| files::plain(&e, "Windows"))
}

// ---- the window ----

#[derive(Clone)]
enum Step {
    /// Get this one?
    Offer(What),
    Working,
    Ready(What),
    Failed(String, Option<What>),
    /// What is installed.
    List,
    Remove(Installed),
    RemoveAll,
    Removed,
}

struct Run {
    news: Receiver<News>,
    stop: Arc<AtomicBool>,
    /// None: a program is removing itself.
    what: Option<What>,
    doing: String,
    flow: Option<Flow>,
    /// Bytes and when, for a speed that follows reality.
    marks: Vec<(Instant, u64)>,
}

pub struct Programs {
    /// The program that brought the user here, which waits to be opened.
    file: Option<PathBuf>,
    step: Step,
    run: Option<Run>,
    list: Vec<Installed>,
    link: Option<Link>,
    state: State,
    bell: RawFd,
    leaving: bool,
}

impl Programs {
    pub fn new(args: &[String]) -> Self {
        let mut link = Link::connect().ok();
        if let Some(l) = &mut link {
            l.send(&ToSteward::Watch);
        }
        let file = args.first().filter(|a| !a.starts_with("--")).map(PathBuf::from);
        let step = match &file {
            _ if !windows::here() => Step::Offer(What::Wine),
            Some(_) if !windows::net_here() => Step::Offer(What::Net),
            _ => Step::List,
        };
        let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        Programs { file, step, run: None, list: windows::installed(), link, state: State::default(), bell, leaving: false }
    }

    fn work(&mut self, what: Option<What>, doing: &str, f: impl FnOnce(&AtomicBool, &dyn Fn(News)) -> Result<(), String> + Send + 'static) {
        let (tx, news) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (bell, quit) = (self.bell, stop.clone());
        std::thread::spawn(move || {
            let tell = |n| {
                let _ = tx.send(n);
                unsafe { libc::write(bell, 1u64.to_ne_bytes().as_ptr().cast(), 8) };
            };
            let end = f(&quit, &tell);
            tell(News::End(end));
        });
        self.run = Some(Run { news, stop, what, doing: doing.into(), flow: None, marks: vec![] });
        self.step = Step::Working;
    }

    fn begin(&mut self, what: What) {
        self.work(Some(what), "Starting", move |stop, tell| get(what, stop, tell));
    }

    fn stop(&mut self) {
        let what = self.run.take().and_then(|r| {
            r.stop.store(true, Relaxed);
            r.what
        });
        self.step = what.map_or(Step::List, Step::Offer);
    }

    /// On to what the user wanted in the first place.
    fn go_on(&mut self) {
        if let Some(f) = self.file.take() {
            crate::files::launch(&mut self.link, "program", &["--go".into(), f.to_string_lossy().into_owned()]);
        }
    }

    fn runs(&self) -> bool {
        self.state.apps.iter().any(|a| a.app == "program" && a.file.as_deref().is_some_and(|f| candor_core::program::for_windows(f.as_ref())))
    }
}

impl Drop for Programs {
    fn drop(&mut self) {
        if let Some(r) = self.run.take() {
            r.stop.store(true, Relaxed);
            clean();
        }
    }
}

impl App for Programs {
    fn id(&self) -> &'static str {
        "windows"
    }
    fn title(&self) -> String {
        "Windows programs".into()
    }
    fn size(&self) -> (i32, i32) {
        (600, 500)
    }
    fn min_size(&self) -> (i32, i32) {
        (520, 470)
    }
    fn fds(&self) -> Vec<(RawFd, bool)> {
        self.link.iter().map(|l| (l.fd(), l.wants_write())).chain([(self.bell, false)]).collect()
    }

    fn ready(&mut self) -> bool {
        candor_ui::client::drain(self.bell);
        let mut any = false;
        let mut end = None;
        if let Some(run) = &mut self.run {
            while let Ok(n) = run.news.try_recv() {
                any = true;
                match n {
                    News::Doing(d) => (run.doing, run.flow) = (d, None),
                    News::Flow(f) => {
                        if let Flow::Arrived { bytes, .. } = f {
                            let now = Instant::now();
                            if run.marks.last().is_none_or(|m| now - m.0 > Duration::from_millis(250)) {
                                run.marks.push((now, bytes));
                                if run.marks.len() > 32 {
                                    run.marks.remove(0);
                                }
                            }
                        }
                        run.flow = Some(f);
                    }
                    News::End(e) => end = Some((run.what, e)),
                }
            }
        }
        if let Some((what, e)) = end {
            self.run = None;
            self.leaving = false;
            self.list = windows::installed();
            self.step = match (e, what) {
                (Ok(()), None) => Step::List,
                // one thing after the other
                (Ok(()), Some(What::Wine)) if !windows::net_here() && self.file.as_deref().is_some_and(candor_core::program::needs_net) => Step::Offer(What::Net),
                (Ok(()), Some(w)) => Step::Ready(w),
                (Err(e), w) => Step::Failed(e, w),
            };
        }
        if let Some(l) = &mut self.link {
            l.flush();
            for m in l.receive::<FromSteward>() {
                if let FromSteward::State(s) = m {
                    any |= s.reach != self.state.reach || s.disk_free != self.state.disk_free || s.apps.len() != self.state.apps.len();
                    self.state = *s;
                    let list = windows::installed();
                    any |= list != self.list;
                    self.list = list;
                }
            }
            if l.closed {
                self.link = None;
            }
        }
        any
    }

    fn closing(&mut self) -> bool {
        self.leaving = self.run.as_ref().is_some_and(|r| r.what.is_some());
        !self.leaving
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full().inset(28);
        let mut head = r.cut_top(48);
        app_tile(&mut ui.cv, head.cut_left(48), "windows");
        head.cut_left(16);
        let doing = self.run.as_ref().and_then(|r| r.what);
        let title: String = match (&self.step, doing) {
            (Step::Offer(What::Wine), _) => "Run Windows programs".into(),
            (Step::Offer(What::Net), _) => "This program needs .NET".into(),
            (Step::Working, Some(What::Wine)) => "Getting Wine".into(),
            (Step::Working, Some(What::Net)) => "Getting .NET".into(),
            (Step::Working, None) => "Removing a program".into(),
            (Step::Ready(What::Wine), _) => "Ready for Windows programs".into(),
            (Step::Ready(What::Net), _) => ".NET is ready".into(),
            (Step::Failed(..), _) => "That did not work".into(),
            (Step::List, _) => "Windows programs".into(),
            (Step::Remove(i), _) => format!("Remove {}?", i.name),
            (Step::RemoveAll, _) => "Remove all of it?".into(),
            (Step::Removed, _) => "It is all gone".into(),
        };
        ui.text(head, &title, Font::Bold, 22.0, th.text, Align::Left);
        r.cut_top(18);
        let f = r.cut_bottom(36);
        r.cut_bottom(14);
        let step = self.step.clone();
        self.page(ui, step, r, f);
        self.ask_to_leave(ui);
    }
}

/// A line with a sign in front. Moves `r` down.
fn point(ui: &mut Ui, r: &mut Rect, icon: &str, text: &str, strong: bool) {
    let th = ui.th;
    ui.icon(rect(r.x, r.y, 22, 21), icon, 18, if strong { th.busy } else { th.accent });
    let used = ui.para(rect(r.x + 34, r.y, r.w - 34, r.h), text, 14.0, th.text);
    r.cut_top(used + 9);
}

/// What the page is about, which Enter does too.
fn main(ui: &mut Ui, f: &mut Rect, word: &str, can: bool) -> bool {
    let clicked = ui.button_with(f.cut_right(Ui::button_width(word)), None, word, Kind::Main, can);
    clicked || can && ui.shortcut(Key::Enter, false, false)
}

fn para(ui: &mut Ui, r: &mut Rect, text: &str) {
    let used = ui.para(*r, text, 14.5, ui.th.text);
    r.cut_top(used + 14);
}

impl Programs {
    fn page(&mut self, ui: &mut Ui, step: Step, mut r: Rect, mut f: Rect) {
        let th = ui.th;
        match step {
            Step::Offer(what) => {
                let Some(o) = what.offer() else {
                    para(ui, &mut r, "Wine runs them, but this Candor was built without knowing where to get it. That is a mistake in Candor, not yours.");
                    return;
                };
                let name = self.file.as_deref().and_then(Path::file_name).map(|n| format!("“{}”", n.to_string_lossy()));
                match what {
                    What::Wine => {
                        let who = name.unwrap_or("A program for Windows".into());
                        para(ui, &mut r, &format!("{who} was made for Windows. Wine is free software that does what Windows would do for it, so it can run here. Candor gets it for you with one click."));
                    }
                    What::Net => {
                        let who = name.unwrap_or("Such a program".into());
                        para(ui, &mut r, &format!("{who} was made with .NET, which belongs to Windows. Wine's makers have their own version of it, and Candor gets it for you with one click."));
                    }
                }
                let free = self.state.disk_free;
                let needs = o.size + DRIVE;
                let room = free == 0 || free > needs;
                let mut size = format!("{} to fetch, and {} once it is set up.", words::size(o.size), words::size(needs));
                if !room {
                    size += &format!(" That does not fit: only {} are free.", words::size(free));
                }
                point(ui, &mut r, if room { "download" } else { "triangle-alert" }, &size, !room);
                if what == What::Wine {
                    point(ui, &mut r, "circle-check", "Many programs work, from old games to office software. Some do not: what needs DirectX 12, a driver of its own, or a guard against cheating.", false);
                    point(ui, &mut r, "triangle-alert", "Programs for Windows can carry viruses for Windows. Those can reach your files here just as well, so only open what you trust.", true);
                    if self.state.trying {
                        point(ui, &mut r, "triangle-alert", "You are only trying Candor, so all this goes into the PC's memory, and is gone when you switch off.", true);
                    }
                }
                let offline = crate::browser::offline(&self.state, self.link.is_some());
                let word = if what == What::Wine { "Get Wine" } else { "Get .NET" };
                let mut go = f.cut_right(Ui::button_width(word));
                f.cut_right(12);
                // before the other, as Enter means this one if it was reached with Tab
                if what == What::Net && ui.button(f.cut_right(Ui::button_width("Try without")), "Try without", Kind::Normal) {
                    if let Some(p) = self.file.take() {
                        crate::files::launch(&mut self.link, "program", &["--anyway".into(), p.to_string_lossy().into_owned()]);
                    }
                    ui.close();
                }
                if main(ui, &mut go, word, offline.is_none() && room) {
                    self.begin(what);
                }
                if let Some(why) = offline {
                    if ui.button(f.cut_left(Ui::button_width("Networks")), "Networks", Kind::Normal) {
                        if let Some(l) = &mut self.link {
                            l.send(&ToSteward::Do(Act::ShowNetworks));
                        }
                    }
                    f.cut_left(12);
                    ui.text(f, &why, Font::Ui, 13.5, th.busy, Align::Left);
                }
            }
            Step::Working => self.working(ui, r, f),
            Step::Ready(_) => {
                let next = match &self.file {
                    Some(p) => format!("Now “{}” can run.", p.file_name().unwrap_or_default().to_string_lossy()),
                    _ => "Open an .exe or .msi file in Files, and it runs. What you install turns up in the Start menu.".into(),
                };
                para(ui, &mut r, &next);
                point(ui, &mut r, "folder", "Wine and all that Windows programs install lie in Home > Programs > Windows, and nowhere else.", false);
                let word = if self.file.is_some() { "Open it" } else { "Close" };
                if main(ui, &mut f, word, true) {
                    self.go_on();
                    ui.close();
                }
            }
            Step::Failed(why, what) => {
                ui.para(r, &why, 14.5, th.text);
                let word = if what.is_some() { "Try again" } else { "Back" };
                let mut go = f.cut_right(Ui::button_width(word));
                f.cut_right(8);
                if ui.button(f.cut_right(90), "Close", Kind::Normal) {
                    ui.close();
                }
                if main(ui, &mut go, word, true) {
                    match what {
                        Some(w) => self.begin(w),
                        None => self.step = if windows::here() { Step::List } else { Step::Offer(What::Wine) },
                    }
                }
            }
            Step::List => self.installed(ui, r, f),
            Step::Remove(i) => {
                para(ui, &mut r, "The program brought something along that removes it. That opens next, and may have questions of its own.");
                if ui.button(f.cut_right(Ui::button_width("Remove")), "Remove", Kind::Danger) {
                    let doing = format!("{} is removing itself", i.name);
                    self.work(None, &doing, move |_, _| uninstall(&i));
                }
                f.cut_right(8);
                if ui.button(f.cut_right(90), "Keep it", Kind::Normal) {
                    self.step = Step::List;
                }
            }
            Step::RemoveAll => {
                para(ui, &mut r, "Wine goes, and with it the C: drive: every Windows program, and what it has saved in there. What you saved in your own folders, such as Documents, stays.");
                let busy = self.runs();
                if ui.button_with(f.cut_right(Ui::button_width("Remove all")), None, "Remove all", Kind::Danger, !busy) {
                    self.step = match remove_all() {
                        Ok(()) => Step::Removed,
                        Err(e) => Step::Failed(e, None),
                    };
                }
                f.cut_right(8);
                if ui.button(f.cut_right(90), "Keep it", Kind::Normal) {
                    self.step = Step::List;
                }
                if busy {
                    ui.text(f, "Close all Windows programs first.", Font::Ui, 13.5, th.busy, Align::Left);
                }
            }
            Step::Removed => {
                para(ui, &mut r, "You can get it again at any time.");
                if ui.button(f.cut_right(90), "Close", Kind::Main) {
                    ui.close();
                }
            }
        }
    }

    fn working(&mut self, ui: &mut Ui, mut r: Rect, mut f: Rect) {
        let th = ui.th;
        let Some(run) = &self.run else { return };
        r.cut_top(10);
        ui.label(r.cut_top(26), &format!("{}…", run.doing));
        r.cut_top(4);
        let Some(what) = run.what else { return };
        let size = what.offer().map_or(1, |o| o.size);
        let (done, text) = match run.flow {
            None => (if run.marks.is_empty() { 0.0 } else { 1.0 }, String::new()),
            Some(Flow::Waiting) => {
                let done = run.marks.last().map_or(0, |m| m.1);
                let why = crate::browser::offline(&self.state, self.link.is_some()).unwrap_or("The connection broke.".into());
                (done as f32 / size as f32, format!("{why} It goes on from here as soon as there is an answer again."))
            }
            Some(Flow::Arrived { bytes, of }) => {
                let mut t = format!("{} of {}", words::size(bytes), words::size(of));
                if let (Some(a), Some(b)) = (run.marks.first(), run.marks.last()) {
                    let took = (b.0 - a.0).as_secs_f64();
                    if took > 1.0 && bytes < of {
                        let pace = (b.1 - a.1) as f64 / took;
                        t += &format!(" at {}, {} left", words::speed(pace), words::duration((of - bytes) as f64 / pace.max(1.0)));
                    }
                }
                (bytes as f32 / of.max(1) as f32, t)
            }
        };
        ui.progress(r.cut_top(12), done);
        r.cut_top(10);
        let used = ui.para(r, &text, 13.5, th.dim);
        r.cut_top(used + 14);
        ui.para(r, "You can do other things meanwhile.", 13.5, th.dim);
        // what has begun to be set up is over in a moment
        if run.flow.is_some() && ui.button(f.cut_right(90), "Stop", Kind::Normal) {
            self.stop();
        }
    }

    fn installed(&mut self, ui: &mut Ui, mut r: Rect, mut f: Rect) {
        let th = ui.th;
        if self.list.is_empty() {
            para(ui, &mut r, "Nothing is installed yet. Open an .exe or .msi file in Files, and it runs. What you install turns up here and in the Start menu.");
        }
        let mut chosen = None;
        let rows = std::mem::take(&mut self.list);
        ui.scroll("programs", r, rows.len() as i32 * 58, |ui, a| {
            for (n, i) in rows.iter().enumerate() {
                let mut l = rect(a.x, a.y + n as i32 * 58, a.w, 56).inset2(4, 6);
                let b = l.cut_right(Ui::button_width("Remove…"));
                l.cut_right(12);
                ui.text(l.cut_top(23), &i.name, Font::Bold, 14.5, th.text, Align::Left);
                let about = [i.maker.as_str(), i.version.as_str()].iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join(", ");
                ui.dim(l, &about);
                if ui.button(b.inset2(0, 5), "Remove…", Kind::Normal) {
                    chosen = Some(i.clone());
                }
            }
        });
        self.list = rows;
        if let Some(i) = chosen {
            self.step = Step::Remove(i);
        }
        if ui.button(f.cut_right(90), "Close", Kind::Main) {
            ui.close();
        }
        if ui.button(f.cut_left(Ui::button_width("Remove all…")), "Remove all…", Kind::Normal) {
            self.step = Step::RemoveAll;
        }
        f.cut_left(12);
        if let Some(o) = newer() {
            let word = format!("Get {}", o.name);
            if ui.button_with(f.cut_left(Ui::button_width(&word)), None, &word, Kind::Normal, !self.runs()) {
                self.begin(What::Wine);
            }
        } else if let Some(h) = which_is_here() {
            let net = if windows::net_here() { format!(", with {} for .NET", windows::NET.name) } else { String::new() };
            ui.dim(f, &format!("{} runs them{net}", h.name));
        }
    }

    fn ask_to_leave(&mut self, ui: &mut Ui) {
        if !self.leaving {
            return;
        }
        let mut a = None;
        ui.dialog(430, 180, |ui, mut r| {
            ui.heading(r.cut_top(28), "Stop?");
            r.cut_top(6);
            ui.para(r, "What has arrived so far is thrown away.", 14.0, ui.th.text);
            let mut f = r.cut_bottom(34);
            if ui.button(f.cut_right(Ui::button_width("Go on")), "Go on", Kind::Main) {
                a = Some(false);
            }
            f.cut_right(8);
            if ui.button(f.cut_right(Ui::button_width("Stop")), "Stop", Kind::Normal) {
                a = Some(true);
            }
        });
        if let Some(stop) = a {
            self.leaving = false;
            if stop {
                self.stop();
                ui.close();
            }
        }
    }
}
