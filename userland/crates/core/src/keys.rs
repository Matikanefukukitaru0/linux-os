//! Keyboards. A layout is a small table from key to characters; from it come
//! both what Candor's own programs need and the XKB keymap that any other
//! Wayland program expects to be handed.

use std::collections::HashMap;
use unicode_normalization::char::compose;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// The key's plain character, in lower case, for shortcuts.
    Char(char),
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    F(u8),
    Print,
    Menu,
    Super,
    Alt,
    Ctrl,
    Shift,
    Other(u16),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
    pub altgr: bool,
    pub caps: bool,
}

impl Mods {
    pub fn none(&self) -> bool {
        !(self.shift || self.ctrl || self.alt || self.logo)
    }
    pub fn only_ctrl(&self) -> bool {
        self.ctrl && !(self.shift || self.alt || self.logo)
    }
    /// The bits XKB keymaps made by `to_xkb` use.
    pub fn to_mask(self) -> (u32, u32) {
        let held = self.shift as u32 | (self.ctrl as u32) << 2 | (self.alt as u32) << 3 | (self.logo as u32) << 6
            | (self.altgr as u32) << 7;
        (held, (self.caps as u32) << 1)
    }
    pub fn from_mask(held: u32, locked: u32) -> Mods {
        let m = held | locked;
        Mods {
            shift: m & 1 != 0,
            caps: m & 2 != 0,
            ctrl: m & 4 != 0,
            alt: m & 8 != 0,
            logo: m & 64 != 0,
            altgr: m & 128 != 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyPress {
    pub code: u16,
    pub key: Key,
    /// What it types, if anything.
    pub text: Option<String>,
    pub mods: Mods,
    pub repeat: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sym {
    None,
    Char(char),
    /// Dead key, as the combining character it adds.
    Dead(char),
}

pub struct Layout {
    pub name: String,
    keys: HashMap<u16, [Sym; 4]>,
}

macro_rules! layouts {
    ($($n:literal)*) => { &[$(($n, include_str!(concat!("../../../assets/keymaps/", $n, ".map")))),*] };
}
static MAPS: &[(&str, &str)] = layouts!("us" "us-intl" "gb" "de" "fr" "es" "latam" "it" "pt" "br" "nl" "be" "ch" "se" "no" "dk" "fi" "pl" "cz" "sk" "hu" "ro" "hr" "tr" "gr" "ru" "ua" "bg" "jp" "dvorak" "colemak");

/// (id, title in its own language)
pub fn layouts() -> impl Iterator<Item = (&'static str, &'static str)> {
    include_str!("../../../assets/keymaps/index.tsv").lines().filter_map(|l| l.split_once('\t'))
}

const DEAD: &[(char, &str)] = &[
    ('\u{300}', "grave"), ('\u{301}', "acute"), ('\u{302}', "circumflex"), ('\u{303}', "tilde"),
    ('\u{304}', "macron"), ('\u{306}', "breve"), ('\u{307}', "abovedot"), ('\u{308}', "diaeresis"),
    ('\u{309}', "hook"), ('\u{30a}', "abovering"), ('\u{30b}', "doubleacute"), ('\u{30c}', "caron"),
    ('\u{31b}', "horn"), ('\u{323}', "belowdot"), ('\u{327}', "cedilla"), ('\u{328}', "ogonek"),
    ('\u{338}', "stroke"),
];

/// Keys that are the same on every layout: evdev code, our name, XKB's name.
const FIXED: &[(u16, Key, &str)] = &[
    (1, Key::Escape, "Escape"), (14, Key::Backspace, "BackSpace"), (15, Key::Tab, "Tab"), (28, Key::Enter, "Return"),
    (29, Key::Ctrl, "Control_L"), (42, Key::Shift, "Shift_L"), (54, Key::Shift, "Shift_R"), (56, Key::Alt, "Alt_L"),
    (58, Key::Other(58), "Caps_Lock"), (97, Key::Ctrl, "Control_R"), (125, Key::Super, "Super_L"),
    (126, Key::Super, "Super_R"), (127, Key::Menu, "Menu"),
    (59, Key::F(1), "F1"), (60, Key::F(2), "F2"), (61, Key::F(3), "F3"), (62, Key::F(4), "F4"), (63, Key::F(5), "F5"),
    (64, Key::F(6), "F6"), (65, Key::F(7), "F7"), (66, Key::F(8), "F8"), (67, Key::F(9), "F9"), (68, Key::F(10), "F10"),
    (87, Key::F(11), "F11"), (88, Key::F(12), "F12"),
    (99, Key::Print, "Print"), (102, Key::Home, "Home"), (103, Key::Up, "Up"), (104, Key::PageUp, "Prior"),
    (105, Key::Left, "Left"), (106, Key::Right, "Right"), (107, Key::End, "End"), (108, Key::Down, "Down"),
    (109, Key::PageDown, "Next"), (110, Key::Insert, "Insert"), (111, Key::Delete, "Delete"),
    (96, Key::Enter, "KP_Enter"),
    (113, Key::Other(113), "XF86AudioMute"), (114, Key::Other(114), "XF86AudioLowerVolume"),
    (115, Key::Other(115), "XF86AudioRaiseVolume"), (224, Key::Other(224), "XF86MonBrightnessDown"),
    (225, Key::Other(225), "XF86MonBrightnessUp"), (116, Key::Other(116), "XF86PowerOff"),
];

const KEYPAD: &[(u16, char, &str)] = &[
    (71, '7', "KP_7"), (72, '8', "KP_8"), (73, '9', "KP_9"), (74, '-', "KP_Subtract"), (75, '4', "KP_4"),
    (76, '5', "KP_5"), (77, '6', "KP_6"), (78, '+', "KP_Add"), (79, '1', "KP_1"), (80, '2', "KP_2"), (81, '3', "KP_3"),
    (82, '0', "KP_0"), (83, '.', "KP_Decimal"), (98, '/', "KP_Divide"), (55, '*', "KP_Multiply"),
];

impl Layout {
    /// Unknown names give the US layout.
    pub fn load(name: &str) -> Layout {
        let (name, text) = MAPS.iter().find(|m| m.0 == name).unwrap_or(&MAPS[0]);
        let sym = |s: &str| {
            let (dead, hex) = match s.strip_prefix('d') {
                // "d" alone starts a dead key only when more digits than one follow it as a combining mark
                Some(h) if u32::from_str_radix(h, 16).is_ok_and(|v| (0x300..0x370).contains(&v)) => (true, h),
                _ => (false, s),
            };
            match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                Some(c) if dead => Sym::Dead(c),
                Some(c) => Sym::Char(c),
                None => Sym::None,
            }
        };
        let keys = text
            .lines()
            .filter_map(|l| {
                let mut p = l.split(' ');
                let code = p.next()?.parse().ok()?;
                let mut v = [Sym::None; 4];
                for (d, s) in v.iter_mut().zip(p) {
                    *d = sym(s);
                }
                Some((code, v))
            })
            .collect();
        Layout { name: name.to_string(), keys }
    }

    pub fn has_altgr(&self) -> bool {
        self.keys.values().any(|k| k[2] != Sym::None || k[3] != Sym::None)
    }

    fn sym(&self, code: u16, m: Mods) -> Sym {
        let Some(k) = self.keys.get(&code) else { return Sym::None };
        let letter = matches!((k[0], k[1]), (Sym::Char(a), Sym::Char(b)) if a != b && a.is_alphabetic() && b.is_alphabetic());
        let shift = m.shift ^ (m.caps && letter);
        let i = shift as usize + if m.altgr { 2 } else { 0 };
        k[i]
    }

    /// The name of a key for shortcuts, whatever modifiers are held.
    pub fn key(&self, code: u16) -> Key {
        if let Some(f) = FIXED.iter().find(|f| f.0 == code) {
            return f.1;
        }
        if code == 100 {
            return if self.has_altgr() { Key::Other(100) } else { Key::Alt };
        }
        if let Some(k) = KEYPAD.iter().find(|k| k.0 == code) {
            return Key::Char(k.1);
        }
        let own = self.keys.get(&code).map(|k| k[0]);
        match own {
            Some(Sym::Char(c)) if c.is_ascii() => Key::Char(c.to_ascii_lowercase()),
            // Ctrl+C has to work on a Russian keyboard too: fall back to what a US one has there
            Some(_) if self.name != "us" => Layout::load("us").key(code),
            _ => Key::Other(code),
        }
    }

    /// An XKB keymap with the same contents, for other programs.
    pub fn to_xkb(&self) -> String {
        let name = |s: Sym| match s {
            Sym::None => "NoSymbol".to_string(),
            Sym::Char(c) => format!("U{:04X}", c as u32),
            Sym::Dead(c) => {
                format!("dead_{}", DEAD.iter().find(|d| d.0 == c).map_or("acute", |d| d.1))
            }
        };
        let mut codes: Vec<u16> = self.keys.keys().copied().collect();
        codes.extend(FIXED.iter().map(|f| f.0));
        codes.extend(KEYPAD.iter().map(|k| k.0));
        codes.push(100);
        codes.sort();
        codes.dedup();
        let mut o = format!("// candor:{}\nxkb_keymap {{\nxkb_keycodes \"candor\" {{\nminimum = 8;\nmaximum = 255;\n", self.name);
        for c in &codes {
            o += &format!("<K{c}> = {};\n", c + 8);
        }
        o += "indicator 1 = \"Caps Lock\";\n};\n";
        o += r#"xkb_types "candor" {
virtual_modifiers LevelThree,Alt,Super;
type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; };
type "TWO_LEVEL" { modifiers = Shift; map[Shift] = Level2; level_name[Level1] = "Base"; level_name[Level2] = "Shift"; };
type "ALPHABETIC" { modifiers = Shift+Lock; map[Shift] = Level2; map[Lock] = Level2; level_name[Level1] = "Base"; level_name[Level2] = "Caps"; };
type "FOUR_LEVEL" { modifiers = Shift+LevelThree; map[Shift] = Level2; map[LevelThree] = Level3; map[Shift+LevelThree] = Level4;
 level_name[Level1] = "Base"; level_name[Level2] = "Shift"; level_name[Level3] = "Alt Base"; level_name[Level4] = "Shift Alt"; };
type "FOUR_LEVEL_ALPHABETIC" { modifiers = Shift+Lock+LevelThree; map[Shift] = Level2; map[Lock] = Level2; map[LevelThree] = Level3;
 map[Shift+LevelThree] = Level4; map[Lock+LevelThree] = Level4; map[Shift+Lock+LevelThree] = Level3;
 level_name[Level1] = "Base"; level_name[Level2] = "Shift"; level_name[Level3] = "Alt Base"; level_name[Level4] = "Shift Alt"; };
};
xkb_compatibility "candor" {
virtual_modifiers LevelThree,Alt,Super;
interpret Shift_L+AnyOf(all) { action = SetMods(modifiers=Shift,clearLocks); };
interpret Shift_R+AnyOf(all) { action = SetMods(modifiers=Shift,clearLocks); };
interpret Control_L+AnyOf(all) { action = SetMods(modifiers=Control,clearLocks); };
interpret Control_R+AnyOf(all) { action = SetMods(modifiers=Control,clearLocks); };
interpret Caps_Lock+AnyOf(all) { action = LockMods(modifiers=Lock); };
interpret Alt_L+AnyOf(all) { virtualModifier = Alt; action = SetMods(modifiers=Alt,clearLocks); };
interpret Alt_R+AnyOf(all) { virtualModifier = Alt; action = SetMods(modifiers=Alt,clearLocks); };
interpret Super_L+AnyOf(all) { virtualModifier = Super; action = SetMods(modifiers=Super,clearLocks); };
interpret Super_R+AnyOf(all) { virtualModifier = Super; action = SetMods(modifiers=Super,clearLocks); };
interpret ISO_Level3_Shift+AnyOf(all) { virtualModifier = LevelThree; action = SetMods(modifiers=LevelThree,clearLocks); };
indicator "Caps Lock" { whichModState = Locked; modifiers = Lock; };
};
"#;
        o += "xkb_symbols \"candor\" {\n";
        for (c, k) in &{
            let mut v: Vec<_> = self.keys.iter().collect();
            v.sort_by_key(|x| x.0);
            v
        } {
            let alpha = matches!((k[0], k[1]), (Sym::Char(a), Sym::Char(b)) if a != b && a.is_alphabetic() && b.is_alphabetic());
            let four = k[2] != Sym::None || k[3] != Sym::None;
            let ty = match (four, alpha) {
                (true, true) => "FOUR_LEVEL_ALPHABETIC",
                (true, false) => "FOUR_LEVEL",
                (false, true) => "ALPHABETIC",
                (false, false) => "TWO_LEVEL",
            };
            let n = if four { 4 } else { 2 };
            let list: Vec<String> = k[..n].iter().map(|s| name(*s)).collect();
            o += &format!("key <K{c}> {{ type = \"{ty}\", symbols[Group1] = [ {} ] }};\n", list.join(", "));
        }
        for f in FIXED {
            o += &format!("key <K{}> {{ [ {} ] }};\n", f.0, f.2);
        }
        for k in KEYPAD {
            o += &format!("key <K{}> {{ [ {} ] }};\n", k.0, k.2);
        }
        let altgr = self.has_altgr();
        o += &format!("key <K100> {{ [ {} ] }};\n", if altgr { "ISO_Level3_Shift" } else { "Alt_R" });
        o += "modifier_map Shift { <K42>, <K54> };\nmodifier_map Lock { <K58> };\nmodifier_map Control { <K29>, <K97> };\n";
        o += &format!("modifier_map Mod1 {{ <K56>{} }};\nmodifier_map Mod4 {{ <K125>, <K126> }};\n", if altgr { "" } else { ", <K100>" });
        if altgr {
            o += "modifier_map Mod5 { <K100> };\n";
        }
        o += "};\n};\n";
        o
    }
}

/// A layout plus what is held down and any accent waiting for its letter.
pub struct Keyboard {
    pub layout: Layout,
    pub mods: Mods,
    held: Vec<u16>,
    dead: Option<char>,
}

impl Keyboard {
    pub fn new(layout: &str) -> Keyboard {
        Keyboard { layout: Layout::load(layout), mods: Mods::default(), held: Vec::new(), dead: None }
    }

