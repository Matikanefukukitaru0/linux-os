//! Get Firefox. Candor comes without a browser; this fetches one from the
//! people who make it, checks that it is what they published, and gives it a
//! place in the Start menu. It lies in the user's own files, so that it can
//! keep itself up to date, as it does on other systems.

use crate::fetch::{self, Fault, Flow, Web};
use candor_core::files;
use candor_core::installed::{self, Installed};
use candor_core::net::Reach;
use candor_core::packed::{self, Out, Squeeze, Trouble};
use candor_core::proto::{Act, FromSteward, Link, Network, State, ToSteward};
use candor_core::settings::{home, write_atomically, Settings};
use candor_core::words;
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::Font;
use candor_ui::ui::{app_tile, Align, Kind, Ui};
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const VERSIONS: &str = "https://product-details.mozilla.org/1.0/firefox_versions.json";
const RELEASES: &str = "https://download-installer.cdn.mozilla.net/pub/firefox/releases";
const ENTRY: &str = "firefox.desktop";
/// Unpacked, and a little for what it writes itself when it starts.
const NEEDS: u64 = 420 << 20;
/// What it opens. The first ones make it the browser.
const OPENS: &[&str] = &[
    "x-scheme-handler/https", "x-scheme-handler/http", "text/html", "application/xhtml+xml", "application/pdf", "image/svg+xml", "image/webp", "image/gif", "image/avif",
    "video/webm", "video/mp4",
];

fn programs() -> PathBuf {
    home().join("Programs")
}

fn place() -> PathBuf {
    programs().join("Firefox")
}

/// Firefox speaks many languages, each a download of its own. The keyboard
/// says which one is likely.
fn languages(layouts: &[String]) -> Vec<(&'static str, &'static str)> {
    let of = |l: &str| -> &[(&str, &str)] {
        match l {
            "gb" => &[("en-GB", "English (UK)")],
            "de" => &[("de", "Deutsch")],
            "fr" => &[("fr", "Français")],
            "es" => &[("es-ES", "Español")],
            "latam" => &[("es-MX", "Español (México)")],
            "it" => &[("it", "Italiano")],
            "pt" => &[("pt-PT", "Português")],
            "br" => &[("pt-BR", "Português (Brasil)")],
            "nl" => &[("nl", "Nederlands")],
            "be" => &[("nl", "Nederlands"), ("fr", "Français")],
            "ch" => &[("de", "Deutsch"), ("fr", "Français"), ("it", "Italiano")],
            "se" => &[("sv-SE", "Svenska")],
            "no" => &[("nb-NO", "Norsk")],
            "dk" => &[("da", "Dansk")],
            "fi" => &[("fi", "Suomi")],
            "pl" => &[("pl", "Polski")],
            "cz" => &[("cs", "Čeština")],
            "sk" => &[("sk", "Slovenčina")],
            "hu" => &[("hu", "Magyar")],
            "ro" => &[("ro", "Română")],
            "hr" => &[("hr", "Hrvatski")],
            "tr" => &[("tr", "Türkçe")],
            "gr" => &[("el", "Ελληνικά")],
            "ru" => &[("ru", "Русский")],
            "ua" => &[("uk", "Українська")],
            "bg" => &[("bg", "Български")],
            "jp" => &[("ja", "Japanese")],
            _ => &[],
        }
    };
    let mut v: Vec<(&str, &str)> = Vec::new();
    for l in layouts.iter().flat_map(|l| of(l)) {
        if !v.contains(l) {
            v.push(*l);
        }
    }
    v.truncate(3);
    if !v.iter().any(|l| l.0.starts_with("en")) {
        v.push(("en-US", "English"));
    }
    v
}

// ---- the work, on a thread of its own ----

#[derive(Clone, Debug, PartialEq)]
enum News {
    /// What is going on, in words.
    Doing(String),
    Flow(Flow),
    /// Its version, or what went wrong.
    End(Result<String, String>),
}

/// The clock may be the only thing that is wrong. Ask for the right time, and
/// see whether it came.
fn clock_was_set(stop: &AtomicBool) -> bool {
    let Ok(mut l) = Link::connect() else { return false };
    l.send(&ToSteward::SetClock);
    let (wall, begin) = (SystemTime::now(), Instant::now());
    while begin.elapsed() < Duration::from_secs(15) && !stop.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        l.flush();
        let gone = |t: SystemTime| t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
        if (gone(SystemTime::now()) - gone(wall) - begin.elapsed().as_secs_f64()).abs() > 60.0 {
            return true;
        }
    }
    false
}

