//! Wi-Fi from the terminal:
//!
//! ```text
//! wifi                    how things are, and what is in range
//! wifi join NAME          asks for the password
//! wifi leave | forget NAME | on | off
//! ```

use candor_core::net::*;
use candor_core::proto::{FromSteward, Link, State, ToSteward};
use std::io::{BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};

pub fn run(args: &[String]) {
    let words: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let Ok(mut link) = Link::connect() else {
        eprintln!("The steward does not answer.");
        std::process::exit(1)
    };
    let id = |name: &str| hex(name.as_bytes());
    let ask = match words[..] {
        [] => return show(link),
        ["on"] => WifiAsk::Switch(true),
        ["off"] => WifiAsk::Switch(false),
        ["leave"] => WifiAsk::Leave,
        ["forget", name] => WifiAsk::Forget(id(name)),
        ["join", name] => return join(link, name),
        _ => {
            eprintln!("wifi | wifi join NAME | wifi leave | wifi forget NAME | wifi on | wifi off");
            std::process::exit(2)
        }
    };
    link.send(&ToSteward::Wifi(ask));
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
    link.send(&ToSteward::Wifi(WifiAsk::Watch(true)));
    let began = Instant::now();
    watch(&mut link, 8, |s| {
        // give the scan a moment, unless there is nothing to wait for
        if s.wifi.radio == Radio::On && began.elapsed() < Duration::from_secs(4) {
            return false;
        }
        println!("{}", match &s.wifi.radio {
            Radio::NoCard => "Candor cannot find a Wi-Fi card.".into(),
            Radio::Unusable(why) => why.clone(),
            Radio::Blocked => "Wi-Fi is switched off by a switch or key on this PC.".into(),
            Radio::Off => "Wi-Fi is off.".into(),
            Radio::Starting => "The card is still waking up.".into(),
            Radio::On => match &s.wifi.join {
                Join::Idle if s.wifi.failed.is_some() => s.wifi.failed.as_ref().map(|f| f.words()).unwrap_or_default(),
                Join::Idle => "Not connected.".into(),
                Join::Trying { name, .. } => format!("Joining “{name}”…"),
                Join::Joined { name, .. } => match s.reach.words(&format!("“{name}”")) {
                    Some((title, text)) => format!("Connected to “{name}”. {title}: {text}"),
                    None => format!("Connected to “{name}”. Address: {}", s.wifi_address.as_deref().unwrap_or("none yet")),
                },
            },
        });
        for n in &s.wifi.spots {
            let lock = match n.lock {
                Lock::Open => "open",
                Lock::Private => "open, encrypted",
                Lock::Password => "password",
                Lock::Weak => "password, weak",
                Lock::Wep => "WEP, not supported",
                Lock::Work => "company login, not supported",
            };
            println!("  {}{}  {}  ({lock}{})", "▂▄▆█".chars().take(n.bars.into()).collect::<String>(), " ".repeat(4 - n.bars.min(4) as usize), n.name, if n.known { ", saved" } else { "" });
        }
        true
    });
    link.send(&ToSteward::Wifi(WifiAsk::Watch(false)));
}

fn join(mut link: Link, name: &str) {
    let id = hex(name.as_bytes());
    let mut asked = false;
    let mut hidden = false;
    watch(&mut link, 1, |s| {
        let spot = s.wifi.spots.iter().find(|n| n.id == id);
        asked = spot.is_none_or(|n| n.lock.asks() && !n.known);
        hidden = spot.is_none();
        true
    });
    let mut password = String::new();
    if asked {
        if std::io::stdin().is_terminal() {
            print!("Password (it will be visible; empty if there is none): ");
            let _ = std::io::stdout().flush();
        }
        let _ = std::io::stdin().lock().read_line(&mut password);
    }
    let password = Some(password.trim_end_matches('\n').to_string()).filter(|p| !p.is_empty()).map(Secret);
    link.send(&ToSteward::Wifi(WifiAsk::Join { id: id.clone(), password, hidden }));
    let (mut began, mut ok) = (false, false);
    watch(&mut link, 40, |s| match &s.wifi.join {
        _ if began && s.wifi.failed.as_ref().is_some_and(|f| f.id == id) => {
            println!("{}", s.wifi.failed.as_ref().unwrap().words());
            true
        }
        Join::Trying { .. } => {
            began = true;
            false
        }
        Join::Joined { id: i, .. } if *i == id => {
            println!("Connected to “{name}”.");
            ok = true;
            true
        }
        _ => false,
    });
    std::process::exit(!ok as i32);
}
