//! Keeping Candor up to date. This part decides when to look, starts the two
//! processes that do the work (see the crate `update`), and judges at the
//! next start whether the new version works.

use crate::sys::{self, mount, read};
use crate::{Bell, Done};
use candor_core::proto::Entry;
use candor_core::update::{self as up, Boot, Cannot, Place, Record, Source, Stage, Step, Version, Wait};
use candor_core::why::Level;
use candor_core::clock;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const GET: &str = "/data/update/get";
const SAVED: &str = "/data/update/state.json";
/// The one that speaks with the internet. It owns nothing else.
const ITS_USER: u32 = 903;
const GROUP: &str = "/sys/fs/cgroup/update";
/// What init waits for while a new version is on trial.
const SETTLED: &str = "/run/candor/settled";
const HOUR: Duration = Duration::from_secs(3600);
/// Look about once a day, at another time each day.
const OFTEN: i64 = 20 * 3600;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    looked: Option<i64>,
    /// Those that did not work here, or were sent away.
    refused: Vec<String>,
    /// A download has begun, and goes on without waiting for tomorrow.
    unfinished: bool,
    records: Vec<Record>,
    /// The version that this PC ran last.
    greeted: String,
    /// The version that was said to do less well.
    warned: String,
    /// The version they were asked about.
    told: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Job {
    Look,
    Fetch,
    Put,
}

struct Worker {
    job: Job,
    pid: i32,
    out: ChildStdout,
    inbox: Vec<u8>,
    end: Option<(Option<String>, bool)>,
}

/// What the rest of the PC is doing, as far as it matters here.
pub struct Now {
    pub online: bool,
    /// The internet comes from a phone.
    pub phone: bool,
    /// They want new versions without being asked.
    pub by_itself: bool,
    /// The desktop is there.
    pub desktop: bool,
    /// Memory in use in MB, if no app is open that would count into it.
    pub memory: Option<u32>,
}

/// Something to write on a disk.
type Task = Box<dyn FnOnce() + Send>;

pub struct Updates {
    pub view: up::Updates,
    /// A disk can take seconds. Nobody else should have to wait for that.
    desk: mpsc::Sender<Task>,
    bell: Bell,
    /// The note for the boot loader is being changed.
    busy: bool,
    place: Option<Place>,
    boot: Boot,
    trial: bool,
    saved: Saved,
    worker: Option<Worker>,
    newest: Option<Version>,
    size: u64,
    /// All of it is here, and waits to be put in its place.
    fetched: bool,
    /// They want to know, also about a version that was refused.
    asked: bool,
    /// They said yes to this one, wherever the internet comes from.
    wanted: bool,
    next: Instant,
    desktop_since: Option<Instant>,
    weighed: bool,
    news: Vec<Entry>,
    /// The clock is wrong, and has to be set before anybody can prove anything.
    pub clock: bool,
}

/// The note for the boot loader.
fn state() -> String {
    format!("{}/state", up::MEDIUM)
}

fn uptime() -> f32 {
    read("/proc/uptime").split(' ').next().and_then(|s| s.parse().ok()).unwrap_or(0.0)
}

fn version_in(p: Place) -> Option<Version> {
    // without a kernel it cannot be started
    std::path::Path::new(&format!("{}/linux", p.folder())).exists().then(|| Version::read(&format!("{}/version.json", p.folder())))?
}

/// What to do without being asked, when there is internet and nothing is going on.
fn by_itself(stage: &Stage, may: bool, due: bool) -> Option<Job> {
    match stage {
        Stage::Found { .. } if may => Some(Job::Fetch),
        // it waits for a word, but there may be a newer one by now
        Stage::Found { .. } | Stage::Nothing | Stage::Ready { .. } if due => Some(Job::Look),
        _ => None,
    }
}

