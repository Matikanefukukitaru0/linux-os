//! Screens: what each says about itself, what was chosen for it, and what
//! the desktop tells the others about all of them.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// How many dots, and how many pictures in a thousand seconds.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Mode {
    pub w: i32,
    pub h: i32,
    pub mhz: u32,
}

impl Mode {
    /// Pictures a second, as people write it. 59940 is sold as 60.
    pub fn hz(&self) -> u32 {
        (self.mhz + 500) / 1000
    }

    pub fn size(&self) -> String {
        format!("{} × {}", self.w, self.h)
    }
}

/// What a screen is used for, next to the main one.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum How {
    /// More room.
    #[default]
    Beside,
    /// The same picture as the main one, for an audience.
    Same,
    Off,
}

/// Where it stands, seen from the main one.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Above,
    Below,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Left, Side::Right, Side::Above, Side::Below];

    pub fn opposite(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
            Side::Above => Side::Below,
            Side::Below => Side::Above,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Side::Left => "Left",
            Side::Right => "Right",
            Side::Above => "Above",
            Side::Below => "Below",
        }
    }
}

/// What was chosen for one screen, which is remembered by its serial number.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Kept {
    pub how: How,
    /// None: nobody has said yet.
    pub side: Option<Side>,
    /// None: what the screen asks for.
    pub mode: Option<Mode>,
}

/// What is known about all screens that were ever connected.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Memory {
    /// The one with the taskbar, if it is there.
    pub main: Option<String>,
    pub known: BTreeMap<String, Kept>,
}

impl Memory {
    pub fn path() -> PathBuf {
        crate::settings::home().join(".config/candor/screens.json")
    }

    pub fn load() -> Memory {
        std::fs::read(Self::path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = crate::settings::write_atomically(&Self::path(), &serde_json::to_vec_pretty(self).unwrap_or_default());
    }

    pub fn of(&self, id: &str) -> Kept {
        self.known.get(id).cloned().unwrap_or_default()
    }

    pub fn change(&mut self, id: &str, f: impl FnOnce(&mut Kept)) {
        f(self.known.entry(id.into()).or_default());
    }
}

/// A screen as it is now.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Screen {
    /// The same whenever this screen is connected, wherever that is.
    pub id: String,
    pub name: String,
    /// Where it is plugged in, such as "HDMI".
    pub port: String,
    /// Part of a laptop.
    pub built_in: bool,
    /// It has the taskbar.
    pub main: bool,
    pub how: How,
    /// None while it is dark.
    pub mode: Option<Mode>,
    /// Where its corner is on the whole desktop.
    pub at: (i32, i32),
    /// Something to know about it, such as why it shows less than it could.
    pub remark: Option<String>,
}

/// What a screen says about itself (EDID).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct About {
    pub id: String,
    pub name: String,
    /// What it shows best.
    pub best: Option<Mode>,
}

/// The companies whose letters are not known to everybody.
const MAKERS: [(&str, &str); 42] = [
    ("ACI", "ASUS"), ("ACR", "Acer"), ("AOC", "AOC"), ("APP", "Apple"), ("AUO", "AU Optronics"), ("AUS", "ASUS"), ("BNQ", "BenQ"), ("BOE", "BOE"),
    ("CMN", "Innolux"), ("CMO", "Chi Mei"), ("DEL", "Dell"), ("ENC", "EIZO"), ("EPI", "Envision"), ("FUS", "Fujitsu"), ("GBT", "Gigabyte"), ("GSM", "LG"),
    ("HPN", "HP"), ("HSD", "Hannspree"), ("HSP", "Hannspree"), ("HWP", "HP"), ("IVM", "iiyama"), ("IVO", "InfoVision"), ("LEN", "Lenovo"), ("LGD", "LG"),
    ("LPL", "LG"), ("MED", "Medion"), ("MEI", "Panasonic"), ("MSI", "MSI"), ("NEC", "NEC"), ("OPT", "Optoma"), ("PHL", "Philips"), ("PNS", "Panasonic"),
    ("RHT", "QEMU"), ("SAM", "Samsung"), ("SDC", "Samsung"), ("SEC", "Samsung"), ("SEK", "Seiki"), ("SHP", "Sharp"), ("SNY", "Sony"), ("TSB", "Toshiba"),
    ("VSC", "ViewSonic"), ("XMI", "Xiaomi"),
];