fn newest(versions: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(versions).ok()?;
    let v = v.get("LATEST_FIREFOX_VERSION")?.as_str()?;
    // it becomes part of an address
    (!v.is_empty() && v.len() < 20 && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')).then(|| v.to_string())
}

fn get(language: &str, stop: &AtomicBool, tell: &dyn Fn(News)) -> Result<String, String> {
    let plain = |f: Fault| f.plain("Mozilla");
    tell(News::Doing("Asking Mozilla for the newest version".into()));
    let web = Web::new().map_err(plain)?;
    let list = match web.text(VERSIONS) {
        Err(Fault::Clock) if clock_was_set(stop) => web.text(VERSIONS),
        r => r,
    };
    let version = newest(&list.map_err(plain)?).ok_or("Mozilla's answer makes no sense to Candor. Try again in a while.")?;
    let file = format!("linux-x86_64/{language}/firefox-{version}.tar.xz");
    let sums = web.text(&format!("{RELEASES}/{version}/SHA512SUMS")).map_err(plain)?;
    let want = fetch::sum_for(&sums, &file).ok_or("Mozilla does not list this version in the language you chose. Try English.")?;

    let part = programs().join(format!(".firefox.{}.part", std::process::id()));
    std::fs::create_dir_all(programs()).map_err(|e| files::plain(&e, "Programs"))?;
    clean();
    std::fs::create_dir(&part).map_err(|e| files::plain(&e, "Programs"))?;
    let out = fill(&web, &version, &file, &want, &part, stop, tell);
    let _ = std::fs::remove_dir_all(&part);
    out.map(|()| version)
}

/// Remove what an earlier try left behind when the power went.
fn clean() {
    // another window may be at work right now
    let at_work = |pid: &str| pid != std::process::id().to_string() && std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c.split(|b| *b == 0).any(|w| w == b"browser"));
    for e in std::fs::read_dir(programs()).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = n.strip_prefix(".firefox.").and_then(|n| n.strip_suffix(".part")) else { continue };
        if !at_work(pid) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn fill(web: &Web, version: &str, file: &str, want: &str, part: &std::path::Path, stop: &AtomicBool, tell: &dyn Fn(News)) -> Result<(), String> {
    tell(News::Doing(format!("Fetching Firefox {version}")));
    let flow = |f| tell(News::Flow(f));
    let mut stream = web.stream(&format!("{RELEASES}/{version}/{file}"), stop, &flow).map_err(|f| f.plain("Mozilla"))?;
    // It is unpacked as it arrives. That saves the room for the packed one,
    // and the time to go through it a second time.
    let mut step = |_: &str, _: u64| !stop.load(Relaxed);
    let done = packed::untar(&mut stream, Squeeze::Xz, &mut Out::new(part.into(), &mut step));
    if stop.load(Relaxed) {
        return Err(String::new());
    }
    let wrong = "What arrived is not what Mozilla published, so Candor threw it away. Something on the way damaged it. Try again.";
    match done {
        Err(Trouble::Writing(e, what)) => return Err(files::plain(&e, &what)),
        Err(Trouble::Reading(e)) if e.get_ref().is_some_and(|x| x.to_string().contains("start again")) => return Err(e.to_string()),
        Err(Trouble::Said(s)) => return Err(s),
        Err(_) => return Err(wrong.into()),
        Ok(()) => {}
    }
    tell(News::Doing("Checking that it is what Mozilla published".into()));
    if stream.sum().map_err(|e| e.to_string())? != want {
        return Err(wrong.into());
    }
    tell(News::Doing("Putting it in its place".into()));
    let (new, to) = (part.join("firefox"), place());
    if !new.join("firefox").is_file() {
        return Err("Mozilla packs Firefox differently now, and Candor does not know how. That is a mistake in Candor, not yours.".into());
    }
    let disk = |e: std::io::Error| files::plain(&e, "Firefox");
    if to.exists() {
        std::fs::rename(&to, part.join("old")).map_err(disk)?;
    }
    std::fs::rename(&new, &to).map_err(disk)?;
    introduce().map_err(disk)?;
    // a power cut from here on does no harm
    let _ = std::fs::File::open(&to).map(|f| unsafe { libc::syncfs(std::os::fd::AsRawFd::as_raw_fd(&f)) });
    Ok(())
}

/// Put it in the Start menu, and make it the one that opens web pages.
fn introduce() -> std::io::Result<()> {
    let at = place();
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=Firefox\nGenericName=Web browser\nComment=The internet: look at web pages\n\
         Keywords=internet;web;browser;mozilla;online;website;google;chrome;edge;\nExec=\"{0}/firefox\" %u\n\
         Icon={0}/browser/chrome/icons/default/default128.png\nStartupWMClass=firefox\nMimeType={1};\n",
        at.display(),
        OPENS.join(";")
    );
    installed::make_usual(ENTRY, OPENS)?;
    write_atomically(&installed::folder().join(ENTRY), text.as_bytes())
}