    pub fn set_layout(&mut self, name: &str) {
        self.layout = Layout::load(name);
        self.dead = None;
        self.refresh();
    }

    fn refresh(&mut self) {
        let has = |c: &[u16]| c.iter().any(|c| self.held.contains(c));
        let altgr = self.layout.has_altgr();
        self.mods = Mods {
            shift: has(&[42, 54]),
            ctrl: has(&[29, 97]),
            alt: has(&[56]) || (!altgr && has(&[100])),
            logo: has(&[125, 126]),
            altgr: altgr && has(&[100]),
            caps: self.mods.caps,
        };
    }

    /// Track a key going down or up. True if the modifiers changed.
    pub fn track(&mut self, code: u16, down: bool) -> bool {
        let before = self.mods;
        self.held.retain(|c| *c != code);
        if down {
            self.held.push(code);
            if code == 58 {
                self.mods.caps = !self.mods.caps;
            }
        }
        self.refresh();
        before != self.mods
    }

    pub fn held(&self) -> &[u16] {
        &self.held
    }

    pub fn release_all(&mut self) {
        self.held.clear();
        self.refresh();
    }

    /// What pressing `code` means right now.
    pub fn press(&mut self, code: u16, repeat: bool) -> KeyPress {
        let key = self.layout.key(code);
        let m = self.mods;
        let mut text = None;
        if !(m.ctrl || m.alt || m.logo) {
            let sym = match KEYPAD.iter().find(|k| k.0 == code) {
                Some(k) => Sym::Char(k.1),
                None => self.layout.sym(code, m),
            };
            match (self.dead, sym) {
                (None, Sym::Char(c)) => text = Some(c.to_string()),
                (None, Sym::Dead(d)) => self.dead = Some(d),
                (Some(d), Sym::Char(c)) => {
                    self.dead = None;
                    text = Some(match compose(c, d) {
                        Some(x) => x.to_string(),
                        None if c == ' ' => standalone(d).to_string(),
                        None => format!("{}{c}", standalone(d)),
                    });
                }
                // the same accent twice types the accent itself
                (Some(d), Sym::Dead(_)) => {
                    self.dead = None;
                    text = Some(standalone(d).to_string());
                }
                (Some(_), Sym::None) => {
                    if matches!(key, Key::Escape | Key::Backspace) {
                        self.dead = None;
                    }
                }
                _ => {}
            }
        }
        KeyPress { code, key, text, mods: m, repeat }
    }
}

fn standalone(d: char) -> char {
    match d {
        '\u{300}' => '`',
        '\u{301}' => '´',
        '\u{302}' => '^',
        '\u{303}' => '~',
        '\u{308}' => '¨',
        '\u{30a}' => '°',
        '\u{327}' => '¸',
        '\u{30c}' => 'ˇ',
        _ => '\'',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(layout: &str, keys: &[(u16, bool)]) -> String {
        let mut kb = Keyboard::new(layout);
        let mut out = String::new();
        for (code, down) in keys {
            kb.track(*code, *down);
            if *down {
                out += &kb.press(*code, false).text.unwrap_or_default();
            }
        }
        out
    }

    #[test]
    fn plain_shift_and_caps() {
        assert_eq!(typed("us", &[(30, true), (42, true), (30, true), (42, false), (2, true)]), "aA1");
        assert_eq!(typed("us", &[(58, true), (30, true), (2, true)]), "A1", "caps lock is for letters only");
        assert_eq!(typed("de", &[(21, true), (44, true), (12, true)]), "zyß");
    }

    #[test]
    fn altgr_and_dead_keys() {
        assert_eq!(typed("de", &[(100, true), (16, true), (100, false)]), "@");
        assert_eq!(typed("fr", &[(26, true), (18, true)]), "ê");
        assert_eq!(typed("de", &[(13, true), (18, true)]), "é");
        assert_eq!(typed("de", &[(13, true), (57, true)]), "´");
    }

    #[test]
    fn shortcuts_work_on_every_layout() {
        for (id, _) in layouts() {
            let l = Layout::load(id);
            assert_eq!(l.name, id);
            assert!(!l.keys.is_empty());
            if !["dvorak", "colemak"].contains(&id) {
                assert_eq!(l.key(46), Key::Char('c'), "{id}");
            }
        }
        assert_eq!(Layout::load("ru").key(47), Key::Char('v'));
    }

    #[test]
    fn modifier_masks_round_trip() {
        let m = Mods { shift: true, altgr: true, caps: true, ..Default::default() };
        let (h, l) = m.to_mask();
        assert_eq!(Mods::from_mask(h, l), m);
    }
}

#[cfg(test)]
mod xkb {
    use super::*;

    /// The keymaps we hand out must be ones a real XKB compiler accepts.
    #[test]
    fn keymaps_compile() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        if Command::new("xkbcomp").arg("-version").stderr(Stdio::null()).stdout(Stdio::null()).status().is_err() {
            eprintln!("xkbcomp is not installed; skipped");
            return;
        }
        for (id, _) in layouts() {
            let mut p = Command::new("xkbcomp")
                .args(["-w0", "-xkb", "-", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            p.stdin.take().unwrap().write_all(Layout::load(id).to_xkb().as_bytes()).unwrap();
            let out = p.wait_with_output().unwrap();
            assert!(out.status.success(), "{id}: {}", String::from_utf8_lossy(&out.stderr));
        }
    }
}