impl Updates {
    pub fn start(bell: Bell) -> Updates {
        let (desk, tasks) = mpsc::channel::<Task>();
        std::thread::spawn(move || tasks.iter().for_each(|t| t()));
        let line = read("/proc/cmdline");
        let place = up::place(&line);
        let cannot = match place {
            None => Some(Cannot::Stick),
            Some(_) if !Source::read().exists() => Some(Cannot::NoSource),
            _ => None,
        };
        if place.is_some() {
            let _ = std::fs::create_dir_all(GET);
            sys::chown(GET, ITS_USER);
            sys::chmod(GET, 0o700);
        }
        let saved: Saved = std::fs::read(SAVED).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let boot = Boot::read(&state()).unwrap_or(Boot { run: place.unwrap_or_default(), ..Default::default() });
        let mut u = Updates {
            desk,
            bell,
            busy: false,
            view: up::Updates { now: Version::read(up::ABOUT).unwrap_or_default(), cannot, looked: saved.looked, ..Default::default() },
            place,
            boot,
            trial: up::trial(&line) && !std::path::Path::new(SETTLED).exists(),
            saved,
            worker: None,
            newest: None,
            size: 0,
            fetched: false,
            asked: false,
            wanted: false,
            next: Instant::now() + Duration::from_secs(90),
            desktop_since: None,
            weighed: std::path::Path::new("/run/candor/weighed").exists(),
            news: vec![],
            clock: false,
        };
        u.how_it_went();
        u.rest();
        u
    }

    /// Did the last new version get as far as this?
    fn how_it_went(&mut self) {
        let (Some(here), Some(new)) = (self.place, self.boot.new) else { return };
        if self.trial || here == new || self.boot.tried < up::TRIES {
            return;
        }
        let name = version_in(new).map_or("The new version".into(), |v| {
            self.refuse(&v.name);
            format!("Candor {}", v.name)
        });
        // nobody should start it by mistake, or go "back" to it
        self.write(move || {
            Boot { run: here, new: None, tried: 0 }.write(&state())?;
            std::fs::remove_dir_all(new.folder())
        });
        self.say(
            Level::Trouble,
            &format!("{name} did not start on this PC"),
            &format!(
                "It did not get as far as the desktop. So this is Candor {} again, as before, and your files were not touched. \
                 The one after it comes by itself again.",
                self.view.now.name
            ),
        );
    }

    fn say(&mut self, level: Level, title: &str, text: &str) {
        let fix = up::show(if title.starts_with("This is") { "What is new" } else { "Show updates" });
        self.news.push(Entry { time: clock::now(), level, title: title.into(), text: text.into(), fix: Some(fix), show: true });
    }

    pub fn news(&mut self) -> Vec<Entry> {
        std::mem::take(&mut self.news)
    }

    fn refuse(&mut self, name: &str) {
        self.saved.refused.retain(|n| n != name);
        self.saved.refused.push(name.into());
    }

    fn save(&self) {
        if self.place.is_some() {
            let b = serde_json::to_vec_pretty(&self.saved).unwrap_or_default();
            let _ = self.desk.send(Box::new(move || {
                let _ = candor_core::settings::write_atomically(SAVED.as_ref(), &b);
            }));
        }
    }

    /// The disk with the system on it is only open for writing for as long as
    /// this takes. `wrote` hears how it went.
    fn write(&mut self, what: impl FnOnce() -> std::io::Result<()> + Send + 'static) {
        self.busy = true;
        let (bell, before) = (self.bell.clone(), self.boot);
        let _ = self.desk.send(Box::new(move || {
            let at = "/run/medium";
            let done = mount("", at, "", libc::MS_REMOUNT, "").and_then(|()| what());
            let _ = mount("", at, "", libc::MS_REMOUNT | libc::MS_RDONLY, "");
            if let Err(e) = &done {
                eprintln!("boot loader: {e}");
            }
            bell.ring(Done::Boot(Boot::read(&state()).unwrap_or(before), done.is_ok()));
        }));
    }

    pub fn wrote(&mut self, b: Boot, ok: bool) {
        self.busy = false;
        self.boot = b;
        self.trial &= b.new.is_some();
        self.rest();
        if !ok {
            self.view.trouble = Some("The disk with Candor on it does not let itself be written to, so everything stays as it is.".into());
        }
    }