/// Where Firefox keeps what belongs to the user, if there is anything.
fn own_things() -> Vec<PathBuf> {
    [".mozilla/firefox", ".config/mozilla/firefox", ".cache/mozilla/firefox"].iter().map(|d| home().join(d)).filter(|d| d.exists()).collect()
}

fn remove(with_own: bool) -> Result<(), String> {
    let disk = |e: std::io::Error| files::plain(&e, "Firefox");
    // First what leads to it, so that nothing half removed can be started. That
    // includes what Firefox wrote itself, when it was made the usual browser.
    installed::forget(&place()).map_err(disk)?;
    let gone = programs().join(format!(".firefox.{}.part", std::process::id()));
    if place().exists() {
        std::fs::rename(place(), &gone).map_err(disk)?;
        std::fs::remove_dir_all(&gone).map_err(disk)?;
    }
    let _ = std::fs::remove_dir(programs()); // if there is nothing else in it
    if with_own {
        for d in own_things() {
            std::fs::remove_dir_all(d).map_err(disk)?;
        }
    }
    Ok(())
}

// ---- the window ----

enum Step {
    Offer,
    Working,
    Ready(String),
    /// Why, and whether it was the fetching that failed.
    Failed(String, bool),
    /// It is there already.
    Here,
    /// Really remove it? And the bookmarks as well?
    Remove(bool),
    Removed,
}

struct Run {
    news: Receiver<News>,
    stop: Arc<AtomicBool>,
    doing: String,
    flow: Option<Flow>,
    /// Bytes and when, for a speed that follows reality.
    marks: Vec<(Instant, u64)>,
}

pub struct Browser {
    /// What the user wanted to look at when they were sent here.
    page: Option<String>,
    step: Step,
    run: Option<Run>,
    languages: Vec<(&'static str, &'static str)>,
    language: usize,
    link: Option<Link>,
    state: State,
    bell: RawFd,
    leaving: bool,
}

impl Browser {
    pub fn new(args: &[String]) -> Self {
        let mut link = Link::connect().ok();
        if let Some(l) = &mut link {
            l.send(&ToSteward::Watch);
        }
        let manage = args.first().is_some_and(|a| a == "--remove");
        let here = installed::folder().join(ENTRY).exists() && place().exists();
        Browser {
            page: args.first().filter(|a| !a.starts_with("--")).cloned(),
            step: if here { if manage { Step::Remove(false) } else { Step::Here } } else { Step::Offer },
            run: None,
            languages: languages(&Settings::load().layouts),
            language: 0,
            link,
            state: State::default(),
            bell: unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) },
            leaving: false,
        }
    }

    /// Whoever has a browser sees the page there, and no window of ours.
    pub fn passed_on(args: &[String]) -> bool {
        let Some(page) = args.first().filter(|a| !a.starts_with("--")) else { return false };
        let Some(b) = installed::browser() else { return false };
        crate::files::launch(&mut Link::connect().ok(), "program", &b.args(Some(page)));
        true
    }

    fn begin(&mut self) {
        let (tx, news) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (bell, quit, language) = (self.bell, stop.clone(), self.languages[self.language].0);
        std::thread::spawn(move || {
            let tell = |n| {
                let _ = tx.send(n);
                unsafe { libc::write(bell, 1u64.to_ne_bytes().as_ptr().cast(), 8) };
            };
            let end = get(language, &quit, &tell);
            tell(News::End(end));
        });
        self.run = Some(Run { news, stop, doing: "Starting".into(), flow: None, marks: vec![] });
        self.step = Step::Working;
    }

    /// Stop fetching. The thread cleans up behind itself.
    fn stop(&mut self) {
        if let Some(r) = self.run.take() {
            r.stop.store(true, Relaxed);
        }
        self.step = Step::Offer;
    }

    fn open_it(&mut self) {
        let Some(f) = installed::list().into_iter().find(|i: &Installed| i.entry.ends_with(ENTRY)) else { return };
        crate::files::launch(&mut self.link, "program", &f.args(self.page.as_deref()));
    }

    fn runs(&self) -> bool {
        let file = place().join("firefox");
        self.state.apps.iter().any(|a| a.file.as_deref().is_some_and(|f| file == std::path::Path::new(f)))
    }

    /// What stands in the way of being online, if anything does.
    fn offline(&self) -> Option<String> {
        if self.state.reach == Reach::Online || self.link.is_none() {
            return None;
        }
        let via = self.state.wifi.joined().map_or("your network".into(), |j| format!("“{}”", j.1));
        Some(match self.state.reach.words(&via) {
            Some((title, _)) => format!("{title}."),
            None if matches!(self.state.cable, Network::Connected { .. }) || self.state.wifi_address.is_some() => return None, // still looking
            None => "This PC is not connected to the internet yet.".into(),
        })
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // what was fetched so far is of no use to anyone
        if let Some(r) = self.run.take() {
            r.stop.store(true, Relaxed);
            clean();
        }
    }
}

