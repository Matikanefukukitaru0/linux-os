//! The apps that come with Candor.

use crate::{installed, packed, program};
use std::path::Path;

pub struct AppInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub icon: &'static str,
    pub color: u32,
    /// Other words people might type to find it.
    pub words: &'static str,
}

pub const APPS: &[AppInfo] = &[
    AppInfo { id: "files", name: "Files", about: "Your folders, disks and USB sticks", icon: "folder", color: 0xE0A02B, words: "explorer this pc computer documents downloads browse" },
    AppInfo { id: "browser", name: "Get Firefox", about: "A web browser, straight from the people who make it", icon: "globe", color: 0x3559C7, words: "internet web browser online website google chrome edge explorer www http" },
    AppInfo { id: "windows", name: "Windows programs", about: "What it takes to run them, and what is installed", icon: "app-window", color: 0x2B6CB8, words: "wine exe msi install uninstall remove programs features add microsoft setup" },
    AppInfo { id: "notepad", name: "Notepad", about: "Write things down. It keeps drafts by itself", icon: "notebook-pen", color: 0x2F7FC1, words: "text editor write note word" },
    AppInfo { id: "pictures", name: "Pictures", about: "Look at photos and images", icon: "image", color: 0x8A5BC7, words: "photo image viewer png jpg" },
    AppInfo { id: "music", name: "Music", about: "Play songs and recordings", icon: "music", color: 0xC2487B, words: "sound audio song player media mp3 flac wav listen" },
    AppInfo { id: "paint", name: "Paint", about: "Draw", icon: "brush", color: 0xD0577E, words: "draw picture mspaint sketch" },
    AppInfo { id: "calculator", name: "Calculator", about: "Sums, with the working shown", icon: "calculator", color: 0x3E8E7E, words: "math sum add calc" },
    AppInfo { id: "mines", name: "Minesweeper", about: "The classic", icon: "flag", color: 0x5E7A3A, words: "game play mine" },
    AppInfo { id: "taskmanager", name: "Task Manager", about: "What is running, and what it costs you", icon: "activity", color: 0x2B8A9E, words: "process performance end task cpu memory diary history" },
    AppInfo { id: "terminal", name: "Terminal", about: "Type commands", icon: "terminal", color: 0x3A4350, words: "command prompt cmd shell console powershell" },
    AppInfo { id: "settings", name: "Settings", about: "Keyboard, clock, appearance", icon: "settings", color: 0x667085, words: "control panel options keyboard layout time zone wallpaper dark update version screen monitor display resolution projector" },
    AppInfo { id: "install", name: "Install Candor", about: "Put Candor on this PC", icon: "disc-3", color: 0x3559C7, words: "setup installer disk" },
    AppInfo { id: "troublemaker", name: "Troublemaker", about: "Misbehaves on purpose, so you can see what Candor does", icon: "bomb", color: 0xC2452D, words: "demo test crash freeze hog stress" },
];

/// Runs whatever is not from Candor. It is not in the Start menu, as it has
/// nothing to show without a file.
const PROGRAM: AppInfo = AppInfo { id: "program", name: "Program", about: "", icon: "app-window", color: 0x2B8A9E, words: "" };

/// What all Windows programs share while they run. It has no window.
const WINE: AppInfo = AppInfo { id: "wine", name: "Windows support", about: "", icon: "app-window", color: 0x2B6CB8, words: "" };

pub fn find(id: &str) -> Option<&'static AppInfo> {
    APPS.iter().chain([&PROGRAM, &WINE]).find(|a| a.id == id)
}

/// The app that opens a file, judged by what is in it, then by its name.
pub fn for_file(path: &Path) -> &'static str {
    if program::identify(path).is_some() {
        return PROGRAM.id;
    }
    if packed::kind(path).is_some() {
        return "files";
    }
    let name = path.to_string_lossy();
    let ext = name.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" => "pictures",
        "mp3" | "flac" | "ogg" | "oga" | "wav" | "m4a" | "aac" | "aif" | "aiff" => "music",
        // what every browser shows, or plays
        "html" | "htm" | "xhtml" | "pdf" | "svg" | "webp" | "gif" | "avif" | "mp4" | "webm" | "opus" | "weba" => "browser",
        _ => "notepad",
    }
}

/// What to start, and with what, to open a file.
pub fn opener(path: &Path) -> (String, Vec<String>) {
    let what = path.to_string_lossy().into_owned();
    match for_file(path) {
        "browser" => web(&what),
        app => (app.into(), vec![what]),
    }
}

/// The same for a page on the internet. Without a browser, that is the app
/// that gets one.
pub fn web(what: &str) -> (String, Vec<String>) {
    match installed::browser() {
        Some(b) => (PROGRAM.id.into(), b.args(Some(what))),
        None => ("browser".into(), vec![what.into()]),
    }
}

pub fn search(query: &str) -> Vec<&'static AppInfo> {
    let q = query.trim().to_lowercase();
    let mut hits: Vec<(u8, &AppInfo)> = APPS
        .iter()
        .filter_map(|a| {
            let n = a.name.to_lowercase();
            let rank = if n.starts_with(&q) {
                0
            } else if n.contains(&q) {
                1
            } else if a.words.split(' ').any(|w| w.starts_with(&q)) {
                2
            } else {
                return None;
            };
            Some((rank, a))
        })
        .collect();
    hits.sort_by_key(|h| h.0);
    hits.into_iter().map(|h| h.1).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_words_find_things() {
        for (q, id) in [("cmd", "terminal"), ("expl", "files"), ("control", "settings"), ("task", "taskmanager"), ("note", "notepad")] {
            assert_eq!(super::search(q)[0].id, id, "{q}");
        }
    }
}