    fn set_boot(&mut self, b: Boot) {
        self.write(move || b.write(&state()));
    }

    /// What there is, and how things stand if nothing is going on.
    fn rest(&mut self) {
        let Some(here) = self.place else { return };
        let other = version_in(here.other());
        if self.worker.is_none() && !self.fetched {
            self.view.stage = match (self.boot.new, &other) {
                (Some(new), Some(v)) if new != here => Stage::Ready { version: v.clone() },
                (None, Some(v)) if self.boot.run != here => Stage::GoingBack { version: v.clone() },
                // it still waits for a word
                _ if self.newest.is_some() && matches!(self.view.stage, Stage::Found { .. }) => self.view.stage.clone(),
                _ => Stage::Nothing,
            };
        }
        self.view.other = other;
        self.view.looked = self.saved.looked;
        let find = |n: &str| self.saved.records.iter().find(|r| r.version == n);
        self.view.compared = match (find(&self.view.now.name), self.view.other.as_ref().filter(|o| self.view.now.newer_than(&o.name)).and_then(|o| find(&o.name))) {
            (Some(now), Some(before)) => up::compare(now, before),
            _ => vec![],
        };
        if self.saved.warned != self.view.now.name {
            if let Some((title, text)) = up::worse(&self.view) {
                self.saved.warned = self.view.now.name.clone();
                self.save();
                self.say(Level::Good, &title, &text);
            }
        }
    }

    /// They are switching off. If the desktop was there, the new version works,
    /// however short the visit was.
    pub fn leaving(&mut self) {
        if self.trial && self.desktop_since.is_some() && !std::path::Path::new(SETTLED).exists() {
            self.settle();
        }
        // until everything is written, but not for ever
        let (tx, rx) = mpsc::channel();
        let _ = self.desk.send(Box::new(move || {
            let _ = tx.send(());
        }));
        let _ = rx.recv_timeout(Duration::from_secs(10));
    }

    fn record(&mut self) -> &mut Record {
        let name = self.view.now.name.clone();
        let r = &mut self.saved.records;
        let i = r.iter().position(|r| r.version == name).unwrap_or_else(|| {
            r.push(Record { version: name, since: clock::now(), ..Default::default() });
            r.drain(..r.len().saturating_sub(4));
            r.len() - 1
        });
        &mut r[i]
    }

    /// It has shown a desktop and kept it for a while. That is what "it works"
    /// means here.
    fn settle(&mut self) {
        let _ = std::fs::write(SETTLED, "");
        let Some(here) = self.place else { return };
        if self.trial {
            self.set_boot(Boot { run: here, new: None, tried: 0 });
        }
        let (now, last) = (self.view.now.clone(), self.saved.greeted.clone());
        if last != now.name {
            self.saved.greeted = now.name.clone();
            if !last.is_empty() && now.newer_than(&last) {
                let more = if now.changes.len() > 2 { " And more." } else { "" };
                self.say(Level::Good, &format!("This is Candor {} now", now.name), &format!("{}{more}", now.changes.iter().take(2).cloned().collect::<Vec<_>>().join(" ")));
            } else if !last.is_empty() {
                self.say(Level::Good, &format!("This is Candor {} again", now.name), &format!("Your files are as they were. Candor {last} does not come back by itself, but a later one will."));
            }
        }
        self.save();
        self.rest();
    }