fn foot(r: &mut Rect) -> Rect {
    let f = r.cut_bottom(36);
    r.cut_bottom(14);
    f
}

/// A line with a sign in front. Returns nothing, moves `r` down.
fn point(ui: &mut Ui, r: &mut Rect, icon: &str, text: &str, strong: bool) {
    let th = ui.th;
    ui.icon(rect(r.x, r.y, 22, 21), icon, 18, if strong { th.busy } else { th.accent });
    let used = ui.para(rect(r.x + 34, r.y, r.w - 34, r.h), text, 14.0, th.text);
    r.cut_top(used + 9);
}

impl App for Browser {
    fn id(&self) -> &'static str {
        "browser"
    }
    fn title(&self) -> String {
        if matches!(self.step, Step::Here | Step::Remove(_) | Step::Removed) { "Firefox" } else { "Get Firefox" }.into()
    }
    fn size(&self) -> (i32, i32) {
        (580, 500)
    }
    fn min_size(&self) -> (i32, i32) {
        (520, 490)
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
                    News::Doing(d) => run.doing = d,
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
                    News::End(e) => end = Some(e),
                }
            }
        }
        if let Some(e) = end {
            self.run = None;
            self.leaving = false;
            self.step = match e {
                Ok(v) => Step::Ready(v),
                Err(e) => Step::Failed(e, true),
            };
            if matches!(self.step, Step::Ready(_)) && self.page.is_some() {
                self.open_it(); // that is what they came for
            }
        }
        if let Some(l) = &mut self.link {
            l.flush();
            for m in l.receive::<FromSteward>() {
                if let FromSteward::State(s) = m {
                    any |= s.reach != self.state.reach || s.disk_free != self.state.disk_free || s.apps.len() != self.state.apps.len();
                    self.state = *s;
                }
            }
            if l.closed {
                self.link = None;
            }
        }
        any
    }

    fn closing(&mut self) -> bool {
        self.leaving = self.run.is_some();
        !self.leaving
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full().inset(28);
        let mut head = r.cut_top(48);
        let pic = head.cut_left(48);
        let there = installed::folder().join(ENTRY).exists().then(|| place().join("browser/chrome/icons/default/default128.png"));
        match &there {
            Some(p) => app_tile(&mut ui.cv, pic, &p.to_string_lossy()),
            None => app_tile(&mut ui.cv, pic, "browser"),
        }
        head.cut_left(16);
        let title = match &self.step {
            Step::Offer => "Get Firefox, a web browser",
            Step::Working => "Getting Firefox",
            Step::Ready(_) => "Firefox is ready",
            Step::Failed(..) => "That did not work",
            Step::Here => "Firefox is installed",
            Step::Remove(_) => "Remove Firefox?",
            Step::Removed => "Firefox is gone",
        };
        ui.text(head, title, Font::Bold, 22.0, th.text, Align::Left);
        r.cut_top(18);
        let f = foot(&mut r);
        let mut step = std::mem::replace(&mut self.step, Step::Removed);
        let next = self.page(ui, &mut step, r, f);
        match next {
            Next::Stay => self.step = step,
            Next::To(s) => self.step = s,
            Next::Begin => self.begin(),
            Next::Stop => self.stop(),
        }
        self.ask_to_leave(ui);
    }
}

