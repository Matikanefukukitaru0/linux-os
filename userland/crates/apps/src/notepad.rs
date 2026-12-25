//! Notepad. Whatever is typed is kept as a draft within a second, so neither
//! a crash nor a power cut can take it.

use crate::pick::{Pick, Picked};
use candor_core::keys::{Key, KeyPress};
use candor_core::settings::{home, write_atomically, Settings};
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::{self, Font};
use candor_ui::ui::{entry, separator, Align, Button, Cursor, Ev, Kind, Ui};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Bigger files would only make a small PC suffer.
const LIMIT: u64 = 20 << 20;

/// Text with a caret, by lines, and with undo.
pub struct Editor {
    pub lines: Vec<String>,
    /// Line and byte in it.
    caret: (usize, usize),
    anchor: (usize, usize),
    /// Column to return to when moving up and down past short lines.
    want: Option<f32>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    scroll: f32,
    /// The visual lines each line takes at the current width.
    rows: Vec<u32>,
    width: i32,
    size: f32,
    font: Font,
}

struct Step {
    at: (usize, usize),
    removed: String,
    added: String,
    time: Instant,
}

impl Editor {
    pub fn new(text: &str, font: Font, size: f32) -> Editor {
        let lines: Vec<String> = text.split('\n').map(|l| l.trim_end_matches('\r').replace('\t', "    ")).collect();
        Editor { lines, caret: (0, 0), anchor: (0, 0), want: None, undo: vec![], redo: vec![], scroll: 0.0, rows: vec![], width: 0, size, font }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    fn picked(&self) -> ((usize, usize), (usize, usize)) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    fn slice(&self, a: (usize, usize), b: (usize, usize)) -> String {
        if a.0 == b.0 {
            return self.lines[a.0][a.1..b.1].into();
        }
        let mut s = self.lines[a.0][a.1..].to_string();
        for l in &self.lines[a.0 + 1..b.0] {
            s.push('\n');
            s += l;
        }
        s.push('\n');
        s + &self.lines[b.0][..b.1]
    }

    /// Replace a stretch without remembering it; returns the end of the new text.
    fn put(&mut self, a: (usize, usize), b: (usize, usize), with: &str) -> (usize, usize) {
        let tail = self.lines[b.0][b.1..].to_string();
        let mut new: Vec<String> = with.split('\n').map(String::from).collect();
        new[0] = format!("{}{}", &self.lines[a.0][..a.1], new[0]);
        let end = (a.0 + new.len() - 1, new.last().unwrap().len());
        new.last_mut().unwrap().push_str(&tail);
        let n = new.len();
        self.lines.splice(a.0..=b.0, new);
        if self.rows.len() > b.0 {
            self.rows.splice(a.0..=b.0, std::iter::repeat_n(0, n));
        }
        end
    }

    pub fn replace(&mut self, with: &str) {
        let with = with.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
        let (a, b) = self.picked();
        let removed = self.slice(a, b);
        if removed.is_empty() && with.is_empty() {
            return;
        }
        let now = Instant::now();
        let end = self.put(a, b, &with);
        // typing a word is one step, not one per letter
        let joins = self.undo.last().is_some_and(|s| {
            removed.is_empty() && s.removed.is_empty() && !s.added.ends_with('\n') && now - s.time < Duration::from_secs(2) && !with.contains([' ', '\n']) && end_of(s.at, &s.added) == a
        });
        if joins {
            let s = self.undo.last_mut().unwrap();
            s.added += &with;
            s.time = now;
        } else {
            self.undo.push(Step { at: a, removed, added: with, time: now });
        }
        self.redo.clear();
        self.caret = end;
        self.anchor = end;
        self.want = None;
    }

    fn step(&mut self, back: bool) -> bool {
        let Some(s) = (if back { self.undo.pop() } else { self.redo.pop() }) else { return false };
        let (out, into) = if back { (&s.added, &s.removed) } else { (&s.removed, &s.added) };
        let (out, into) = (out.clone(), into.clone());
        self.caret = self.put(s.at, end_of(s.at, &out), &into);
        self.anchor = self.caret;
        if back {
            self.redo.push(s);
        } else {
            self.undo.push(s);
        }
        true
    }

    fn breaks(&self, line: usize) -> Vec<(usize, usize)> {
        wrap_line(self.font, self.size, &self.lines[line], self.width as f32)
    }

    fn layout(&mut self, width: i32) {
        if width != self.width || self.rows.len() != self.lines.len() {
            self.width = width;
            self.rows = vec![0; self.lines.len()];
        }
        for i in 0..self.lines.len() {
            if self.rows[i] == 0 {
                // short lines are the rule; do not measure them twice
                self.rows[i] = self.breaks(i).len() as u32;
            }
        }
    }

    /// Visual row of a position, and its x.
    fn place(&self, p: (usize, usize)) -> (u32, f32) {
        let above: u32 = self.rows[..p.0].iter().sum();
        let b = self.breaks(p.0);
        let i = b.iter().rposition(|(s, _)| *s <= p.1).unwrap_or(0);
        (above + i as u32, text::measure(self.font, self.size, &self.lines[p.0][b[i].0..p.1]))
    }

    fn locate(&self, row: i64, x: f32) -> (usize, usize) {
        if row < 0 {
            return (0, 0);
        }
        let mut left = row as u32;
        for (i, n) in self.rows.iter().enumerate() {
            if left < *n {
                let (s, e) = self.breaks(i)[left as usize];
                let l = &self.lines[i];
                let mut pos = 0.0;
                for (o, c) in l[s..e].char_indices() {
                    let w = text::measure(self.font, self.size, c.encode_utf8(&mut [0; 4]));
                    if x < pos + w / 2.0 {
                        return (i, s + o);
                    }
                    pos += w;
                }
                return (i, e);
            }
            left -= n;
        }
        let l = self.lines.len() - 1;
        (l, self.lines[l].len())
    }

    fn left(&self, p: (usize, usize)) -> (usize, usize) {
        match self.lines[p.0][..p.1].char_indices().next_back() {
            Some((i, _)) => (p.0, i),
            None if p.0 > 0 => (p.0 - 1, self.lines[p.0 - 1].len()),
            None => p,
        }
    }
    fn right(&self, p: (usize, usize)) -> (usize, usize) {
        match self.lines[p.0][p.1..].chars().next() {
            Some(c) => (p.0, p.1 + c.len_utf8()),
            None if p.0 + 1 < self.lines.len() => (p.0 + 1, 0),
            None => p,
        }
    }
    fn word_left(&self, p: (usize, usize)) -> (usize, usize) {
        if p.1 == 0 {
            return self.left(p);
        }
        let l = self.lines[p.0][..p.1].trim_end();
        (p.0, l.rfind(|c: char| !c.is_alphanumeric()).map_or(0, |i| i + l[i..].chars().next().unwrap().len_utf8()).min(l.len().saturating_sub(1)))
    }
    fn word_right(&self, p: (usize, usize)) -> (usize, usize) {
        let l = &self.lines[p.0][p.1..];
        if l.is_empty() {
            return self.right(p);
        }
        let skip = l.find(|c: char| !c.is_alphanumeric()).unwrap_or(l.len());
        let rest = l[skip..].find(|c: char| c.is_alphanumeric()).map_or(l.len(), |i| skip + i);
        (p.0, p.1 + rest)
    }

    /// Returns true if the key was for the text.
    fn key(&mut self, k: &KeyPress, page: i64) -> bool {
        let m = k.mods;
        if m.alt || m.logo {
            return false;
        }
        let (a, b) = self.picked();
        let row = |e: &Editor, d: i64| {
            let (r, x) = e.place(e.caret);
            let x = e.want.unwrap_or(x);
            (e.locate(r as i64 + d, x), x)
        };
        let mut want = None;
        let to = match k.key {
            Key::Left if a != b && !m.shift => a,
            Key::Right if a != b && !m.shift => b,
            Key::Left if m.ctrl => self.word_left(self.caret),
            Key::Right if m.ctrl => self.word_right(self.caret),
            Key::Left => self.left(self.caret),
            Key::Right => self.right(self.caret),
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => {
                let d = match k.key {
                    Key::Up => -1,
                    Key::Down => 1,
                    Key::PageUp => -page,
                    _ => page,
                };
                let (p, x) = row(self, d);
                want = Some(x);
                p
            }
            Key::Home if m.ctrl => (0, 0),
            Key::End if m.ctrl => (self.lines.len() - 1, self.lines.last().unwrap().len()),
            Key::Home => (self.caret.0, self.breaks(self.caret.0).iter().rev().find(|b| b.0 <= self.caret.1).map_or(0, |b| b.0)),
            Key::End => (self.caret.0, self.breaks(self.caret.0).iter().rev().find(|b| b.0 <= self.caret.1).map_or(0, |b| b.1)),
            Key::Backspace | Key::Delete => {
                if a == b {
                    self.anchor = match (k.key == Key::Backspace, m.ctrl) {
                        (true, true) => self.word_left(self.caret),
                        (true, false) => self.left(self.caret),
                        (false, true) => self.word_right(self.caret),
                        (false, false) => self.right(self.caret),
                    };
                }
                self.replace("");
                return true;
            }
            Key::Enter => {
                self.replace("\n");
                return true;
            }
            Key::Tab if !m.ctrl => {
                self.replace("    ");
                return true;
            }
            _ => {
                if let (Some(t), false) = (&k.text, m.ctrl && !m.altgr) {
                    self.replace(t);
                    return true;
                }
                return false;
            }
        };
        self.caret = to;
        self.want = want;
        if !m.shift {
            self.anchor = to;
        }
        true
    }

    fn find(&mut self, what: &str, back: bool) -> bool {
        let low = what.to_lowercase();
        if low.is_empty() {
            return false;
        }
        let n = self.lines.len();
        let (a, b) = self.picked();
        let hits = |i: usize, e: &Editor| -> Vec<usize> {
            let l = e.lines[i].to_lowercase();
            // positions only carry over when lowering the case kept the length
            if l.len() != e.lines[i].len() { return vec![]; }
            l.match_indices(&low).map(|m| m.0).collect()
        };
        for d in 0..=n {
            let i = if back { (a.0 + n - d % n) % n } else { (b.0 + d) % n };
            let h = hits(i, self);
            let hit = if back {
                h.iter().rev().find(|p| d > 0 || **p < a.1)
            } else {
                h.iter().find(|p| d > 0 || **p >= b.1)
            };
            if let Some(p) = hit {
                self.anchor = (i, *p);
                self.caret = (i, p + low.len());
                return true;
            }
        }
        false
    }

    /// Draw it and handle the mouse and keys. True if the text changed.
    pub fn ui(&mut self, ui: &mut Ui, r: Rect, active: bool) -> bool {
        let lh = text::line_height(self.size) + 2;
        let inner = rect(r.x + 14, r.y + 8, r.w - 32, r.h - 12);
        self.layout(inner.w);
        let before = (self.undo.len(), self.undo.last().map_or(0, |s| s.added.len()), self.redo.len());
        let mut moved = false;
        let page = (inner.h / lh - 1).max(1) as i64;
        if active {
            let spot = |e: &Editor, m: (i32, i32)| e.locate(((m.1 - inner.y) as f32 + e.scroll).div_euclid(lh as f32) as i64, (m.0 - inner.x) as f32);
            match ui.ev.clone() {
                Some(Ev::Key(k)) if ui.key().is_some() => {
                    let c = k.mods.only_ctrl();
                    let (a, b) = self.picked();
                    match k.key {
                        Key::Char('c') | Key::Char('x') if c => {
                            if a != b {
                                ui.copy(self.slice(a, b));
                                if k.key == Key::Char('x') {
                                    self.replace("");
                                }
                            }
                        }
                        Key::Char('a') if c => {
                            self.anchor = (0, 0);
                            self.caret = (self.lines.len() - 1, self.lines.last().unwrap().len());
                        }
                        Key::Char('z') if k.mods.ctrl => drop(self.step(!k.mods.shift)),
                        Key::Char('y') if c => drop(self.step(false)),
                        _ => {
                            moved = self.key(&k, page);
                        }
                    }
                    moved |= c && k.key != Key::Char('a');
                }
                Some(Ev::Paste(t)) => {
                    self.replace(&t);
                    moved = true;
                }
                _ => {}
            }
            self.layout(inner.w);
            let id = candor_ui::ui::id_of("editor");
            let h = ui.hit(id, rect(r.x, r.y, r.w - 14, r.h));
            if h.hover {
                ui.cursor = Cursor::Text;
            }
            match ui.ev {
                Some(Ev::Down { button: Button::Left, count }) if h.hover => {
                    let p = spot(self, ui.mouse);
                    self.caret = p;
                    self.want = None;
                    if !ui.mem.mods.shift {
                        self.anchor = p;
                    }
                    if count == 2 {
                        let l = &self.lines[p.0];
                        let word = |c: char| c.is_alphanumeric() || c == '_';
                        let s = l[..p.1].rfind(|c| !word(c)).map_or(0, |i| i + l[i..].chars().next().unwrap().len_utf8());
                        let e = l[p.1..].find(|c| !word(c)).map_or(l.len(), |i| p.1 + i);
                        (self.anchor, self.caret) = ((p.0, s), (p.0, e));
                    } else if count >= 3 {
                        (self.anchor, self.caret) = ((p.0, 0), (p.0, self.lines[p.0].len()));
                    }
                }
                Some(Ev::Move) if h.down || (ui.mem.is_active(id)) => {
                    self.caret = spot(self, ui.mouse);
                    moved = true;
                }
                _ => {}
            }
        }
        // the scroll bar is the toolkit's; the text itself is drawn row by row
        let total: u32 = self.rows.iter().sum();
        let content = total as i32 * lh + 20;
        if moved {
            let (row, _) = self.place(self.caret);
            ui.scroll_to("editor", row as i32 * lh, lh + 16, r.h);
        }
        let th = ui.th;
        ui.scroll("editor", r, content, |ui, area| {
            self.scroll = (r.y - area.y) as f32;
            let (a, b) = self.picked();
            let (caret_row, caret_x) = self.place(self.caret);
            let first = ((r.y - area.y) / lh).max(0) as u32;
            let last = first + (r.h / lh) as u32 + 2;
            let mut row = 0u32;
            for (i, l) in self.lines.iter().enumerate() {
                let n = self.rows[i];
                if row + n <= first {
                    row += n;
                    continue;
                }
                if row > last {
                    break;
                }
                for (s, e) in self.breaks(i) {
                    let y = area.y + 8 + row as i32 * lh;
                    if a != b && (i, e) >= a && (i, s) <= b {
                        let from = if (i, s) >= a { s } else { a.1 };
                        let to = if (i, e) < b { e } else { b.1 };
                        let x = text::measure(self.font, self.size, &l[s..from.max(s)]);
                        let mut w = text::measure(self.font, self.size, &l[from.max(s)..to.max(from)]);
                        if e == l.len() && b.0 > i {
                            w += 6.0; // the line's end is selected too
                        }
                        ui.cv.fill(rect(inner.x + x as i32, y, w.ceil() as i32, lh), th.soft);
                    }
                    text::draw(&mut ui.cv, self.font, self.size, inner.x as f32, y + text::ascent(self.size) + 1, &l[s..e], th.text);
                    row += 1;
                }
            }
            if active {
                ui.cv.fill(rect(inner.x + caret_x as i32, area.y + 8 + caret_row as i32 * lh, 2, lh - 1), th.accent);
            }
        });
        before != (self.undo.len(), self.undo.last().map_or(0, |s| s.added.len()), self.redo.len())
    }
}

fn end_of(at: (usize, usize), t: &str) -> (usize, usize) {
    match t.rsplit_once('\n') {
        Some((h, l)) => (at.0 + h.matches('\n').count() + 1, l.len()),
        None => (at.0, at.1 + t.len()),
    }
}

/// Where a line breaks to fit: start and end of each row. Spaces hang.
fn wrap_line(font: Font, size: f32, l: &str, width: f32) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let (mut start, mut x, mut space) = (0, 0.0, None);
    let mut buf = [0; 4];
    for (i, c) in l.char_indices() {
        let w = text::measure(font, size, c.encode_utf8(&mut buf));
        if x + w > width && i > start && c != ' ' {
            let cut = space.filter(|s| *s > start).unwrap_or(i);
            out.push((start, cut));
            x = text::measure(font, size, &l[cut..i]);
            start = cut;
            space = None;
        }
        x += w;
        if c == ' ' {
            space = Some(i + 1);
        }
    }
    out.push((start, l.len()));
    out
}

