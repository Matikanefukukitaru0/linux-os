//! `why` in a terminal: the same answer as the panel behind the taskbar.
//! `what` says what a program is, and whether it runs here. And `open` opens
//! an app, a file or a folder as a double click would.

use candor_core::proto::{Act, FromSteward, Link, State, ToSteward};
use candor_core::settings::Settings;
use candor_core::program::{self, Answer};
use candor_core::{apps, clock, windows};
use std::time::{Duration, Instant};

const HELP: &str = "Tells you how this PC is doing, and why.

  why           what is going on now
  why diary     what happened before
  why --json    everything that was measured, for scripts";

pub fn run(args: &[String]) {
    let diary = match args.first().map(String::as_str) {
        None | Some("--json") => false,
        Some("diary") => true,
        _ => return println!("{HELP}"),
    };
    let Ok(mut link) = Link::connect() else {
        eprintln!("The steward does not answer, so there is nothing to say.");
        std::process::exit(1);
    };
    link.send(&if diary { ToSteward::Diary } else { ToSteward::Watch });
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !link.closed {
        for m in link.receive() {
            match m {
                FromSteward::State(s) if !args.is_empty() => return println!("{}", serde_json::to_string(&s).unwrap_or_default()),
                FromSteward::State(s) => return tell(&s),
                FromSteward::Diary(d) if diary => {
                    let s = Settings::load();
                    for e in d {
                        let t = clock::local(&s.zone, e.time);
                        println!("{}, {}\n  {}\n  {}\n", t.date(), t.time(s.clock_24h), e.title, e.text);
                    }
                    return;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!("The steward did not answer in time.");
    std::process::exit(1);
}

fn tell(s: &State) {
    if s.findings.is_empty() {
        return println!("{}. Nothing is holding this PC up.", s.mood);
    }
    for f in &s.findings {
        println!("{}\n  {}", f.title, f.text);
        for fact in &f.facts {
            println!("  - {fact}");
        }
        println!();
    }
}

pub fn what(args: &[String]) {
    if args.is_empty() {
        return println!("what FILE...   what kind of program it is, and whether it runs here");
    }
    for file in args {
        let Some(p) = program::identify(file.as_ref()) else {
            println!("{file}: {}", if std::fs::exists(file).unwrap_or(false) { "not a program" } else { "there is no such file" });
            continue;
        };
        let (runs, why) = match &p.answer {
            // which is offered as soon as it is opened
            Answer::Yes(program::Run::Windows(_)) if !windows::here() => ("runs here once you have Wine", ""),
            Answer::Yes(_) => ("runs here", ""),
            Answer::No(why) => ("cannot run here", why.as_str()),
        };
        println!("{file}: {}, {runs}", p.kind);
        for line in [why].into_iter().chain(p.facts.iter().map(|f| f.as_str())).filter(|l| !l.is_empty()) {
            println!("  {line}");
        }
    }
}

pub fn open(args: &[String]) {
    let Some(what) = args.first() else { return println!("open APP, FILE, FOLDER or WEB ADDRESS") };
    // programs say it in different ways
    let what = &match what.strip_prefix("file://") {
        Some(p) => candor_core::files::unescape(&p[p.find('/').unwrap_or(0)..]),
        None => what.clone(),
    };
    let (app, args) = match apps::find(what) {
        Some(_) => (what.clone(), args[1..].to_vec()),
        None if what.starts_with("http://") || what.starts_with("https://") => apps::web(what),
        None => {
            let path = match std::fs::canonicalize(what) {
                Ok(p) => p,
                Err(_) => {
                    eprintln!("There is no app, file or folder called {what:?}.");
                    std::process::exit(1);
                }
            };
            if path.is_dir() { ("files".into(), vec![path.to_string_lossy().into_owned()]) } else { apps::opener(&path) }
        }
    };
    match Link::connect() {
        Ok(mut l) => l.send(&ToSteward::Do(Act::Open { app, args })),
        Err(e) => {
            eprintln!("The steward does not answer: {e}");
            std::process::exit(1);
        }
    }
}

/// Scripts for programs from elsewhere ask `ldconfig -p` which libraries there
/// are. Candor's lie in one folder, so there is no index to print or to renew.
pub fn libraries(args: &[String]) {
    if !args.iter().any(|a| a == "-p" || a == "--print-cache") {
        return;
    }
    let names = std::fs::read_dir(program::LIBRARIES).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
    let mut names: Vec<_> = names.filter(|n| n.contains(".so")).collect();
    names.sort_unstable();
    println!("{} libs found", names.len());
    names.iter().for_each(|n| println!("\t{n} (libc6,x86-64) => {}/{n}", program::LIBRARIES));
}
