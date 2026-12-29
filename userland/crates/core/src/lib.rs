//! What every part of Candor shares: the language the pieces speak to each
//! other (`proto`), the reasoning that turns measurements into sentences
//! (`why`), and small things such as keyboards, clocks and settings.

pub mod apps;
pub mod bluetooth;
pub mod calc;
pub mod clock;
pub mod dbus;
pub mod files;
pub mod graphics;
pub mod keys;
pub mod installed;
pub mod net;
pub mod packed;
pub mod program;
pub mod proto;
pub mod pulse;
pub mod sbc;
pub mod screens;
pub mod settings;
pub mod sound;
pub mod update;
pub mod why;
pub mod windows;
pub mod words;
pub mod x11;