// ---- the app ----

enum Then {
    Nothing,
    Close,
    New,
    Open,
}

pub struct Notepad {
    e: Editor,
    path: Option<PathBuf>,
    changed: bool,
    crlf: bool,
    draft: PathBuf,
    /// When the draft on disk stopped being up to date.
    stale: Option<Instant>,
    /// Not installed: everything but sticks is in memory only.
    trying: bool,
    pick: Option<Pick>,
    ask: Option<Then>,
    then: Option<Then>,
    problem: Option<String>,
    find: Option<(String, bool)>,
    menu: bool,
    /// Said once at the top: that a draft came back.
    notice: Option<String>,
    read_only: bool,
}

fn drafts() -> PathBuf {
    home().join(".local/state/candor/drafts")
}

/// A draft whose Notepad is gone.
fn orphan() -> Option<(PathBuf, Value)> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(drafts()).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    v.sort();
    v.into_iter().find_map(|p| {
        let v: Value = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
        let pid = v["pid"].as_i64().unwrap_or(0);
        let alive = v["boot"] == boot.trim() && pid != std::process::id() as i64 && Path::new(&format!("/proc/{pid}")).exists();
        (!alive).then_some((p, v))
    })
}

impl Notepad {
    pub fn new(args: &[String]) -> Self {
        let _ = std::fs::create_dir_all(drafts());
        let mut n = Notepad {
            e: Editor::new("", Font::Ui, 15.0),
            path: None,
            changed: false,
            crlf: false,
            draft: drafts().join(format!("{}-{}.json", candor_core::clock::now(), std::process::id())),
            stale: None,
            trying: std::path::Path::new("/run/candor/trying").exists(),
            pick: None,
            ask: None,
            then: None,
            problem: None,
            find: None,
            menu: false,
            notice: None,
            read_only: false,
        };
        if let Some(p) = args.first() {
            n.load(Path::new(p));
        } else if let Some((p, v)) = orphan() {
            n.e = Editor::new(v["text"].as_str().unwrap_or(""), Font::Ui, 15.0);
            n.path = v["path"].as_str().map(PathBuf::from);
            n.crlf = v["crlf"] == true;
            n.changed = true;
            n.notice = Some("This is what you had not saved last time.".into());
            n.keep();
            let _ = std::fs::remove_file(p);
        }
        n
    }