/// What happens after a page was shown.
enum Next {
    Stay,
    To(Step),
    Begin,
    Stop,
}

impl Browser {
    fn page(&mut self, ui: &mut Ui, step: &mut Step, mut r: Rect, mut f: Rect) -> Next {
        let th = ui.th;
        match step {
            Step::Offer => {
                if let Some(p) = &self.page {
                    let what: String = if p == candor_core::net::SIGN_IN { "the network's sign-in page".into() } else { p.chars().take(70).collect() };
                    let used = ui.para(r, &format!("To show {what} this PC needs a browser. Candor comes without one, but gets you one with one click."), 14.5, th.text);
                    r.cut_top(used + 14);
                } else {
                    let used = ui.para(r, "Candor comes without a browser, to stay small. With one click it gets you Firefox, straight from Mozilla, the non-profit that makes it.", 14.5, th.text);
                    r.cut_top(used + 14);
                }
                // the rest can wait until there is a way to get it
                let blocked = self.state.reach == Reach::SignIn;
                if blocked {
                    let text = "This network wants you to sign in on a web page first. Without a browser there is no way to do that, so fetch Firefox over another one: \
                                at home, by cable, or from a phone that shares its connection over USB. After that you can sign in anywhere.";
                    point(ui, &mut r, "triangle-alert", text, true);
                }
                let free = self.state.disk_free;
                let room = self.link.is_none() || free == 0 || free > NEEDS;
                let mut size = format!("About 90 MB to fetch, and {} once it is unpacked.", words::size(350 << 20));
                if free > 0 {
                    size += &if room { format!(" There are {} free.", words::size(free)) } else { format!(" That does not fit: only {} are free.", words::size(free)) };
                }
                point(ui, &mut r, if room { "download" } else { "triangle-alert" }, &size, !room);
                if !blocked {
                    point(ui, &mut r, "circle-check", "Candor checks that it is exactly what Mozilla published. From then on it keeps itself up to date.", false);
                }
                if self.state.trying {
                    point(ui, &mut r, "triangle-alert", "You are only trying Candor, so Firefox goes into this PC's memory, and is gone when you switch off.", true);
                }
                let memory = self.state.memory_total;
                if memory > 0 && memory < 1_900 << 20 {
                    point(ui, &mut r, "triangle-alert", &format!("Web pages are hungry. With {} of memory, expect it to be slow with more than a page or two open.", words::size(memory)), true);
                }
                if !blocked {
                    point(ui, &mut r, "volume-x", "Candor has no sound yet, so videos play without it.", false);
                }
                if self.languages.len() > 1 {
                    r.cut_top(4);
                    let mut l = r.cut_top(34);
                    let names: Vec<&str> = self.languages.iter().map(|l| l.1).collect();
                    ui.label(l.cut_left(90), "Language");
                    ui.choice(l.cut_left((names.len() as i32 * 130).min(l.w)), &names, &mut self.language);
                }
                let offline = self.offline();
                let word = "Get Firefox";
                if ui.button_with(f.cut_right(Ui::button_width(word)), None, word, Kind::Main, offline.is_none() && room) {
                    return Next::Begin;
                }
                f.cut_right(12);
                if let Some(why) = offline {
                    let b = f.cut_left(Ui::button_width("Networks"));
                    if ui.button(b, "Networks", Kind::Normal) {
                        if let Some(l) = &mut self.link {
                            l.send(&ToSteward::Do(Act::ShowNetworks));
                        }
                    }
                    f.cut_left(12);
                    ui.text(f, &why, Font::Ui, 13.5, th.busy, Align::Left);
                }
            }
            Step::Working => {
                let Some(run) = &self.run else { return Next::Stay };
                r.cut_top(10);
                ui.label(r.cut_top(26), &format!("{}…", run.doing));
                r.cut_top(4);
                let (done, text) = match run.flow {
                    None => (0.0, String::new()),
                    Some(Flow::Waiting) => {
                        let done = run.marks.last().map_or(0, |m| m.1);
                        let why = self.offline().unwrap_or("The connection broke.".into());
                        (done as f32 / 93e6, format!("{why} It goes on from here as soon as Mozilla answers again."))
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
                if ui.button(f.cut_right(90), "Stop", Kind::Normal) {
                    return Next::Stop;
                }
            }
            Step::Ready(v) => {
                let text = format!("Version {v}, exactly as Mozilla published it. You find it in the Start menu and on the taskbar, and it opens links and web pages from now on.");
                ui.para(r, &text, 14.5, th.text);
                let word = "Open Firefox";
                if self.page.is_some() || ui.button(f.cut_right(Ui::button_width(word)), word, Kind::Main) {
                    if self.page.is_none() {
                        self.open_it();
                    }
                    ui.close();
                }
            }
            Step::Failed(why, fetching) => {
                ui.para(r, why, 14.5, th.text);
                let word = "Try again";
                if ui.button(f.cut_right(Ui::button_width(word)), word, Kind::Main) {
                    return if *fetching { Next::Begin } else { Next::To(Step::Remove(false)) };
                }
                f.cut_right(8);
                if ui.button(f.cut_right(90), "Close", Kind::Normal) {
                    ui.close();
                }
            }
            Step::Here => {
                let used = ui.para(r, "It is in the Start menu and on the taskbar, and keeps itself up to date.", 14.5, th.text);
                r.cut_top(used + 14);
                point(ui, &mut r, "folder", &format!("It lies in {}", place().display()), false);
                let word = "Open Firefox";
                let open = ui.button(f.cut_right(Ui::button_width(word)), word, Kind::Main);
                if open {
                    self.open_it();
                    ui.close();
                }
                if ui.button(f.cut_left(Ui::button_width("Remove…")), "Remove…", Kind::Normal) {
                    return Next::To(Step::Remove(false));
                }
            }
            Step::Remove(own) => {
                let used = ui.para(r, "You can get it again at any time.", 14.5, th.text);
                r.cut_top(used + 16);
                let mut l = r.cut_top(30);
                ui.toggle(l.cut_left(46), "own", own);
                l.cut_left(12);
                ui.label(l, "Also delete my bookmarks, passwords and history in it");
                r.cut_top(6);
                let said = if *own { "They will be gone for good." } else { "They stay, and are there again if you get Firefox back." };
                ui.para(r, said, 13.5, th.dim);
                let own = *own;
                let busy = self.runs();
                let word = "Remove";
                if ui.button_with(f.cut_right(Ui::button_width(word)), None, word, Kind::Danger, !busy) {
                    return Next::To(match remove(own) {
                        Ok(()) => Step::Removed,
                        Err(e) => Step::Failed(e, false),
                    });
                }
                f.cut_right(8);
                if ui.button(f.cut_right(90), "Keep it", Kind::Normal) {
                    ui.close();
                }
                if busy {
                    ui.text(f, "Close Firefox first.", Font::Ui, 13.5, th.busy, Align::Left);
                }
            }
            Step::Removed => {
                ui.para(r, "Everything that belonged to it is deleted, except what you wanted to keep.", 14.5, th.text);
                if ui.button(f.cut_right(90), "Close", Kind::Main) {
                    ui.close();
                }
            }
        }
        Next::Stay
    }

    fn ask_to_leave(&mut self, ui: &mut Ui) {
        if self.leaving {
            let mut a = None;
            ui.dialog(430, 180, |ui, mut r| {
                ui.heading(r.cut_top(28), "Stop getting Firefox?");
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_is_only_a_version() {
        assert_eq!(newest(r#"{"FIREFOX_ESR":"1","LATEST_FIREFOX_VERSION":"162.0.2"}"#).as_deref(), Some("162.0.2"));
        for bad in [r#"{"LATEST_FIREFOX_VERSION":"../../x"}"#, r#"{"LATEST_FIREFOX_VERSION":""}"#, "{}", "<html>"] {
            assert_eq!(newest(bad), None, "{bad}");
        }
    }

    #[test]
    fn languages_follow_the_keyboard() {
        let of = |l: &[&str]| languages(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>()).iter().map(|l| l.0).collect::<Vec<_>>();
        assert_eq!(of(&["us"]), ["en-US"]);
        assert_eq!(of(&["gb"]), ["en-GB"]);
        assert_eq!(of(&["de", "us"]), ["de", "en-US"]);
        assert_eq!(of(&["ch", "be"]), ["de", "fr", "it", "en-US"]);
    }
}
