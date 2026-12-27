//! What the user chose, in one readable file in their home folder.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Keyboard layouts; Win+Space moves to the next one.
    pub layouts: Vec<String>,
    pub zone: String,
    pub clock_24h: bool,
    pub dark: bool,
    pub wallpaper: String,
    /// Pause apps nobody is using when memory runs short.
    pub nap: bool,
    /// Give the window in use more of the processor.
    pub focus_boost: bool,
    pub natural_scroll: bool,
    pub tap_to_click: bool,
    /// Pointer speed, 1.0 is normal.
    pub pointer_speed: f32,
    pub welcomed: bool,
    /// Fetch new versions of Candor without being asked.
    pub updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            layouts: vec!["us".into()],
            zone: "Etc/UTC".into(),
            clock_24h: true,
            dark: false,
            wallpaper: "dusk".into(),
            nap: true,
            focus_boost: true,
            natural_scroll: false,
            tap_to_click: true,
            pointer_speed: 1.0,
            welcomed: false,
            updates: true,
        }
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/home/you".into())
}

impl Settings {
    pub fn path() -> PathBuf {
        home().join(".config/candor/settings.json")
    }

    /// A missing or damaged file gives the defaults, never an error.
    pub fn load() -> Settings {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &std::path::Path) -> Settings {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_atomically(&Self::path(), &serde_json::to_vec_pretty(self)?)
    }
}

/// Replace a file so that a power cut leaves either the old or the new version.
pub fn write_atomically(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.part", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let done = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_files_still_load() {
        let s: Settings = serde_json::from_str(r#"{"dark":true,"something_new":1}"#).unwrap();
        assert!(s.dark);
        assert_eq!(s.layouts, vec!["us"]);
    }
}