    fn load(&mut self, p: &Path) {
        let size = std::fs::metadata(p).map_or(0, |m| m.len());
        if size > LIMIT {
            self.problem = Some(format!("That file is {}. Notepad is made for text up to 20 MB.", candor_core::words::size(size)));
            return;
        }
        match std::fs::read(p) {
            Ok(b) => {
                let t = match String::from_utf8(b) {
                    Ok(t) => t,
                    Err(e) => {
                        // Saving a guess would damage the file, so only look.
                        self.read_only = true;
                        self.notice = Some("This is not a plain text file. You can look at it, but saving is off so it is not damaged.".into());
                        String::from_utf8_lossy(e.as_bytes()).chars().map(|c| if c.is_control() && c != '\n' { '·' } else { c }).collect()
                    }
                };
                self.crlf = t.contains("\r\n");
                self.e = Editor::new(t.trim_start_matches('\u{feff}'), Font::Ui, 15.0);
                self.path = Some(p.into());
                self.changed = false;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.path = Some(p.into()),
            Err(e) => self.problem = Some(candor_core::files::plain(&e, &p.file_name().unwrap_or_default().to_string_lossy())),
        }
    }

    /// Put the draft on the disk.
    fn keep(&mut self) {
        self.stale = None;
        if !self.changed {
            let _ = std::fs::remove_file(&self.draft);
            return;
        }
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
        let v = json!({ "text": self.e.text(), "path": self.path, "crlf": self.crlf, "pid": std::process::id(), "boot": boot.trim() });
        let _ = write_atomically(&self.draft, v.to_string().as_bytes());
    }

    fn save(&mut self) {
        if self.read_only {
            self.problem = Some("Saving is off, because this is not a plain text file.".into());
            return;
        }
        match self.path.clone() {
            Some(p) => self.save_to(&p),
            None => self.save_as(),
        }
    }

    fn save_as(&mut self) {
        let name = self.path.as_ref().and_then(|p| p.file_name()).map_or_else(
            || {
                let first: String = self.e.lines[0].chars().filter(|c| c.is_alphanumeric() || *c == ' ').take(40).collect();
                format!("{}.txt", if first.trim().is_empty() { "Untitled" } else { first.trim() })
            },
            |n| n.to_string_lossy().into_owned(),
        );
        let dir = self.path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or(home().join("Documents"));
        self.pick = Some(Pick::save(&dir, &name));
    }

    fn save_to(&mut self, p: &Path) {
        let mut t = self.e.text();
        if self.crlf {
            t = t.replace('\n', "\r\n");
        }
        match write_atomically(p, t.as_bytes()) {
            Ok(()) => {
                self.path = Some(p.into());
                self.changed = false;
                self.notice = None;
                self.keep();
                if let Some(t) = self.then.take() {
                    self.go_on(t);
                }
            }
            Err(e) => {
                self.then = None;
                self.problem = Some(candor_core::files::plain(&e, &p.file_name().unwrap_or_default().to_string_lossy()));
            }
        }
    }

    fn go_on(&mut self, t: Then) {
        match t {
            Then::Close => self.then = Some(Then::Close), // picked up in ui()
            Then::New => {
                self.e = Editor::new("", Font::Ui, 15.0);
                self.path = None;
                self.changed = false;
                self.read_only = false;
                self.keep();
            }
            Then::Open => {
                let dir = self.path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or(home().join("Documents"));
                self.pick = Some(Pick::open(&dir, &[]));
            }
            Then::Nothing => {}
        }
    }

    fn first_ask(&mut self, t: Then) {
        if self.changed && !(self.path.is_none() && self.e.lines.iter().all(|l| l.is_empty())) {
            self.ask = Some(t);
        } else {
            self.changed = false;
            self.go_on(t);
        }
    }
}

impl App for Notepad {
    fn id(&self) -> &'static str {
        "notepad"
    }
    fn title(&self) -> String {
        let n = self.path.as_ref().and_then(|p| p.file_name()).map_or("Untitled".into(), |n| n.to_string_lossy().into_owned());
        format!("{}{n} - Notepad", if self.changed { "• " } else { "" })
    }
    fn size(&self) -> (i32, i32) {
        (720, 520)
    }
    fn settings(&mut self, _: &Settings) {}

