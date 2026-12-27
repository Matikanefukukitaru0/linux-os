//! Getting a new version of Candor. Two processes do it, and the steward
//! starts one after the other:
//!
//! - `get` speaks with the internet. It runs as a user of its own that owns
//!   nothing but the folder where it collects what it fetched.
//! - `put` runs as root and never sees the network. It believes nothing of
//!   what lies in that folder until the signature and the checksums fit.
//!
//! Most of a new version is already on the disk: the old one. So both look at
//! a version as a row of blocks of 4096 bytes, and only those that are found
//! nowhere on this PC are fetched.

pub mod get;
mod parts;
pub mod put;

use candor_core::update::Step;
use std::io::Write;

/// Where `get` leaves things for `put`.
pub const FOLDER: &str = "/data/update/get";

fn say(s: &Step) {
    let mut o = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut o, s);
    let _ = o.write_all(b"\n");
    let _ = o.flush();
}

/// Everything else on this PC goes first.
fn step_back() {
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
        // the disk only when nobody else wants it
        libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
    }
}