    pub fn tick(&mut self, now: Now) {
        match self.desktop_since {
            None if now.desktop => {
                self.desktop_since = Some(Instant::now());
                // how long it took, once for each start
                if !std::path::Path::new("/run/candor/desktop-came").exists() && self.place.is_some() {
                    let _ = std::fs::write("/run/candor/desktop-came", "");
                    let up = uptime();
                    self.record().started(up);
                    self.save();
                }
            }
            Some(_) if !now.desktop => self.desktop_since = None,
            Some(t) if t.elapsed() > Duration::from_secs(12) && !std::path::Path::new(SETTLED).exists() => self.settle(),
            _ => {}
        }
        if let (false, Some(t), Some(mb), true) = (self.weighed, self.desktop_since, now.memory, self.place.is_some()) {
            if t.elapsed() > Duration::from_secs(40) && self.worker.is_none() {
                self.weighed = true;
                let _ = std::fs::write("/run/candor/weighed", "");
                self.record().weighed(mb);
                self.save();
                self.rest();
            }
        }
        if self.view.cannot.is_some() || self.trial || self.busy {
            return;
        }
        if std::mem::take(&mut self.fetched) {
            return self.begin(Job::Put);
        }
        let left = self.newest.as_ref().is_some_and(|n| self.saved.refused.contains(&n.name));
        let may = self.wanted || now.by_itself && !now.phone && !left;
        match &self.worker {
            // the way to the internet changed, or their mind
            Some(w) if w.job == Job::Fetch && !may => {
                self.stop();
                self.found(now.phone);
            }
            Some(_) => {}
            None if !now.online => {}
            None => {
                if matches!(self.view.stage, Stage::Found { .. }) && !may && !left {
                    self.found(now.phone);
                    self.tell();
                }
                let age = clock::now() - self.saved.looked.unwrap_or(0);
                let due = Instant::now() >= self.next && (self.saved.unfinished || !(0..OFTEN).contains(&age));
                if let Some(job) = by_itself(&self.view.stage, may, due) {
                    self.begin(job);
                }
            }
        }
    }

    /// It waits for their word. Asking once is enough.
    fn tell(&mut self) {
        let Stage::Found { version, .. } = &self.view.stage else { return };
        if self.saved.told != version.name {
            self.saved.told = version.name.clone();
            self.save();
            let title = format!("Candor {} is there", self.saved.told);
            self.say(Level::Good, &title, &self.view.words());
        }
    }

    fn found(&mut self, phone: bool) {
        // the one they went back from is still here, and needs no fetching
        let here = |v: &Version| self.view.other.as_ref().is_some_and(|o| o.name == v.name);
        if let Some(version) = self.newest.clone().filter(|v| !here(v)) {
            let left = self.saved.refused.contains(&version.name);
            let why = if left { Wait::Left } else if phone { Wait::Phone } else { Wait::Asked };
            self.view.stage = Stage::Found { version, bytes: self.size, why };
        }
    }

    pub fn ask(&mut self, a: up::Ask) {
        // In the first seconds of a new version, and while the note is being
        // written, nothing is certain.
        let Some(here) = self.place.filter(|_| !self.trial && !self.busy && self.worker.is_none() && !self.fetched) else { return };
        match a {
            up::Ask::Look if self.view.cannot.is_none() => {
                self.asked = true;
                self.newest = None;
                self.begin(Job::Look);
            }
            up::Ask::Fetch if self.newest.is_some() => {
                let name = self.newest.as_ref().map(|n| n.name.clone());
                self.saved.refused.retain(|n| Some(n) != name.as_ref());
                self.wanted = true;
                self.begin(Job::Fetch);
            }
            up::Ask::Back if self.boot.new.is_none() && self.view.other.is_some() => {
                let name = self.view.now.name.clone();
                self.refuse(&name);
                self.saved.refused.retain(|n| self.view.other.as_ref().is_none_or(|o| *n != o.name));
                self.save();
                self.set_boot(Boot { run: here.other(), new: None, tried: 0 });
            }
            up::Ask::Stay if matches!(self.view.stage, Stage::GoingBack { .. }) => {
                self.saved.refused.retain(|n| *n != self.view.now.name);
                self.save();
                self.set_boot(Boot { run: here, new: None, tried: 0 });
            }
            _ => {}
        }
    }

    // ---- the processes ----