    fn wait(&self) -> Option<Duration> {
        self.stale.map(|t| Duration::from_millis(800).saturating_sub(t.elapsed()))
    }
    fn tick(&mut self) -> bool {
        self.keep();
        true
    }
    fn closing(&mut self) -> bool {
        if matches!(self.then, Some(Then::Close)) || !self.changed {
            let _ = std::fs::remove_file(&self.draft);
            return true;
        }
        self.first_ask(Then::Close);
        if matches!(self.then, Some(Then::Close)) {
            let _ = std::fs::remove_file(&self.draft);
            return true;
        }
        false
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full();
        let mut bar = r.cut_top(42);
        ui.line(rect(0, bar.bottom() - 1, bar.w, 1));
        bar = bar.inset2(8, 4);
        let mut act = 0;
        let calm = self.pick.is_none() && self.ask.is_none() && self.problem.is_none();
        for (ic, label, code) in [("plus", "New", 1), ("folder-open", "Open", 2), ("save", "Save", 3)] {
            let b = bar.cut_left(86);
            if ui.button_with(b, Some(ic), label, Kind::Quiet, true) {
                act = code;
            }
        }
        let b = bar.cut_right(34);
        if ui.icon_button(b, "ellipsis", "More", true) {
            self.menu = true;
        }
        let b = bar.cut_right(34);
        if ui.icon_button(b, "search", "Find", true) {
            act = 5;
        }
        if calm {
            for (k, shift, code) in [('n', false, 1), ('o', false, 2), ('s', false, 3), ('s', true, 4), ('f', false, 5), ('h', false, 5)] {
                if ui.shortcut(Key::Char(k), true, shift) {
                    act = code;
                }
            }
        }
        if let Some(t) = self.notice.clone() {
            let mut n = r.cut_top(34);
            ui.cv.fill(n, th.busy_soft);
            n = n.inset2(14, 2);
            let x = n.cut_right(30);
            if ui.icon_button(x, "x", "Dismiss", true) {
                self.notice = None;
            }
            ui.label(n, &t);
        }
        if let Some((mut what, first)) = self.find.take() {
            let mut n = r.cut_top(42);
            ui.line(rect(0, n.bottom() - 1, n.w, 1));
            n = n.inset2(12, 5);
            let x = n.cut_right(32);
            let next = n.cut_right(34);
            let prev = n.cut_right(34);
            n.cut_right(6);
            if first {
                ui.focus_field("find", &what.clone(), what.len());
            }
            let t = ui.field("find", n, &mut what, "Find");
            if t.changed || t.done || ui.icon_button(next, "chevron-down", "Next", true) || ui.shortcut(Key::F(3), false, false) {
                if t.changed {
                    self.e.caret = self.e.anchor;
                }
                self.e.find(&what, false);
                self.show_caret(ui);
            }
            if ui.icon_button(prev, "chevron-up", "Previous", true) || ui.shortcut(Key::F(3), false, true) {
                self.e.find(&what, true);
                self.show_caret(ui);
            }
            if !(t.cancelled || ui.icon_button(x, "x", "Close", true)) {
                self.find = Some((what, false));
            }
        }

        let mut foot = r.cut_bottom(24);
        ui.line(foot);
        foot = foot.inset2(14, 0);
        // While Candor is only being tried, your folders are in memory.
        let fleeting = self.trying && self.path.as_ref().is_none_or(|p| !p.starts_with("/media"));
        let kept = if !self.changed && fleeting {
            "Saved, but only until this PC is switched off"
        } else if !self.changed {
            "Saved"
        } else if self.stale.is_some() {
            "Keeping a draft…"
        } else if self.trying {
            "Draft kept until this PC is switched off"
        } else {
            "Draft kept: safe even if the power goes"
        };
        let c = self.e.caret;
        let right = foot.cut_right(180);
        let col = self.e.lines[c.0][..c.1].chars().count() + 1;
        ui.text(right, &format!("Line {}, column {col}", c.0 + 1), Font::Ui, 12.5, th.dim, Align::Right);
        let kept = if self.path.is_none() && !self.changed { "" } else { kept };
        ui.text(foot, kept, Font::Ui, 12.5, th.dim, Align::Left);

        ui.cv.fill(r, th.card);
        let active = calm && !self.menu && !ui.has_focus("find");
        if self.e.ui(ui, r, active) {
            self.changed = true;
            self.stale.get_or_insert(Instant::now());
        }

        if self.menu {
            let items = [
                entry("save", "Save as…", "Ctrl+Shift+S", true),
                separator(),
                entry("undo-2", "Undo", "Ctrl+Z", !self.e.undo.is_empty()),
                entry("redo-2", "Redo", "Ctrl+Y", !self.e.redo.is_empty()),
                separator(),
                entry("list", if self.e.font == Font::Mono { "Normal letters" } else { "Letters of equal width" }, "", true),
                entry("zoom-in", "Larger", "Ctrl +", true),
                entry("zoom-out", "Smaller", "Ctrl -", true),
            ];
            if let Some(c) = ui.menu((ui.cv.w - 8, 40), &items) {
                self.menu = false;
                match c {
                    Some(0) => act = 4,
                    Some(2) => drop(self.e.step(true)),
                    Some(3) => drop(self.e.step(false)),
                    Some(5) => {
                        self.e.font = if self.e.font == Font::Mono { Font::Ui } else { Font::Mono };
                        self.e.rows.clear();
                    }
                    Some(6) => self.zoom(1.0),
                    Some(7) => self.zoom(-1.0),
                    _ => {}
                }
                if matches!(c, Some(2 | 3)) {
                    self.changed = true;
                    self.stale.get_or_insert(Instant::now());
                }
            }
        }
        if calm {
            if ui.shortcut(Key::Char('+'), true, false) || ui.shortcut(Key::Char('='), true, false) {
                self.zoom(1.0);
            }
            if ui.shortcut(Key::Char('-'), true, false) {
                self.zoom(-1.0);
            }
        }
        match act {
            1 => self.first_ask(Then::New),
            2 => self.first_ask(Then::Open),
            3 => self.save(),
            4 => self.save_as(),
            5 => self.find = Some((self.e.slice(self.e.picked().0, self.e.picked().1).lines().next().unwrap_or("").into(), true)),
            _ => {}
        }

        if let Some(p) = &mut self.pick {
            let saving = p.is_saving();
            match p.ui(ui) {
                Some(Picked::Path(p)) => {
                    self.pick = None;
                    if saving {
                        self.save_to(&p);
                    } else {
                        self.read_only = false;
                        self.notice = None;
                        self.load(&p);
                    }
                }
                Some(Picked::Cancelled) => {
                    self.pick = None;
                    self.then = None;
                }
                None => {}
            }
        }
        if self.ask.is_some() {
            let mut a = None;
            ui.dialog(440, 180, |ui, mut r| {
                let h = r.cut_top(28);
                ui.heading(h, "Save your changes?");
                r.cut_top(6);
                ui.para(r, "If you do not save, what you typed since the last time is thrown away.", 14.0, ui.th.text);
                let mut f = r.cut_bottom(34);
                for (l, k, v) in [("Save", Kind::Main, 1), ("Don't save", Kind::Normal, 2), ("Cancel", Kind::Normal, 3)] {
                    let b = f.cut_right(Ui::button_width(l));
                    f.cut_right(8);
                    if ui.button(b, l, k) {
                        a = Some(v);
                    }
                }
                if ui.shortcut(Key::Escape, false, false) {
                    a = Some(3);
                }
            });
            match a {
                Some(1) => {
                    self.then = self.ask.take();
                    self.save();
                }
                Some(2) => {
                    self.changed = false;
                    let t = self.ask.take().unwrap_or(Then::Nothing);
                    self.go_on(t);
                }
                Some(_) => self.ask = None,
                None => {}
            }
        }
        if let Some(t) = self.problem.clone() {
            ui.dialog(430, 180, |ui, mut r| {
                let h = r.cut_top(28);
                ui.heading(h, "That did not work");
                r.cut_top(6);
                ui.para(r, &t, 14.0, ui.th.text);
                let mut f = r.cut_bottom(34);
                let b = f.cut_right(90);
                if ui.button(b, "OK", Kind::Main) || ui.shortcut(Key::Escape, false, false) || ui.shortcut(Key::Enter, false, false) {
                    self.problem = None;
                }
            });
        }
        if matches!(self.then, Some(Then::Close)) && self.ask.is_none() && self.pick.is_none() {
            ui.close();
        }
    }
}

