//! Why is it slow?
//!
//! The steward measures; this decides what the measurements mean and says it
//! in a sentence. Everything here is a pure function of a `Snapshot`, so every
//! sentence Candor can say is testable. Two rules:
//!
//!  * never claim what was not measured - every finding carries its evidence;
//!  * always name who, and offer something to do about it.

use crate::net::Reach;
use crate::proto::{Act, RunState};
use crate::words;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Level {
    #[default]
    Good,
    /// Something is going on, and you may feel it.
    Busy,
    /// Something needs you.
    Trouble,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Fix {
    pub label: String,
    pub act: Act,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Finding {
    /// Stays the same while the situation does.
    pub key: String,
    pub level: Level,
    /// For the taskbar, two or three words.
    pub short: String,
    pub title: String,
    pub text: String,
    /// The measurements behind it.
    pub facts: Vec<String>,
    pub fixes: Vec<Fix>,
}

/// Why an app is not answering, as far as the kernel can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Stuck {
    /// Running flat out without coming up for air.
    Looping,
    /// Asleep inside the kernel until a disk replies.
    Disk,
    /// Its memory is being brought back.
    Memory,
    #[default]
    Waiting,
}

#[derive(Clone, Debug, Default)]
pub struct AppSample {
    pub id: String,
    pub name: String,
    pub run: RunState,
    pub focused: bool,
    pub slowed: bool,
    /// In cores: 1.0 is one core flat out.
    pub cpu: f32,
    pub memory: u64,
    /// Bytes per second its memory is growing.
    pub growth: f64,
    pub read: f64,
    pub write: f64,
    /// Share of the time it had to wait for the processor, 0 to 1.
    pub cpu_wait: f32,
    /// Seconds since it last answered; 0 when it is answering.
    pub silent: f32,
    pub stuck: Stuck,
    /// May still be getting ready, because it was opened only this many seconds ago.
    pub opening: Option<f32>,
    /// Share of its processor time that went into drawing 3D pictures, 0 to 1.
    pub drawing: f32,
}

#[derive(Clone, Debug, Default)]
pub struct DiskSample {
    pub name: String,
    /// Share of the time it was busy, 0 to 1.
    pub busy: f32,
    pub read: f64,
    pub write: f64,
    pub spinning: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub cores: f32,
    /// Share of the whole processor in use, 0 to 1.
    pub cpu: f32,
    /// Share of the time something was held up, 0 to 1, from the kernel's PSI.
    pub cpu_wait: f32,
    pub memory_wait: f32,
    pub disk_wait: f32,
    pub memory_total: u64,
    pub memory_free: u64,
    pub temperature: Option<f32>,
    /// The processor has cut its own speed because of heat.
    pub throttled: bool,
    pub disks: Vec<DiskSample>,
    pub home_total: u64,
    pub home_free: u64,
    pub battery: Option<(f32, bool)>,
    pub apps: Vec<AppSample>,
    /// Why the graphics chip does not draw 3D pictures, if it does not.
    pub no_chip: Option<&'static str>,
    /// How far the way to the internet goes, and by which way, in words.
    pub reach: Reach,
    pub via: String,
    /// The Wi-Fi signal, 1 to 4, if that is the way.
    pub bars: Option<u8>,
    /// Set while Candor itself is copying, checking or updating something.
    pub own_work: Option<String>,
}

fn fix(label: &str, act: Act) -> Fix {
    Fix { label: label.into(), act }
}

fn percent(v: f32) -> String {
    format!("{:.0}%", (v * 100.0).clamp(0.0, 100.0))
}

/// Everything worth saying about this moment, most important first.
pub fn explain(s: &Snapshot) -> Vec<Finding> {
    let mut out = Vec::new();
    for a in &s.apps {
        held(s, a, &mut out);
        silent(s, a, &mut out);
    }
    memory(s, &mut out);
    heat(s, &mut out);
    processor(s, &mut out);
    disk(s, &mut out);
    space(s, &mut out);
    battery(s, &mut out);
    network(s, &mut out);
    // stable: within a level, the order above is the order of importance
    out.sort_by_key(|f| std::cmp::Reverse(f.level));
    out
}

fn network(s: &Snapshot, out: &mut Vec<Finding>) {
    let Some((title, text)) = s.reach.words(&s.via) else { return };
    let mut facts = vec![format!(
        "{}, {}",
        if s.reach == Reach::NoAddress { "No address given" } else { "Address given" },
        match s.reach {
            Reach::NoAddress => "asked for 20 seconds",
            Reach::NoRouter => "no answer from the router",
            Reach::NoInternet => "router answers, nothing beyond it does",
            Reach::NoNames => "internet answers, name lookups fail",
            _ => "a name that does not exist was “found” inside this network",
        }
    )];
    let mut fixes = vec![];
    if s.reach == Reach::SignIn {
        fixes.push(fix("Open the sign-in page", Act::Open { app: "browser".into(), args: vec![crate::net::SIGN_IN.into()] }));
    }
    if let Some(b) = s.bars {
        facts.push(format!("Wi-Fi signal: {b} of 4 bars"));
        fixes.push(fix("Show networks", Act::ShowNetworks));
    }
    out.push(Finding {
        key: "network".into(),
        level: Level::Busy,
        short: if s.reach == Reach::SignIn { "Sign-in needed" } else { "No internet" }.into(),
        title: title.into(),
        text,
        facts,
        fixes,
    });
}

fn held(s: &Snapshot, a: &AppSample, out: &mut Vec<Finding>) {
    if a.run != RunState::Held {
        return;
    }
    out.push(Finding {
        key: format!("held:{}", a.id),
        level: Level::Trouble,
        short: format!("{} is on hold", a.name),
        title: format!("{} was using up all your memory", a.name),
        text: format!(
            "It had reached {} of your {} and was still growing. I put it on hold before the whole PC froze. \
             Nothing in it is lost. You decide what happens next.",
            words::size(a.memory),
            words::size(s.memory_total)
        ),
        facts: vec![
            format!("{} uses {}", a.name, words::size(a.memory)),
            format!("{} of {} memory is free", words::size(s.memory_free), words::size(s.memory_total)),
        ],
        fixes: vec![
            fix(&format!("End {}", a.name), Act::End(a.id.clone())),
            fix("Let it carry on", Act::AllowMemory(a.id.clone())),
        ],
    });
}

fn silent(s: &Snapshot, a: &AppSample, out: &mut Vec<Finding>) {
    if a.silent < 3.0 || a.run != RunState::Running {
        return;
    }
    let opening = a.opening.filter(|_| a.stuck == Stuck::Looping);
    let (text, fact) = match a.stuck {
        // from outside, a long start and an endless one look the same
        Stuck::Looping if opening.is_some() => (
            "It is working without a break, and does not listen to you meanwhile. It was opened only recently, \
             and big programs can need minutes to get ready, above all the first time. \
             If this goes on for much longer, it may be going round in circles.",
            format!("{} keeps {:.1} cores busy", a.name, a.cpu),
        ),
        Stuck::Looping => (
            "It is going round in circles: working flat out without ever stopping to listen to you. \
             That is a mistake in the app, and waiting seldom helps.",
            format!("{} keeps {:.1} cores busy", a.name, a.cpu),
        ),
        Stuck::Disk => {
            let disk = s.disks.iter().max_by(|x, y| x.busy.total_cmp(&y.busy));
            (
                "It asked the disk for something and the disk has not replied yet. It will carry on by itself.",
                disk.map_or("Waiting inside the kernel for a disk".into(), |d| format!("{} is {} busy", d.name, percent(d.busy))),
            )
        }
        Stuck::Memory => (
            "Its memory had been packed away and is being brought back. It will carry on by itself.",
            format!("{} of memory is free", words::size(s.memory_free)),
        ),
        Stuck::Waiting => (
            "It is waiting for something that has not happened: often another program, or a website that does not reply. \
             It is not using the processor.",
            format!("{} is asleep", a.name),
        ),
    };
    let own = matches!(a.stuck, Stuck::Looping | Stuck::Waiting);
    out.push(Finding {
        key: format!("silent:{}", a.id),
        level: if own && opening.is_none() { Level::Trouble } else { Level::Busy },
        short: if opening.is_some() { format!("{} is still busy", a.name) } else { format!("{} is stuck", a.name) },
        title: format!("{} is not answering", a.name),
        text: text.into(),
        facts: [Some(format!("No reply for {}", words::duration(a.silent as f64))), Some(fact)]
            .into_iter()
            .chain([opening.map(|s| format!("Opened {} ago", words::duration(s as f64)))])
            .flatten()
            .collect(),
        fixes: if own {
            vec![fix(&format!("End {}", a.name), Act::End(a.id.clone()))]
        } else {
            vec![]
        },
    });
}

fn memory(s: &Snapshot, out: &mut Vec<Finding>) {
    // an app on hold is the whole story; `held` tells it
    if s.memory_total == 0 || s.apps.iter().any(|a| a.run == RunState::Held) {
        return;
    }
    let free = s.memory_free as f32 / s.memory_total as f32;
    let hurting = s.memory_wait > 0.10;
    if free > 0.12 && !hurting {
        return;
    }
    let big = s.apps.iter().filter(|a| a.run == RunState::Running).max_by_key(|a| a.memory);
    let mut facts =
        vec![format!("{} of {} is free", words::size(s.memory_free), words::size(s.memory_total))];
    if hurting {
        facts.push(format!("{} of the time was spent moving memory about", percent(s.memory_wait)));
    }
    let mut fixes = Vec::new();
    let text = match big.filter(|a| a.memory > s.memory_total / 10) {
        Some(a) => {
            facts.push(format!("{} uses {}", a.name, words::size(a.memory)));
            fixes.push(fix(&format!("Close {}", a.name), Act::Close(a.id.clone())));
            if !a.focused {
                fixes.push(fix(&format!("Pause {}", a.name), Act::Pause(a.id.clone())));
            }
            format!("{} holds the most, {}. Apps you are not using are paused and packed away to make room.", a.name, words::size(a.memory))
        }
        None => "No single app is to blame; together they fill it. Closing a few would help.".into(),
    };
    out.push(Finding {
        key: "memory".into(),
        level: if hurting || free < 0.05 { Level::Trouble } else { Level::Busy },
        short: "Memory nearly full".into(),
        title: if hurting { "Your PC is slow because its memory is full" } else { "Memory is nearly full" }.into(),
        text,
        facts,
        fixes,
    });
}

fn heat(s: &Snapshot, out: &mut Vec<Finding>) {
    if !s.throttled {
        return;
    }
    let mut facts = vec!["The processor reports it cut its own speed".into()];
    if let Some(t) = s.temperature {
        facts.insert(0, format!("{t:.0} °C"));
    }
    let hot = s.apps.iter().filter(|a| a.run == RunState::Running).max_by(|a, b| a.cpu.total_cmp(&b.cpu));
    let mut fixes = vec![];
    if let Some(a) = hot.filter(|a| a.cpu > 0.5) {
        facts.push(format!("{} is making most of the heat", a.name));
        fixes.push(fix(&format!("Slow down {}", a.name), Act::Slow(a.id.clone())));
    }
    out.push(Finding {
        key: "heat".into(),
        level: Level::Trouble,
        short: "Running hot".into(),
        title: "Your PC is slow because it is too hot".into(),
        text: "The processor slows itself down so it is not damaged. Check that nothing covers the vents and that the \
               fan turns. Dust is the usual reason in an older PC."
            .into(),
        facts,
        fixes,
    });
}

fn processor(s: &Snapshot, out: &mut Vec<Finding>) {
    if s.cpu < 0.85 {
        return;
    }
    let waiting = s.cpu_wait >= 0.15;
    let mut facts = vec![format!("The processor is {} busy", percent(s.cpu))];
    let top = s.apps.iter().filter(|a| a.run == RunState::Running).max_by(|a, b| a.cpu.total_cmp(&b.cpu));
    let front = s.apps.iter().find(|a| a.focused);
    let Some(a) = top.filter(|a| a.cpu / s.cores.max(1.0) > 0.18) else {
        if !waiting {
            return;
        }
        let own = s.own_work.as_ref();
        out.push(Finding {
            key: "cpu".into(),
            level: Level::Busy,
            short: "Busy".into(),
            title: "The processor has more to do than it can manage".into(),
            text: match own {
                Some(w) => format!("Candor itself is busy: {w}."),
                None => "Many small things at once, no single app is to blame. It should pass.".into(),
            },
            facts,
            fixes: vec![],
        });
        return;
    };
    let share = a.cpu / s.cores.max(1.0);
    facts.push(format!("{} uses {:.1} of {:.0} cores", a.name, a.cpu, s.cores));
    if let Some(f) = front.filter(|f| f.id != a.id && f.cpu_wait > 0.05) {
        facts.push(format!("{} spent {} of its time waiting for a turn", f.name, percent(f.cpu_wait)));
    }
    let mut fixes = Vec::new();
    if !a.slowed {
        fixes.push(fix("Slow it down", Act::Slow(a.id.clone())));
    }
    fixes.push(fix("Pause it", Act::Pause(a.id.clone())));
    let (title, mut text) = if !waiting {
        // Fully used but nobody kept waiting: that is what a processor is for.
        (
            format!("{} is working hard", a.name),
            format!(
                "It is using {} of your processor. Nothing else is waiting for a turn, so nothing is being slowed down. \
                 You may hear the fan, and a battery empties faster.",
                words::share(share)
            ),
        )
    } else if a.focused {
        (
            format!("{} is working hard", a.name),
            format!("It is using {} of your processor. Other things have to wait until it is done.", words::share(share)),
        )
    } else {
        (
            format!("{} is slowing everything down", a.name),
            format!(
                "It is using {} of your processor{}. Candor is already putting the window you are using first.",
                words::share(share),
                if front.is_some() { " while you work in something else" } else { "" }
            ),
        )
    };
    if let Some(because) = s.no_chip.filter(|_| a.drawing > 0.3) {
        text += &format!(" It draws 3D pictures, and that is the processor's work here because {because}.");
        facts.push(format!("{} of its work since it started was drawing", percent(a.drawing)));
    }
    out.push(Finding { key: format!("cpu:{}", a.id), level: Level::Busy, short: format!("Busy: {}", a.name), title, text, facts, fixes });
}

fn disk(s: &Snapshot, out: &mut Vec<Finding>) {
    let Some(d) = s.disks.iter().max_by(|a, b| a.busy.total_cmp(&b.busy)) else { return };
    if d.busy < 0.85 || s.disk_wait < 0.20 {
        return;
    }
    let mut facts = vec![
        format!("{} is {} busy", d.name, percent(d.busy)),
        format!("Reading {}, writing {}", words::speed(d.read), words::speed(d.write)),
    ];
    let top = s
        .apps
        .iter()
        .filter(|a| a.run == RunState::Running && a.read + a.write > 100_000.0)
        .max_by(|a, b| (a.read + a.write).total_cmp(&(b.read + b.write)));
    let mut fixes = vec![];
    let title = match top {
        Some(a) => {
            facts.push(format!("{} accounts for {}", a.name, words::speed(a.read + a.write)));
            if !a.focused {
                fixes.push(fix(&format!("Pause {}", a.name), Act::Pause(a.id.clone())));
            }
            format!("{} is keeping the disk busy", a.name)
        }
        None => "The disk cannot keep up".into(),
    };
    let tail = if d.spinning {
        " This is a spinning hard disk; swapping it for an SSD would be the single biggest improvement to this PC."
    } else {
        ""
    };
    out.push(Finding {
        key: "disk".into(),
        level: Level::Busy,
        short: "Disk busy".into(),
        title,
        text: format!("Anything that needs a file has to queue for it.{tail}"),
        facts,
        fixes,
    });
}

fn space(s: &Snapshot, out: &mut Vec<Finding>) {
    if s.home_total < 1 << 30 {
        return;
    }
    let free = s.home_free as f32 / s.home_total as f32;
    if free > 0.05 || s.home_free > 5 << 30 {
        return;
    }
    out.push(Finding {
        key: "space".into(),
        level: if s.home_free < 200 << 20 { Level::Trouble } else { Level::Busy },
        short: "Disk nearly full".into(),
        title: "There is hardly any room left for your files".into(),
        text: "When it runs out, apps cannot save. The Recycle Bin is a good place to start.".into(),
        facts: vec![format!("{} of {} is free", words::size(s.home_free), words::size(s.home_total))],
        fixes: vec![fix("Open Files", Act::Open { app: "files".into(), args: vec![] })],
    });
}

fn battery(s: &Snapshot, out: &mut Vec<Finding>) {
    let Some((p, false)) = s.battery else { return };
    if p > 10.0 {
        return;
    }
    out.push(Finding {
        key: if p <= 5.0 { "battery:5" } else { "battery:10" }.into(),
        level: if p <= 5.0 { Level::Trouble } else { Level::Busy },
        short: format!("Battery {p:.0}%"),
        title: "The battery is nearly empty".into(),
        text: "Plug it in soon, and save what you are working on.".into(),
        facts: vec![format!("{p:.0}% left")],
        fixes: vec![],
    });
}

/// What the taskbar says.
pub fn mood(findings: &[Finding]) -> (Level, String) {
    match findings.first() {
        Some(f) => (f.level, f.short.clone()),
        None => (Level::Good, "All good".into()),
    }
}

/// Why an app went away, from how it ended. `None` if it simply closed.
pub fn ending(name: &str, signal: Option<i32>, code: i32, out_of_memory: bool, last_words: &str) -> Option<(String, String)> {
    let title = format!("{name} stopped working");
    let safe = "Nothing else was affected.";
    if out_of_memory {
        return Some((
            format!("{name} had to be closed"),
            format!("There was no memory left at all, and it was using the most. {safe}"),
        ));
    }
    if let Some(known) = crate::program::hint(last_words).filter(|_| signal.is_none() && code != 0) {
        return Some((title, format!("{known} {safe}")));
    }
    let text = match signal {
        Some(libc::SIGSEGV) | Some(libc::SIGBUS) => "It tried to use memory that does not belong to it, so it was stopped. That is a mistake in the app, not something you did.",
        Some(libc::SIGABRT) | Some(libc::SIGTRAP) => "It noticed something had gone wrong inside and gave up. That is a mistake in the app, not something you did.",
        Some(libc::SIGILL) => "It used an instruction this PC's processor does not have. It may have been made for newer PCs.",
        Some(libc::SIGFPE) => "It tried an impossible sum, such as dividing by zero. That is a mistake in the app, not something you did.",
        Some(libc::SIGXFSZ) => "It tried to write a file that was too large.",
        Some(libc::SIGKILL) | Some(libc::SIGTERM) | Some(libc::SIGHUP) | Some(libc::SIGINT) => return None,
        Some(_) => "It ended unexpectedly.",
        None => match code {
            0 => return None,
            126 => "It could not be started: the file is there, but it is not a program this PC can run.",
            127 => "It could not be started: the program is missing.",
            _ => "It closed itself after an error.",
        },
    };
    let mut text = format!("{text} {safe}");
    let last = last_words.trim();
    if !last.is_empty() {
        text += &format!(" Its last words: “{}”", last.chars().take(160).collect::<String>());
    }
    Some((title, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn calm() -> Snapshot {
        Snapshot {
            cores: 2.0,
            cpu: 0.05,
            memory_total: 2 * GB,
            memory_free: GB,
            home_total: 100 * GB,
            home_free: 50 * GB,
            disks: vec![DiskSample { name: "SSD".into(), busy: 0.02, ..Default::default() }],
            apps: vec![
                AppSample { id: "notepad-1".into(), name: "Notepad".into(), focused: true, memory: 20 << 20, ..Default::default() },
                AppSample { id: "video-1".into(), name: "Video Maker".into(), memory: 300 << 20, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn a_calm_pc_says_nothing() {
        assert!(explain(&calm()).is_empty());
        assert_eq!(mood(&[]).1, "All good");
    }

    #[test]
    fn being_busy_alone_slows_nothing_down() {
        let mut s = calm();
        s.cpu = 1.0;
        s.cpu_wait = 0.02;
        assert!(explain(&s).is_empty());
        s.apps[1].cpu = 1.9;
        let f = explain(&s);
        assert_eq!(f[0].title, "Video Maker is working hard");
        assert!(f[0].text.contains("nothing is being slowed down") && !f[0].text.contains("3D"));
        // and why it works so hard, if that is known
        (s.apps[1].drawing, s.no_chip) = (0.8, Some("the chip is on holiday"));
        let f = explain(&s);
        assert!(f[0].text.ends_with("It draws 3D pictures, and that is the processor's work here because the chip is on holiday."), "{}", f[0].text);
        assert!(f[0].facts.contains(&"80% of its work since it started was drawing".to_string()), "{:?}", f[0].facts);
    }

    #[test]
    fn a_background_hog_is_named() {
        let mut s = calm();
        s.cpu = 1.0;
        s.cpu_wait = 0.6;
        s.apps[1].cpu = 1.9;
        s.apps[0].cpu_wait = 0.3;
        let f = explain(&s);
        assert_eq!(f[0].title, "Video Maker is slowing everything down");
        assert!(f[0].facts.iter().any(|x| x == "Notepad spent 30% of its time waiting for a turn"), "{:?}", f[0].facts);
        assert_eq!(f[0].fixes[0].act, Act::Slow("video-1".into()));
        assert_eq!(mood(&f), (Level::Busy, "Busy: Video Maker".into()));
        s.apps[1].slowed = true;
        assert_eq!(explain(&s)[0].fixes[0].act, Act::Pause("video-1".into()));
    }

    #[test]
    fn nobody_is_blamed_without_evidence() {
        let mut s = calm();
        s.cpu = 1.0;
        s.cpu_wait = 0.6;
        let f = explain(&s);
        assert!(f[0].text.contains("no single app"));
        assert!(f[0].fixes.is_empty());
    }

    #[test]
    fn memory_trouble_outranks_a_busy_processor() {
        let mut s = calm();
        s.cpu = 1.0;
        s.cpu_wait = 0.6;
        s.apps[1].cpu = 1.5;
        s.apps[1].memory = 1200 << 20;
        s.memory_free = 40 << 20;
        s.memory_wait = 0.4;
        let f = explain(&s);
        assert_eq!(f[0].title, "Your PC is slow because its memory is full");
        assert_eq!(f[1].key, "cpu:video-1");
    }

    #[test]
    fn a_held_app_comes_first_with_a_choice() {
        let mut s = calm();
        s.memory_free = 60 << 20;
        s.apps[1].run = RunState::Held;
        s.apps[1].memory = 1500 << 20;
        let f = explain(&s);
        assert_eq!(f[0].key, "held:video-1");
        assert_eq!(f[0].fixes.len(), 2);
    }

    #[test]
    fn silence_is_explained_by_its_cause() {
        let mut s = calm();
        s.apps[0].silent = 6.0;
        s.apps[0].stuck = Stuck::Looping;
        s.apps[0].cpu = 1.0;
        let f = explain(&s);
        assert_eq!((f[0].level, f[0].fixes.len()), (Level::Trouble, 1));
        assert!(f[0].text.contains("round in circles"));
        // It may just be getting ready, and nobody can tell from outside.
        s.apps[0].opening = Some(150.0);
        let f = explain(&s);
        assert_eq!((f[0].level, f[0].fixes.len()), (Level::Busy, 1));
        assert!(f[0].text.contains("get ready") && !f[0].text.contains("mistake in the app"));
        assert_eq!(f[0].facts[2], "Opened 3 minutes ago");
        s.apps[0].stuck = Stuck::Disk;
        let f = explain(&s);
        // Waiting for a disk is nobody's fault: do not suggest killing it.
        assert_eq!((f[0].level, f[0].fixes.len()), (Level::Busy, 0));
        // An app we froze ourselves is not "not answering".
        s.apps[0].run = RunState::Napping;
        assert!(explain(&s).is_empty());
    }

    #[test]
    fn heat_disk_space_and_battery() {
        let mut s = calm();
        s.throttled = true;
        s.temperature = Some(97.0);
        s.disks[0] = DiskSample { name: "Hard disk".into(), busy: 0.99, spinning: true, write: 3e6, ..Default::default() };
        s.disk_wait = 0.5;
        s.home_free = 100 << 20;
        s.battery = Some((4.0, false));
        let f = explain(&s);
        let keys: Vec<_> = f.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["heat", "space", "battery:5", "disk"]);
        assert!(f[3].text.contains("SSD"));
        s.battery = Some((4.0, true));
        assert!(!explain(&s).iter().any(|f| f.key.starts_with("battery")));
    }

    #[test]
    fn endings() {
        assert_eq!(ending("X", None, 0, false, ""), None);
        assert_eq!(ending("X", Some(libc::SIGTERM), 0, false, ""), None);
        assert!(ending("X", Some(libc::SIGSEGV), 0, false, "").unwrap().1.contains("not something you did"));
        assert!(ending("X", Some(libc::SIGKILL), 0, true, "").unwrap().1.contains("no memory left"));
        assert!(ending("X", None, 127, false, "").unwrap().1.contains("missing"));
        assert!(ending("X", None, 1, false, "no such file\n").unwrap().1.ends_with("“no such file”"));
    }
}