    fn begin(&mut self, job: Job) {
        self.view.trouble = None;
        if job == Job::Look {
            self.next = Instant::now() + HOUR * 6;
        }
        let mut c = Command::new("/bin/candor");
        let mut refused = if std::mem::take(&mut self.asked) { vec![] } else { self.saved.refused.clone() };
        // of one that is still in the other place, nothing has to be fetched
        refused.extend(self.view.other.iter().filter(|_| job == Job::Look).map(|o| o.name.clone()));
        match job {
            Job::Look => c.args(["update-get", "look"]).args(&refused),
            Job::Fetch => c.args(["update-get", "fetch"]).args(&refused),
            Job::Put => c.arg("update-put"),
        };
        let log = std::fs::File::options().create(true).append(true).open("/run/log/update.log").map(Stdio::from).unwrap_or(Stdio::null());
        c.current_dir("/").env_clear().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(log);
        // the last in line for everything, and not much room for what it reads
        let _ = std::fs::create_dir(GROUP);
        for (k, v) in [("cpu.weight", "5"), ("io.weight", "1"), ("io.bfq.weight", "1"), ("memory.high", "100663296")] {
            sys::set(&format!("{GROUP}/{k}"), v);
        }
        unsafe {
            c.pre_exec(move || {
                let _ = std::fs::write(format!("{GROUP}/cgroup.procs"), "0");
                if job == Job::Put { sys::die_with_parent() } else { sys::become_with(ITS_USER, &[]) }
            })
        };
        match c.spawn() {
            Ok(mut p) => {
                let out = p.stdout.take().unwrap();
                unsafe { libc::fcntl(out.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
                self.worker = Some(Worker { job, pid: p.id() as i32, out, inbox: vec![], end: None });
            }
            Err(e) => self.failed(format!("The part that does this could not be started: {e}.")),
        }
        let version = self.newest.clone().unwrap_or_default();
        self.view.stage = match job {
            // one is waiting already, and there is hardly ever a newer one still
            Job::Look if self.view.after_restart().is_some() => return,
            Job::Look => Stage::Looking,
            Job::Fetch => Stage::Fetching { version, done: 0, of: self.size, waiting: false },
            Job::Put => Stage::Writing { version, done: 0.0 },
        };
    }

    fn stop(&mut self) {
        if let Some(w) = self.worker.take() {
            unsafe { libc::kill(w.pid, libc::SIGKILL) };
        }
    }

    fn failed(&mut self, why: String) {
        self.next = Instant::now() + HOUR;
        self.wanted = false;
        self.rest();
        self.view.trouble = Some(why);
    }

    pub fn fd(&self) -> i32 {
        self.worker.as_ref().filter(|w| w.end.is_none()).map_or(-1, |w| w.out.as_raw_fd())
    }

    pub fn read(&mut self) {
        let Some(w) = &mut self.worker else { return };
        let mut b = [0; 4096];
        while let Ok(n) = w.out.read(&mut b) {
            if n == 0 {
                w.end.get_or_insert((Some("It stopped in the middle, without saying why.".into()), false));
                break;
            }
            w.inbox.extend_from_slice(&b[..n]);
        }
        let Some(end) = w.inbox.iter().rposition(|b| *b == b'\n') else { return };
        let all: Vec<u8> = w.inbox.drain(..=end).collect();
        for s in all.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice::<Step>(l).ok()) {
            match (s, &mut self.view.stage) {
                (Step::Newest(v), _) => self.newest = Some(v),
                (Step::Size(n), stage) => {
                    self.size = n;
                    if let Stage::Fetching { of, .. } = stage {
                        *of = n;
                    }
                }
                (Step::Got { done: d, of: o }, Stage::Fetching { done, of, waiting, .. }) => (*done, *of, *waiting) = (d, o, false),
                (Step::Waiting, Stage::Fetching { waiting, .. }) => *waiting = true,
                (Step::Wrote(d), Stage::Writing { done, .. }) => *done = d,
                (Step::End { error, clock }, _) => w.end = Some((error, clock)),
                _ => {}
            }
        }
    }

    pub fn reaped(&mut self, pid: i32) {
        if self.worker.as_ref().is_none_or(|w| w.pid != pid) {
            return;
        }
        self.read();
        let w = self.worker.take().unwrap();
        let (error, clock) = w.end.unwrap_or((Some("It stopped in the middle, without saying why.".into()), false));
        self.clock |= clock;
        match (w.job, error) {
            (Job::Look, None) if self.newest.is_none() => {
                self.saved.looked = Some(clock::now());
                self.saved.unfinished = false;
                self.save();
                self.rest();
            }
            // the next tick says whether it goes on by itself
            (Job::Look, None) => {
                self.saved.unfinished = true;
                self.save();
                self.rest();
                // it may be the one that waits for the next start already
                if self.view.after_restart().is_some_and(|v| Some(&v.name) == self.newest.as_ref().map(|n| &n.name)) {
                    self.newest = None;
                    self.finished();
                } else {
                    self.found(false);
                }
            }
            // the next tick goes on, if nothing else is writing there
            (Job::Fetch, None) => self.fetched = true,
            (Job::Put, None) => {
                self.boot = Boot::read(&state()).unwrap_or(self.boot);
                self.newest = None;
                self.finished();
                if let Some(v) = self.view.after_restart() {
                    let (title, text) = (format!("Candor {} is ready", v.name), "It takes over the next time this PC starts.".to_string());
                    // no reason to interrupt anybody
                    self.news.push(Entry { time: clock::now(), level: Level::Good, title, text, fix: Some(up::show("What is new")), show: false });
                }
            }
            (job, Some(e)) => {
                eprintln!("{job:?}: {e}");
                if job == Job::Put {
                    // whatever it stumbled over, it is fetched anew
                    self.clean();
                    self.boot = Boot::read(&state()).unwrap_or(self.boot);
                }
                self.newest = None;
                self.failed(e);
            }
        }
    }

    fn finished(&mut self) {
        self.wanted = false;
        self.saved.unfinished = false;
        self.saved.looked = Some(clock::now());
        self.save();
        self.clean();
        self.rest();
    }

    fn clean(&self) {
        for n in ["release", "blocks", "new"] {
            let _ = std::fs::remove_file(format!("{GET}/{n}"));
        }
    }
}

/// Whether the way to the internet leads through somebody's phone. The script
/// that gets an address leaves a note about each adapter.
pub fn by_phone(route: &str, is_phone: impl Fn(&str) -> bool) -> bool {
    let ways = route.lines().skip(1).filter_map(|l| {
        let l: Vec<&str> = l.split_whitespace().collect();
        (l.get(1) == Some(&"00000000")).then_some((l.get(6)?.parse::<u32>().ok()?, l[0]))
    });
    ways.min().is_some_and(|(_, name)| is_phone(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_once_a_day_and_fetches_only_what_it_may() {
        let version = Version::default();
        let found = Stage::Found { version: version.clone(), bytes: 5, why: Wait::Phone };
        assert_eq!(by_itself(&Stage::Nothing, true, false), None);
        assert_eq!(by_itself(&Stage::Nothing, false, true), Some(Job::Look));
        assert_eq!(by_itself(&found, true, false), Some(Job::Fetch));
        assert_eq!(by_itself(&found, false, false), None);
        assert_eq!(by_itself(&found, false, true), Some(Job::Look));
        // a later one may replace the one that waits for the next start
        assert_eq!(by_itself(&Stage::Ready { version: version.clone() }, true, true), Some(Job::Look));
        // whoever goes back does not want anything new now
        assert_eq!(by_itself(&Stage::GoingBack { version }, true, true), None);
    }

    #[test]
    fn a_phone_is_told_from_a_router() {
        let line = |name: &str, metric: u32| format!("{name}\t00000000\t0100A8C0\t0003\t0\t0\t{metric}\t00000000\t0\t0\t0\n");
        let head = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n";
        let phones = |n: &str| n == "wlan0";
        assert!(by_phone(&format!("{head}{}", line("wlan0", 600)), phones));
        // the cable is used before it
        assert!(!by_phone(&format!("{head}{}{}", line("wlan0", 600), line("eth0", 100)), phones));
        assert!(!by_phone(head, phones));
    }
}