impl Notepad {
    fn zoom(&mut self, by: f32) {
        self.e.size = (self.e.size + by).clamp(10.0, 40.0);
        self.e.rows.clear();
    }

    fn show_caret(&mut self, ui: &mut Ui) {
        let (row, _) = self.e.place(self.e.caret);
        let lh = text::line_height(self.e.size) + 2;
        ui.scroll_to("editor", row as i32 * lh, lh + 60, ui.cv.h - 130);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use candor_core::keys::Mods;

    fn key(e: &mut Editor, key: Key, text: &str, mods: Mods) {
        e.layout(400);
        e.key(&KeyPress { code: 0, key, text: (!text.is_empty()).then(|| text.into()), mods, repeat: false }, 10);
    }

    #[test]
    fn typing_undoing_and_moving() {
        let mut e = Editor::new("one\ntwo\r\nthree", Font::Ui, 15.0);
        let none = Mods::default();
        assert_eq!(e.lines, ["one", "two", "three"]);
        key(&mut e, Key::End, "", none);
        for c in ["!", "é"] {
            key(&mut e, Key::Char('x'), c, none);
        }
        key(&mut e, Key::Enter, "\n", none);
        key(&mut e, Key::Char('x'), "x", none);
        assert_eq!(e.text(), "one!é\nx\ntwo\nthree");
        assert!(e.step(true) && e.step(true) && e.step(true));
        assert_eq!(e.text(), "one\ntwo\nthree");
        assert!(!e.step(true));
        while e.step(false) {}
        assert_eq!(e.text(), "one!é\nx\ntwo\nthree");
        // select across lines and delete
        e.anchor = (0, 1);
        e.caret = (2, 2);
        key(&mut e, Key::Backspace, "", none);
        assert_eq!(e.text(), "oo\nthree");
        key(&mut e, Key::Down, "", none);
        assert_eq!(e.caret, (1, 1));
        key(&mut e, Key::Left, "", none);
        key(&mut e, Key::Backspace, "", none);
        assert_eq!(e.text(), "oothree");
    }

    #[test]
    fn long_lines_wrap_without_losing_anything() {
        let l = "words of different lengths, andonewhichismuchlongerthanthewholewidthofthewindow, and back to normal";
        let b = wrap_line(Font::Ui, 15.0, l, 120.0);
        assert!(b.len() > 5);
        assert_eq!(b.iter().map(|(s, e)| &l[*s..*e]).collect::<String>(), l);
        assert_eq!(wrap_line(Font::Ui, 15.0, "", 120.0), [(0, 0)]);
        let mut e = Editor::new(l, Font::Ui, 15.0);
        e.layout(120);
        for i in 0..=l.len() {
            let (row, x) = e.place((0, i));
            assert_eq!(e.locate(row as i64, x + 0.1), (0, i));
        }
    }

    #[test]
    fn finding_goes_round() {
        let mut e = Editor::new("Cat\ndog cat\nbird", Font::Ui, 15.0);
        assert!(e.find("cat", false));
        assert_eq!(e.anchor, (0, 0));
        assert!(e.find("cat", false));
        assert_eq!(e.anchor, (1, 4));
        assert!(e.find("cat", false));
        assert_eq!(e.anchor, (0, 0));
        assert!(e.find("cat", true));
        assert_eq!(e.anchor, (1, 4));
        assert!(!e.find("fish", false));
    }
}
