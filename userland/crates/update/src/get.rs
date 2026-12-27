//! The part that speaks with the internet.

use crate::parts::{check, fill, missing, sha256, sum, table, Have, Item, Release, Run, Sum, BLOCK};
use crate::{say, FOLDER};
use candor_apps::fetch::{Fault, Flow, Web};
use candor_core::update::{place, Source, Step, Version, ABOUT, FILES};
use std::cell::Cell;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const WHO: &str = "Candor's server";

/// `look`: is there a newer one, and how much of it is missing here?
/// `fetch`: that, and get it. What else is given are versions not to touch.
pub fn run(args: &[String]) {
    crate::step_back();
    let fetch = args.first().is_some_and(|a| a == "fetch");
    let end = match work(fetch, &args[1.min(args.len())..]) {
        Ok(()) => Step::End { error: None, clock: false },
        Err(f) => Step::End { error: Some(f.plain(WHO)), clock: f == Fault::Clock },
    };
    say(&end);
}

fn work(fetch: bool, refused: &[String]) -> Result<(), Fault> {
    let here = |e: std::io::Error| Fault::Said(format!("There is no room for a new version, or the disk does not answer: {e}."));
    let source = Source::read();
    let now = Version::read(ABOUT).unwrap_or_default();
    let web = Web::new()?;
    let text = web.bytes(&source.newest, 1 << 20)?;
    let r = check(&text, &source.keys).map_err(Fault::Said)?;
    if !r.version.newer_than(&now.name) || refused.contains(&r.version.name) {
        return Ok(());
    }
    say(&Step::Newest(r.version.clone()));

    // what was fetched for this version already stays; for another, it goes
    let dir = Path::new(FOLDER);
    let at = |n: &str| dir.join(n);
    if std::fs::read(at("release")).ok().as_deref() != Some(&text) {
        for n in ["release", "blocks", "new"] {
            let _ = std::fs::remove_file(at(n));
        }
    }
    let address = |f: &str| source.files.replace("{version}", &r.version.name).replace("{file}", f);
    let sums = match std::fs::read(at("blocks")).ok().filter(|b| sha256(b) == r.blocks.sha256) {
        Some(b) => b,
        None => {
            let b = web.bytes(&address("blocks"), r.blocks.size + 1)?;
            if b.len() as u64 != r.blocks.size || sha256(&b) != r.blocks.sha256 {
                return Err(Fault::Said("What arrived is not what was signed. Candor tries again later.".into()));
            }
            keep(&at("blocks"), &b).map_err(here)?;
            b
        }
    };
    keep(&at("release"), &text).map_err(here)?;
    let sums = table(&sums);

    let mut have = Have::default();
    if let Some(p) = place(&std::fs::read_to_string("/proc/cmdline").unwrap_or_default()) {
        FILES.iter().filter_map(|n| File::open(format!("{}/{n}", p.folder())).ok()).for_each(|f| have.add(f));
    }
    let mut new = File::options().read(true).append(true).create(true).open(at("new")).map_err(here)?;
    // the last block may have been on its way when the power went
    let whole = new.metadata().map_err(here)?.len() / BLOCK as u64 * BLOCK as u64;
    new.set_len(whole).map_err(here)?;
    have.add(File::open(at("new")).map_err(here)?);

    let runs = missing(&r.files, &sums, |s| have.has(s));
    let of: u64 = runs.iter().map(|x| length(&r.files[x.file], x)).sum();
    say(&Step::Size(of));
    if !fetch {
        return Ok(());
    }
    collect(&web, &r, &sums, &runs, of, &address, &mut new)?;
    new.sync_all().map_err(here)
}

fn length(f: &Item, r: &Run) -> u64 {
    f.size.min((r.to * BLOCK) as u64) - (r.from * BLOCK) as u64
}

fn collect(web: &Web, r: &Release, sums: &[Sum], runs: &[Run], of: u64, address: &dyn Fn(&str) -> String, to: &mut File) -> Result<(), Fault> {
    let stop = AtomicBool::new(false);
    let before = Cell::new(0u64);
    let told = Cell::new(Instant::now() - Duration::from_secs(9));
    for x in runs {
        let f = &r.files[x.file];
        let first: usize = r.files[..x.file].iter().map(Item::blocks).sum();
        let start = (x.from * BLOCK) as u64;
        let tell = |w: Flow| match w {
            Flow::Waiting => say(&Step::Waiting),
            Flow::Arrived { bytes, .. } if told.get().elapsed() > Duration::from_millis(400) => {
                told.set(Instant::now());
                say(&Step::Got { done: before.get() + bytes - start, of });
            }
            _ => {}
        };
        let mut s = web.part(&address(&f.name), start, start + length(f, x), &stop, &tell)?;
        let mut b = vec![0; BLOCK];
        for n in x.from..x.to {
            let got = fill(&mut s, &mut b).map_err(|e| Fault::Said(e.to_string()))?;
            b[got..].fill(0);
            if sum(&b) != sums[first + n] {
                return Err(Fault::Said("What arrived is not what was signed. Candor tries again later.".into()));
            }
            to.write_all(&b).map_err(|e| Fault::Said(format!("There is no room for the new version, or the disk does not answer: {e}.")))?;
        }
        before.set(before.get() + length(f, x));
    }
    say(&Step::Got { done: of, of });
    Ok(())
}

fn keep(p: &PathBuf, b: &[u8]) -> std::io::Result<()> {
    let mut f = File::create(p)?;
    f.write_all(b)?;
    f.sync_all()
}
