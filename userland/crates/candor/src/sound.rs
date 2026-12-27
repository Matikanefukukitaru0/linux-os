//! Sound from the terminal:
//!
//! ```text
//! sound                   how things are, and why you hear what you hear
//! sound 40 | +5 | -5 | mute | unmute | test
//! sound use NAME          play there, or listen there
//! sound PROGRAM 40 | mute | unmute | listen | deaf
//! sound noises            what was that noise?
//! ```

use candor_core::proto::{FromSteward, Link, ToSteward};
use candor_core::sound::*;
use candor_core::{clock, words};
use std::time::{Duration, Instant};

pub fn run(args: &[String]) {
    let words: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let Ok(mut link) = Link::connect() else { fail("The steward does not answer.") };
    let s = look(&mut link);
    let ask = match words[..] {
        [] => return show(&s),
        ["noises"] => return noises(&s),
        ["mute"] => Ask::Mute(true),
        ["unmute"] => Ask::Mute(false),
        ["test"] => Ask::Test,
        ["use", _, ..] => {
            let name = words[1..].join(" ").to_lowercase();
            // a headset is there twice, and whoever names it again means its microphone
            let named = || s.outputs.iter().chain(&s.inputs).filter(|p| p.name.to_lowercase().starts_with(&name));
            let port = named().find(|p| !p.used).or(named().next());
            Ask::Use(port.unwrap_or_else(|| fail("There is no such place. `sound` lists them.")).key.clone())
        }
        [v] if v.starts_with(['+', '-']) => Ask::Nudge(v.parse().unwrap_or_else(|_| usage())),
        [v] => Ask::Volume(number(v)),
        [.., what] => {
            let name = words[..words.len() - 1].join(" ").to_lowercase();
            let key = s.playing.iter().map(|p| (&p.name, &p.key)).chain(s.listening.iter().map(|l| (&l.name, &l.key))).chain(s.noises.iter().map(|n| (&n.name, &n.key)));
            let key = key.into_iter().find(|k| k.0.to_lowercase().starts_with(&name)).unwrap_or_else(|| fail("No program of that name has made a sound.")).1.clone();
            match what {
                "mute" => Ask::ProgramMute(key, true),
                "unmute" => Ask::ProgramMute(key, false),
                "listen" => Ask::Listen(key, true),
                "deaf" => Ask::Listen(key, false),
                v => Ask::ProgramVolume(key, number(v)),
            }
        }
    };
    link.send(&ToSteward::Sound(ask));
}

fn fail(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}

fn usage() -> ! {
    fail("sound | sound 40 | sound +5 | sound mute | sound unmute | sound test | sound use NAME | sound noises\nsound PROGRAM 40 | mute | unmute | listen | deaf")
}

fn number(v: &str) -> u8 {
    v.trim_end_matches('%').parse().ok().filter(|v| *v <= 100).unwrap_or_else(|| usage())
}

fn look(link: &mut Link) -> Sound {
    link.send(&ToSteward::Watch);
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end && !link.closed {
        for m in link.receive::<FromSteward>() {
            if let FromSteward::State(s) = m {
                return s.sound;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    fail("The steward does not answer.")
}

fn show(s: &Sound) {
    println!("{}", s.answer().text);
    for p in &s.playing {
        println!("\n{}, from there to your ear:", p.name);
        s.chain(p).iter().for_each(|l| println!("  {} {}", if l.ok { "✓" } else { "✗" }, l.text));
    }
    let list = |title: &str, ports: &[Port], volume: u8, muted: bool| {
        if !ports.is_empty() {
            println!("\n{title}, at {volume}{}:", if muted { ", muted" } else { "" });
        }
        for p in ports {
            let state = p.problem.clone().unwrap_or(match p.plugged {
                Some(true) => "connected".into(),
                Some(false) => "nothing plugged in".into(),
                None => "cannot tell whether something is plugged in".into(),
            });
            println!("  {} {} ({state})", if p.used { "●" } else { "○" }, p.name);
        }
    };
    list("Sound comes out of", &s.outputs, s.volume, s.muted);
    list("Microphones", &s.inputs, s.mic_volume, s.mic_muted);
    for l in &s.listening {
        println!("\n{} {}", l.name, match l.allowed {
            Some(true) => "is listening through the microphone.",
            Some(false) => "would like to listen, and hears silence.",
            None => "would like to listen, and hears silence until you decide.",
        });
    }
}

fn noises(s: &Sound) {
    if s.noises.is_empty() {
        println!("Nothing has made a sound since the PC was switched on.");
    }
    for n in &s.noises {
        let title = n.title.as_ref().map_or(String::new(), |t| format!(" “{t}”"));
        let length = n.lasted.map_or("still going on".into(), |l| format!("for {}", words::duration(l as f64)));
        println!("{:>16}  {}{title}, {length}{}", words::ago((clock::now() - n.began) as f64), n.name, if n.unheard { ", turned down so that nobody heard it" } else { "" });
    }
}
