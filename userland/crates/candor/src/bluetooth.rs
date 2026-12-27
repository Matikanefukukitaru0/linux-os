//! Bluetooth from the terminal:
//!
//! ```text
//! bluetooth                        what is connected, and what is around
//! bluetooth connect NAME
//! bluetooth disconnect NAME | forget NAME | on | off
//! ```

use candor_core::bluetooth::*;
use candor_core::proto::{FromSteward, Link, State, ToSteward};
use std::time::{Duration, Instant};

pub fn run(args: &[String]) {
    let words: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let Ok(mut link) = Link::connect() else {
        eprintln!("The steward does not answer.");
        std::process::exit(1)
    };
    let (name, ask): (_, fn(String) -> Ask) = match words[..] {
        [] => return show(link),
        ["on"] => return link.send(&ToSteward::Bluetooth(Ask::Switch(true))),
        ["off"] => return link.send(&ToSteward::Bluetooth(Ask::Switch(false))),
        ["connect", name] => return connect(link, name),
        ["disconnect", name] => (name, Ask::Disconnect),
        ["forget", name] => (name, Ask::Forget),
        _ => {
            eprintln!("bluetooth | bluetooth connect NAME | bluetooth disconnect NAME | bluetooth forget NAME | bluetooth on | bluetooth off");
            std::process::exit(2)
        }
    };
    let mut id = None;
    watch(&mut link, 2, |s| {
        id = find(&s.bluetooth, name).map(|d| d.id.clone());
        true
    });
    match id {
        Some(id) => link.send(&ToSteward::Bluetooth(ask(id))),
        None => {
            eprintln!("Nothing of yours is called “{name}”.");
            std::process::exit(1)
        }
    }
}

fn find<'a>(b: &'a Bluetooth, name: &str) -> Option<&'a Device> {
    b.devices.iter().find(|d| d.name == name || d.id == name).or_else(|| b.devices.iter().find(|d| d.name.eq_ignore_ascii_case(name)))
}

/// Hand every new state to `f` until it says that this was enough.
fn watch(link: &mut Link, seconds: u64, mut f: impl FnMut(&State) -> bool) {
    link.send(&ToSteward::Watch);
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end && !link.closed {
        for m in link.receive::<FromSteward>() {
            if let FromSteward::State(s) = m {
                if f(&s) {
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn show(mut link: Link) {
    link.send(&ToSteward::Bluetooth(Ask::Watch(true)));
    let began = Instant::now();
    watch(&mut link, 12, |s| {
        let b = &s.bluetooth;
        // devices take a while to be heard
        if matches!(b.radio, Radio::On | Radio::Starting) && began.elapsed() < Duration::from_secs(10) {
            return false;
        }
        match &b.radio {
            Radio::None => println!("This PC has no Bluetooth."),
            Radio::Unusable(why) => println!("{why}"),
            Radio::Blocked => println!("Bluetooth is switched off by a switch or key on this PC."),
            Radio::Off => println!("Bluetooth is off."),
            Radio::Starting => println!("Bluetooth is still waking up."),
            Radio::On if b.devices.is_empty() => println!("Nothing is around. {}", how_to_pair(Kind::Headphones)),
            Radio::On => {}
        }
        for d in &b.devices {
            let mut about = vec![];
            about.extend(d.connected.then(|| "connected".to_string()));
            about.extend((d.paired && !d.connected).then(|| "yours".to_string()));
            about.extend(d.battery.map(|p| format!("battery at {p}%")));
            about.extend(d.kind.refusal().filter(|_| !d.paired).map(|_| "not for PCs".to_string()));
            println!("  {}{}", d.name, if about.is_empty() { String::new() } else { format!("  ({})", about.join(", ")) });
        }
        true
    });
    link.send(&ToSteward::Bluetooth(Ask::Watch(false)));
}

fn connect(mut link: Link, name: &str) {
    link.send(&ToSteward::Bluetooth(Ask::Watch(true)));
    let mut found = None;
    watch(&mut link, 25, |s| {
        found = find(&s.bluetooth, name).cloned();
        found.is_some()
    });
    if let Some(why) = found.as_ref().filter(|d| !d.paired).and_then(|d| d.kind.refusal()) {
        eprintln!("{why}");
        std::process::exit(1)
    }
    let Some(id) = found.map(|d| d.id) else {
        eprintln!("“{name}” is not around. {}", how_to_pair(Kind::Headphones));
        std::process::exit(1)
    };
    link.send(&ToSteward::Bluetooth(Ask::Connect(id.clone())));
    let (mut ok, mut told, mut answer) = (false, String::new(), None);
    let mut end = false;
    while !end && !link.closed {
        watch(&mut link, 1, |s| {
            let b = &s.bluetooth;
            if let Some(f) = b.failed.as_ref().filter(|f| f.id == id) {
                println!("{}", f.words());
                end = true;
            } else if b.device(&id).is_some_and(|d| d.connected) {
                println!("“{name}” is connected.");
                (ok, end) = (true, true);
            } else if let Some(q) = b.question.as_ref().filter(|q| q.id() == id) {
                let text = match q {
                    Question::Type { code, .. } => format!("Type {code} on “{name}”, then press Enter there."),
                    Question::Same { code, .. } => format!("Does “{name}” show {code}, too? yes or no: "),
                    Question::Code { .. } => format!("The code of “{name}”, very often 0000: "),
                    Question::Allow { .. } => format!("Let “{name}” in? yes or no: "),
                };
                if text != told {
                    println!("{text}");
                    told = text;
                    answer = Some(q.clone());
                    return true;
                }
            }
            end
        });
        match answer.take() {
            None | Some(Question::Type { .. }) => {}
            Some(q) => {
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                let line = line.trim().to_string();
                let yes = line.to_lowercase().starts_with('y');
                link.send(&ToSteward::Bluetooth(if matches!(q, Question::Code { .. }) { Ask::Code(line) } else { Ask::Answer(yes) }));
            }
        }
    }
    link.send(&ToSteward::Bluetooth(Ask::Watch(false)));
    std::process::exit(!ok as i32);
}
