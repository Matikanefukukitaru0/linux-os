//! New versions from the terminal:
//!
//! ```text
//! update            which version this is, and whether there is a newer one
//! update now        look for one, and fetch it
//! update back       return to the version before, at the next start
//! update stay       or rather not
//! ```

use candor_core::proto::{FromSteward, Link, ToSteward};
use candor_core::update::{Ask, Stage, Updates};
use candor_core::words;
use std::io::{IsTerminal, Write};
use std::time::Duration;

pub fn run(args: &[String]) {
    let words: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let Ok(mut link) = Link::connect() else { fail("The steward does not answer.") };
    link.send(&ToSteward::Watch);
    let u = next(&mut link);
    match words[..] {
        [] => show(&u),
        ["now"] => now(link, u),
        ["back"] => {
            if u.cannot.is_some() || u.other.is_none() {
                fail("There is no other version on this PC to go back to.");
            }
            link.send(&ToSteward::Update(Ask::Back));
            settled(&mut link, |s| matches!(s, Stage::GoingBack { .. }));
        }
        ["stay"] => {
            link.send(&ToSteward::Update(Ask::Stay));
            settled(&mut link, |s| !matches!(s, Stage::GoingBack { .. }));
        }
        _ => {
            eprintln!("update | update now | update back | update stay");
            std::process::exit(2)
        }
    }
}

fn fail(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}

fn next(link: &mut Link) -> Updates {
    while !link.closed {
        for m in link.receive::<FromSteward>() {
            if let FromSteward::State(s) = m {
                return s.updates;
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    fail("The steward does not answer.")
}

fn settled(link: &mut Link, is: impl Fn(&Stage) -> bool) {
    for _ in 0..20 {
        let u = next(link);
        if is(&u.stage) {
            return println!("{}", u.words());
        }
        if let Some(t) = u.trouble {
            fail(&t);
        }
    }
    fail("That is not possible at the moment. “update” says how things stand.")
}

fn show(u: &Updates) {
    println!("Candor {}. {}", u.now.name, u.words());
    if let Some(t) = &u.trouble {
        println!("{t}");
    }
    for c in &u.compared {
        println!("{}: {}, and {} with the version before", c.what, c.now, c.before);
    }
    if let (Some(v), true) = (&u.other, matches!(u.stage, Stage::Nothing | Stage::Found { .. })) {
        println!("Candor {} is still on this PC. “update back” returns to it.", v.name);
    }
}

fn now(mut link: Link, mut u: Updates) {
    if u.cannot.is_some() || matches!(u.stage, Stage::Ready { .. }) {
        return println!("{}", u.words());
    }
    if !matches!(u.stage, Stage::Found { .. }) {
        link.send(&ToSteward::Update(Ask::Look));
        // what is on its way already was said before the question
        let before = u.clone();
        for _ in 0..4 {
            u = next(&mut link);
            if u != before {
                break;
            }
        }
    }
    let mut asked = false;
    let live = std::io::stdout().is_terminal();
    loop {
        let (say, going) = match &u.stage {
            Stage::Found { .. } if !asked => {
                asked = true;
                link.send(&ToSteward::Update(Ask::Fetch));
                (String::new(), true)
            }
            Stage::Found { .. } | Stage::Looking => (String::new(), true),
            Stage::Fetching { version, done, of, .. } => (format!("Candor {}: {} of {}", version.name, words::size(*done), words::size(*of)), true),
            Stage::Writing { version, done } => (format!("Candor {}: putting it in place, {:.0} %", version.name, done * 100.0), true),
            _ => (String::new(), false),
        };
        if live && !say.is_empty() {
            print!("\r\x1b[K{say}");
            let _ = std::io::stdout().flush();
        }
        if !going {
            if live {
                print!("\r\x1b[K");
            }
            match u.trouble {
                Some(t) => fail(&t),
                None => return println!("{}", u.words()),
            }
        }
        u = next(&mut link);
    }
}