impl About {
    pub fn read(b: &[u8]) -> Option<About> {
        if b.len() < 128 || b[..8] != [0, 255, 255, 255, 255, 255, 255, 0] {
            return None;
        }
        let m = u16::from_be_bytes([b[8], b[9]]);
        let maker: String = [m >> 10, m >> 5, m].iter().map(|l| (b'@' + (l & 31) as u8) as char).collect();
        let model = u16::from_le_bytes([b[10], b[11]]);
        let mut serial = u32::from_le_bytes([b[12], b[13], b[14], b[15]]).to_string();
        let mut name = String::new();
        let mut best = None;
        for (i, d) in b[54..126].chunks_exact(18).enumerate() {
            let text = || String::from_utf8_lossy(&d[5..]).split('\n').next().unwrap_or("").trim().to_string();
            match d[..4] {
                [0, 0, 0, 0xfc] => name = text(),
                [0, 0, 0, 0xff] => serial = text(),
                [0, 0, ..] => {}
                _ if i == 0 => {
                    let two = |lo: usize, hi: usize, shift: u8| d[lo] as u32 | ((d[hi] >> shift & 15) as u32) << 8;
                    let (w, wide) = (two(2, 4, 4), two(3, 4, 0));
                    let (h, high) = (two(5, 7, 4), two(6, 7, 0));
                    let clock = u16::from_le_bytes([d[0], d[1]]) as u64 * 10_000;
                    let all = (w + wide) as u64 * (h + high) as u64;
                    if w > 0 && h > 0 && all > 0 {
                        best = Some(Mode { w: w as i32, h: h as i32, mhz: (clock * 1000 / all) as u32 });
                    }
                }
                _ => {}
            }
        }
        let company = MAKERS.iter().find(|m| m.0 == maker).map_or(maker.as_str(), |m| m.1);
        let name = match name {
            n if n.is_empty() => format!("{company} screen"),
            n if n.to_lowercase().starts_with(&company.to_lowercase()) => format!("{company}{}", &n[company.len()..]),
            n => format!("{company} {n}"),
        };
        Some(About { id: format!("{maker}-{model:04x}-{serial}"), name, best })
    }
}

/// How a connector is called on the outside of a PC, and whether it is inside.
pub fn port(kernel: &str) -> (&'static str, bool) {
    let kind = kernel.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('-');
    match kind {
        "eDP" | "LVDS" | "DSI" | "DPI" => ("built in", true),
        "HDMI-A" | "HDMI-B" => ("HDMI", false),
        "DP" => ("DisplayPort", false),
        "DVI-I" | "DVI-D" | "DVI-A" => ("DVI", false),
        "VGA" => ("VGA", false),
        "USB" => ("USB", false),
        "Virtual" => ("virtual", false),
        _ => ("TV", false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up Dell, with 1920 × 1200 at 60 pictures a second.
    fn dell() -> Vec<u8> {
        let mut b = vec![0u8; 128];
        b[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        b[8..10].copy_from_slice(&((4u16 << 10) | (5 << 5) | 12).to_be_bytes());
        b[10..12].copy_from_slice(&0xa07au16.to_le_bytes());
        // 154 MHz, 1920 + 160, 1200 + 35
        b[54..62].copy_from_slice(&[0x28, 0x3c, 0x80, 0xa0, 0x70, 0xb0, 0x23, 0x40]);
        b[72..90].copy_from_slice(b"\0\0\0\xff\0YMYH12345\n   ");
        b[90..108].copy_from_slice(b"\0\0\0\xfc\0DELL U2412M\n ");
        b
    }

    #[test]
    fn screens_say_who_they_are() {
        let a = About::read(&dell()).unwrap();
        assert_eq!((a.id.as_str(), a.name.as_str()), ("DEL-a07a-YMYH12345", "Dell U2412M"));
        let m = a.best.unwrap();
        assert_eq!((m.w, m.h, m.hz()), (1920, 1200, 60));
        assert!(About::read(&[0; 128]).is_none());
        assert!(About::read(&dell()[..100]).is_none());
    }

    #[test]
    fn ports_have_the_names_that_people_use() {
        assert_eq!(port("HDMI-A-1"), ("HDMI", false));
        assert_eq!(port("eDP-1"), ("built in", true));
        assert_eq!(port("DP-12"), ("DisplayPort", false));
        assert_eq!(port("Virtual-2"), ("virtual", false));
    }
}
