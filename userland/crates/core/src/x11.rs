//! Where older programs, which speak X11, find an X server.
//!
//! Every app that may need one has a number of its own, and gets a server of
//! its own under that number: started when it first asks for one, gone when it
//! no longer needs it.

use std::path::PathBuf;

/// The server itself.
pub const SERVER: &str = "/bin/Xwayland";
/// Where programs look for servers, by number.
pub const PLACES: &str = "/tmp/.X11-unix";

/// The number that goes with an app that runs, such as "program-5".
pub fn number(app: &str) -> Option<u32> {
    app.rsplit_once('-')?.1.parse().ok()
}

pub fn place(number: u32) -> PathBuf {
    format!("{PLACES}/X{number}").into()
}

/// Where the desktop takes on new servers. They connect twice: for their
/// windows to be managed (`WINDOWS`), and for what is in them (`PICTURES`).
/// The first is answered with whether the graphics chip can be used.
pub fn door() -> PathBuf {
    PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user".into())).join("candor-x11")
}

pub const WINDOWS: u8 = b'w';
pub const PICTURES: u8 = b'p';
