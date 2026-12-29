//! Widgets. A program describes its window afresh each time; widgets are
//! functions that draw themselves and report what happened to them.
//!
//! Every event runs the description once with drawing switched off, so state
//! can change, and a last run draws the result.

use crate::canvas::{rgba, Canvas, Color};
use crate::geom::{rect, Rect};
use crate::icons::icon;
use crate::text::{self, Font};
use crate::theme::Theme;
use candor_core::keys::{Key, KeyPress};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Debug, PartialEq)]
pub enum Ev {
    Move,
    Leave,
    Down { button: Button, count: u32 },
    Up { button: Button },
    /// Lines; positive is down.
    Scroll(f32),
    Key(KeyPress),
    Paste(String),
    /// Files put on the clipboard, and whether to move rather than copy them.
    PasteFiles { cut: bool, files: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    Text,
    ResizeH,
    ResizeV,
    ResizeNwSe,
    ResizeNeSw,
    Move,
    Cross,
}

/// Things a window can ask of whoever is running it.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Close,
    Copy(String),
    CopyFiles { cut: bool, files: Vec<String> },
}

#[derive(Default)]
struct Edit {
    cursor: usize,
    anchor: usize,
    scroll: f32,
}

/// What has to be remembered from one run to the next.
#[derive(Default)]
pub struct Mem {
    hot: u64,
    active: u64,
    pub focus: u64,
    focusables: Vec<u64>,
    /// Focus is shown once the keyboard is used to move it.
    keyboard: bool,
    scroll: HashMap<u64, f32>,
    grab: f32,
    edits: HashMap<u64, Edit>,
    overlay: bool,
    overlay_next: bool,
    /// Held while clicking.
    pub mods: candor_core::keys::Mods,
    pub cmds: Vec<Cmd>,
}

impl Mem {
    /// Has the button been held down since it was pressed on this?
    pub fn is_active(&self, id: u64) -> bool {
        self.active == id
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Normal,
    /// The one that is probably wanted.
    Main,
    /// No outline until pointed at.
    Quiet,
    Danger,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Hit {
    pub hover: bool,
    pub down: bool,
    pub click: bool,
    pub double: bool,
    pub right: bool,
}

pub struct Ui<'a> {
    pub cv: Canvas<'a>,
    pub ev: Option<Ev>,
    pub mouse: (i32, i32),
    pub mem: &'a mut Mem,
    pub th: &'static Theme,
    pub cursor: Cursor,
    /// False while something modal lies on top of what is being described.
    live: bool,
    view: Rect,
    drawing: bool,
}

pub fn id_of(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish() | 1
}

pub struct PassResult {
    pub cursor: Cursor,
    /// Pointing at something else than before.
    pub hot_changed: bool,
}

/// Draw a description into `px`.
pub fn draw_pass(mem: &mut Mem, th: &'static Theme, px: &mut [u32], w: i32, h: i32, mouse: (i32, i32), f: impl FnOnce(&mut Ui)) -> PassResult {
    pass(mem, th, Canvas::new(px, w, h), None, mouse, f)
}

/// Let a description react to an event. Nothing is drawn.
pub fn event_pass(mem: &mut Mem, th: &'static Theme, w: i32, h: i32, ev: Ev, mouse: (i32, i32), f: impl FnOnce(&mut Ui)) -> PassResult {
    pass(mem, th, Canvas::blank(w, h), Some(ev), mouse, f)
}

fn pass(mem: &mut Mem, th: &'static Theme, cv: Canvas, ev: Option<Ev>, mouse: (i32, i32), f: impl FnOnce(&mut Ui)) -> PassResult {
    let drawing = ev.is_none();
    let hot = std::mem::take(&mut mem.hot);
    mem.focusables.clear();
    mem.overlay_next = false;
    let live = !mem.overlay;
    let view = rect(0, 0, cv.w, cv.h);
    let mut ui = Ui { cv, ev, mouse, mem, th, cursor: Cursor::Arrow, live, view, drawing };
    f(&mut ui);
    let (cursor, ev) = (ui.cursor, ui.ev.take());
    mem.overlay = mem.overlay_next;
    match ev {
        Some(Ev::Up { button: Button::Left }) => mem.active = 0,
        Some(Ev::Key(KeyPress { key: Key::Tab, mods, .. })) if !mods.ctrl && !mods.alt && !mods.logo => {
            let n = mem.focusables.len();
            if n > 0 {
                let at = mem.focusables.iter().position(|f| *f == mem.focus);
                let next = match (at, mods.shift) {
                    (None, false) => 0,
                    (None, true) => n - 1,
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                };
                mem.focus = mem.focusables[next];
                mem.keyboard = true;
            }
        }
        Some(Ev::Down { .. }) => mem.keyboard = false,
        _ => {}
    }
    PassResult { cursor, hot_changed: hot != mem.hot }
}

impl Mem {
    /// Is the mouse button held on something?
    pub fn dragging(&self) -> bool {
        self.active != 0
    }
}

impl<'a> Ui<'a> {
    pub fn full(&self) -> Rect {
        rect(0, 0, self.cv.w, self.cv.h)
    }

    pub fn drawing(&self) -> bool {
        self.drawing
    }

    /// Is the pointer over `r` and not covered by something?
    pub fn over(&self, r: Rect) -> bool {
        self.live && r.contains(self.mouse.0, self.mouse.1) && self.view.contains(self.mouse.0, self.mouse.1)
    }

    /// The key pressed, unless something modal should get it.
    pub fn key(&self) -> Option<&KeyPress> {
        match &self.ev {
            Some(Ev::Key(k)) if self.live => Some(k),
            _ => None,
        }
    }

    /// Take the key if it is this shortcut.
    pub fn shortcut(&mut self, key: Key, ctrl: bool, shift: bool) -> bool {
        let hit = self.key().is_some_and(|k| {
            k.key == key && k.mods.ctrl == ctrl && k.mods.shift == shift && !k.mods.alt && !k.mods.logo
        });
        if hit {
            self.ev = None;
        }
        hit
    }

    pub fn clipped<R>(&mut self, r: Rect, f: impl FnOnce(&mut Ui) -> R) -> R {
        let (view, clip) = (self.view, self.cv.push_clip(r));
        self.view = view.intersect(&r);
        let out = f(self);
        self.view = view;
        self.cv.restore_clip(clip);
        out
    }

    /// Everything described inside lies on top and takes all input.
    pub fn overlay<R>(&mut self, f: impl FnOnce(&mut Ui) -> R) -> R {
        let live = std::mem::replace(&mut self.live, true);
        // Input that opened this overlay is not also input to it.
        let first = !self.mem.overlay;
        let ev = if first { self.ev.take() } else { None };
        self.mem.overlay_next = true;
        let kept = std::mem::take(&mut self.mem.focusables);
        let r = f(self);
        if self.mem.focusables.is_empty() {
            self.mem.focusables = kept;
        }
        if first {
            self.ev = ev;
        }
        self.live = live;
        r
    }

    /// Pointer behaviour shared by everything clickable.
    pub fn hit(&mut self, id: u64, r: Rect) -> Hit {
        let hover = self.over(r);
        let mut h = Hit { hover, ..Default::default() };
        if hover {
            self.mem.hot = id;
        }
        match self.ev {
            Some(Ev::Down { button: Button::Left, count }) if hover => {
                self.mem.active = id;
                h.double = count == 2;
                self.mem.focus = 0;
            }
            Some(Ev::Down { button: Button::Right, .. }) if hover => h.right = true,
            Some(Ev::Up { button: Button::Left }) if self.mem.active == id => h.click = hover,
            _ => {}
        }
        h.down = self.mem.active == id && hover;
        h
    }

    /// `hit`, and Enter or Space when reached with Tab.
    fn press(&mut self, id: u64, r: Rect) -> Hit {
        let mut h = self.hit(id, r);
        if self.live {
            self.mem.focusables.push(id);
        }
        if self.mem.focus == id && self.key().is_some_and(|k| matches!(k.key, Key::Enter | Key::Char(' '))) {
            self.ev = None;
            h.click = true;
        }
        if h.hover {
            self.cursor = Cursor::Arrow;
        }
        h
    }

    fn focus_ring(&mut self, id: u64, r: Rect, radius: i32) {
        if self.mem.focus == id && self.mem.keyboard {
            self.cv.round_border(r.inset(-3), radius + 3, 2.0, self.th.accent);
        }
    }

    // ---- text ----

    pub fn text(&mut self, r: Rect, s: &str, font: Font, size: f32, color: Color, align: Align) {
        let s = text::ellipsize(font, size, s, r.w as f32);
        let w = text::measure(font, size, &s);
        let x = match align {
            Align::Left => r.x as f32,
            Align::Center => r.x as f32 + (r.w as f32 - w) / 2.0,
            Align::Right => r.right() as f32 - w,
        };
        let y = r.y + (r.h - text::line_height(size)) / 2 + text::ascent(size) + (size * 0.1) as i32;
        text::draw(&mut self.cv, font, size, x, y, &s, color);
    }

    pub fn label(&mut self, r: Rect, s: &str) {
        self.text(r, s, Font::Ui, 14.0, self.th.text, Align::Left);
    }

    pub fn dim(&mut self, r: Rect, s: &str) {
        self.text(r, s, Font::Ui, 13.0, self.th.dim, Align::Left);
    }

    pub fn heading(&mut self, r: Rect, s: &str) {
        self.text(r, s, Font::Bold, 18.0, self.th.text, Align::Left);
    }

    /// Wrapped text from the top of `r`; returns the height it took.
    pub fn para(&mut self, r: Rect, s: &str, size: f32, color: Color) -> i32 {
        let lh = text::line_height(size);
        let lines = text::wrap(Font::Ui, size, s, r.w as f32);
        for (i, l) in lines.iter().enumerate() {
            text::draw(&mut self.cv, Font::Ui, size, r.x as f32, r.y + i as i32 * lh + text::ascent(size), l, color);
        }
        lines.len() as i32 * lh
    }

    pub fn icon(&mut self, r: Rect, name: &str, size: i32, color: Color) {
        icon(&mut self.cv, name, r, size, color);
    }

    // ---- controls ----

    pub fn button(&mut self, r: Rect, label: &str, kind: Kind) -> bool {
        self.button_with(r, None, label, kind, true)
    }

    pub fn button_with(&mut self, r: Rect, ic: Option<&str>, label: &str, kind: Kind, enabled: bool) -> bool {
        let id = id_of((label, ic, r.x, r.y));
        let h = if enabled { self.press(id, r) } else { Hit::default() };
        let th = self.th;
        let (mut back, mut fore, line) = match kind {
            Kind::Normal => (th.card, th.text, th.line),
            Kind::Main => (th.accent, th.on_accent, 0),
            Kind::Quiet => (0, th.text, 0),
            Kind::Danger => (th.trouble, th.on_accent, 0),
        };
        if !enabled {
            fore = th.dim;
            back = if kind == Kind::Quiet { 0 } else { th.back };
        }
        self.cv.round_rect(r, 6, back);
        if line != 0 || !enabled && kind != Kind::Quiet {
            self.cv.round_border(r, 6, 1.0, th.line);
        }
        let solid = matches!(kind, Kind::Main | Kind::Danger);
        if h.down {
            self.cv.round_rect(r, 6, if solid { rgba(0, 60) } else { th.press });
        } else if h.hover {
            self.cv.round_rect(r, 6, if solid { rgba(0xffffff, 34) } else { th.hover });
        }
        let font = if solid { Font::Bold } else { Font::Ui };
        let tw = text::measure(font, 14.0, label).ceil() as i32;
        match ic {
            Some(ic) if label.is_empty() => self.icon(r, ic, 18, fore),
            Some(ic) => {
                let mut b = r.centered((tw + 26).min(r.w - 8), r.h);
                let i = b.cut_left(18);
                self.icon(i, ic, 18, fore);
                b.cut_left(8);
                self.text(b, label, font, 14.0, fore, Align::Left);
            }
            None => self.text(r.inset2(6, 0), label, font, 14.0, fore, Align::Center),
        }
        self.focus_ring(id, r, 6);
        h.click
    }

    /// How wide a button wants to be for its label.
    pub fn button_width(label: &str) -> i32 {
        (text::measure(Font::Bold, 14.0, label).ceil() as i32 + 32).max(76)
    }

    /// A square button with only a picture; `name` says what it does.
    pub fn icon_button(&mut self, r: Rect, ic: &str, name: &str, enabled: bool) -> bool {
        let id = id_of((name, ic, r.x, r.y));
        let h = if enabled { self.press(id, r) } else { Hit::default() };
        if h.down {
            self.cv.round_rect(r, 6, self.th.press);
        } else if h.hover {
            self.cv.round_rect(r, 6, self.th.hover);
        }
        let c = if enabled { self.th.text } else { crate::canvas::scale(self.th.dim, 120) };
        self.icon(r, ic, 18, c);
        self.focus_ring(id, r, 6);
        h.click
    }

    /// A selectable row or tile background.
    pub fn item(&mut self, id: u64, r: Rect, selected: bool) -> Hit {
        let h = self.hit(id, r);
        if selected {
            self.cv.round_rect(r, 6, self.th.soft);
        } else if h.hover {
            self.cv.round_rect(r, 6, self.th.hover);
        }
        h
    }

    /// A row that opens something, for the mouse and the keyboard.
    pub fn row(&mut self, id: u64, r: Rect, selected: bool) -> Hit {
        let h = self.press(id, r);
        if h.hover && !selected {
            self.cv.round_rect(r, 6, self.th.hover);
        }
        self.focus_ring(id, r.inset(3), 6);
        h
    }

    pub fn toggle(&mut self, r: Rect, name: &str, on: &mut bool) -> bool {
        let id = id_of((name, r.x, r.y));
        let sw = rect(r.right() - 44, r.y + (r.h - 24) / 2, 44, 24);
        let h = self.press(id, sw);
        if h.click {
            *on = !*on;
        }
        let th = self.th;
        self.cv.round_rect(sw, 12, if *on { th.accent } else { th.card });
        if !*on {
            self.cv.round_border(sw, 12, 1.5, th.dim);
        }
        let d = if *on { rect(sw.right() - 21, sw.y + 3, 18, 18) } else { rect(sw.x + 4, sw.y + 4, 16, 16) };
        self.cv.round_rect(d, 9, if *on { th.on_accent } else { th.dim });
        self.focus_ring(id, sw, 12);
        h.click
    }

    /// One of several choices side by side. Returns true if it changed.
    pub fn choice(&mut self, r: Rect, options: &[&str], at: &mut usize) -> bool {
        let th = self.th;
        self.cv.round_rect(r, 7, th.press);
        let w = r.w / options.len() as i32;
        let mut changed = false;
        for (i, o) in options.iter().enumerate() {
            let c = rect(r.x + w * i as i32, r.y, w, r.h).inset(3);
            let id = id_of((o, r.x, r.y));
            let h = self.press(id, c);
            if h.click && *at != i {
                *at = i;
                changed = true;
            }
            if *at == i {
                self.cv.round_rect(c, 5, th.card);
            } else if h.hover {
                self.cv.round_rect(c, 5, th.hover);
            }
            let color = if *at == i { th.text } else { th.dim };
            self.text(c, o, if *at == i { Font::Bold } else { Font::Ui }, 14.0, color, Align::Center);
            self.focus_ring(id, c, 5);
        }
        changed
    }

    /// From 0 to 100. Returns true if it was moved. `level` is how far
    /// something reaches right now, 0 to 1.
    pub fn slider(&mut self, r: Rect, name: &str, value: &mut u8, level: f32, lively: bool) -> bool {
        let id = id_of((name, "slider"));
        let h = self.press(id, r);
        let track = rect(r.x + 9, r.y + r.h / 2 - 3, (r.w - 18).max(1), 6);
        let there = ((self.mouse.0 - track.x) * 100 / track.w).clamp(0, 100);
        let held = self.mem.active == id;
        let old = *value as i32;
        let new = match &self.ev {
            Some(Ev::Down { button: Button::Left, .. }) if h.hover => there,
            Some(Ev::Move) if held => there,
            Some(Ev::Scroll(d)) if h.hover => old - (d.abs() * 5.0 / 3.0).ceil() as i32 * d.signum() as i32,
            Some(Ev::Key(k)) if self.mem.focus == id => match k.key {
                Key::Right | Key::Up => old + 5,
                Key::Left | Key::Down => old - 5,
                Key::Home => 0,
                Key::End => 100,
                _ => old,
            },
            _ => old,
        };
        let new = new.clamp(0, 100);
        *value = new as u8;
        if new != old || matches!(self.ev, Some(Ev::Scroll(_))) && h.hover {
            self.ev = None;
        }
        let th = self.th;
        self.cv.round_rect(track, 3, th.press);
        let at = |v: f32| (track.w as f32 * v) as i32;
        // while it is held, the hand is right and the news is late
        let shown = if held && self.drawing { there } else { new } as f32 / 100.0;
        let color = if lively { th.accent } else { th.dim };
        if shown > 0.0 {
            self.cv.round_rect(rect(track.x, track.y, at(shown).max(6), 6), 3, crate::canvas::scale(color, 110));
        }
        let reach = level.min(shown);
        if reach > 0.0 {
            self.cv.round_rect(rect(track.x, track.y, at(reach).max(6), 6), 3, color);
        }
        let d = if h.hover || held { 18 } else { 16 };
        let knob = rect(track.x + at(shown) - d / 2, r.y + r.h / 2 - d / 2, d, d);
        self.cv.round_rect(knob, d / 2, color);
        self.focus_ring(id, knob, d / 2);
        new != old
    }

    pub fn progress(&mut self, r: Rect, done: f32) {
        self.cv.round_rect(r, r.h / 2, self.th.press);
        let w = (r.w as f32 * done.clamp(0.0, 1.0)) as i32;
        if w > 0 {
            self.cv.round_rect(rect(r.x, r.y, w.max(r.h), r.h), r.h / 2, self.th.accent);
        }
    }

    pub fn line(&mut self, r: Rect) {
        self.cv.fill(rect(r.x, r.y, r.w, 1), self.th.line);
    }

    pub fn card(&mut self, r: Rect) {
        self.cv.round_rect(r, 10, self.th.card);
        self.cv.round_border(r, 10, 1.0, self.th.line);
    }

    /// A box to type one line in.
    pub fn field(&mut self, name: &str, r: Rect, value: &mut String, hint: &str) -> Typed {
        self.typing(name, r, value, hint, false)
    }

    /// The same for something that others should not read over your shoulder.
    pub fn secret_field(&mut self, name: &str, r: Rect, value: &mut String, hint: &str, hide: bool) -> Typed {
        self.typing(name, r, value, hint, hide)
    }

    fn typing(&mut self, name: &str, r: Rect, value: &mut String, hint: &str, hide: bool) -> Typed {
        let seen = |v: &str| if hide { "•".repeat(v.chars().count()) } else { v.to_string() };
        let id = id_of(name);
        let hover = self.over(r);
        let mut out = Typed::default();
        if self.live {
            self.mem.focusables.push(id);
        }
        if hover {
            self.mem.hot = id;
            self.cursor = Cursor::Text;
        }
        let inner = r.inset2(10, 2);
        let focused = self.mem.focus == id;
        let mut e = self.mem.edits.remove(&id).unwrap_or_default();
        e.cursor = snap(value, e.cursor);
        e.anchor = snap(value, e.anchor);
        let at = |x: i32, scroll: f32, v: &str| -> usize {
            let mut pos = inner.x as f32 - scroll;
            for (i, c) in v.char_indices() {
                let w = text::measure(Font::Ui, 14.0, &seen(c.encode_utf8(&mut [0; 4])));
                if (x as f32) < pos + w / 2.0 {
                    return i;
                }
                pos += w;
            }
            v.len()
        };
        match self.ev.clone() {
            Some(Ev::Down { button: Button::Left, count }) if self.live => {
                if hover {
                    self.mem.focus = id;
                    self.mem.active = id;
                    e.cursor = at(self.mouse.0, e.scroll, value);
                    e.anchor = e.cursor;
                    if count >= 2 {
                        (e.anchor, e.cursor) = (0, value.len());
                    }
                } else if focused {
                    self.mem.focus = 0;
                }
            }
            Some(Ev::Move) if self.mem.active == id => e.cursor = at(self.mouse.0, e.scroll, value),
            Some(Ev::Key(k)) if focused && self.live => {
                if self.edit(&mut e, value, &k, &mut out) {
                    self.ev = None;
                }
                if hide {
                    self.mem.cmds.retain(|c| !matches!(c, Cmd::Copy(_)));
                }
            }
            Some(Ev::Paste(s)) if focused && self.live => {
                let s: String = s.chars().filter(|c| !c.is_control()).collect();
                replace(&mut e, value, &s);
                out.changed = true;
                self.ev = None;
            }
            _ => {}
        }
        let focused = self.mem.focus == id;
        let th = self.th;
        self.cv.round_rect(r, 6, th.card);
        self.cv.round_border(r, 6, if focused { 2.0 } else { 1.0 }, if focused { th.accent } else { th.line });
        // keep the caret in sight
        let caret = text::measure(Font::Ui, 14.0, &seen(&value[..e.cursor]));
        e.scroll = e.scroll.clamp((caret - inner.w as f32 + 2.0).max(0.0), caret);
        let (scroll, cursor, anchor) = (e.scroll, e.cursor, e.anchor);
        self.clipped(inner, |ui| {
            let x = inner.x as f32 - scroll;
            let y = inner.y + (inner.h - text::line_height(14.0)) / 2;
            if focused && cursor != anchor {
                let (a, b) = (cursor.min(anchor), cursor.max(anchor));
                let xa = x + text::measure(Font::Ui, 14.0, &seen(&value[..a]));
                let w = text::measure(Font::Ui, 14.0, &seen(&value[a..b]));
                ui.cv.fill(rect(xa as i32, y, w.ceil() as i32, 20), th.soft);
            }
            let base = y + text::ascent(14.0) + 1;
            if value.is_empty() {
                text::draw(&mut ui.cv, Font::Ui, 14.0, x, base, hint, th.dim);
            } else {
                text::draw(&mut ui.cv, Font::Ui, 14.0, x, base, &seen(value), th.text);
            }
            if focused {
                ui.cv.fill(rect((x + caret) as i32, y, 1, 19), th.text);
            }
        });
        self.mem.edits.insert(id, e);
        out
    }

    /// Put the caret in a field, with everything (or all but the extension) selected.
    pub fn focus_field(&mut self, name: &str, value: &str, select_to: usize) {
        let id = id_of(name);
        self.mem.focus = id;
        let to = snap(value, select_to);
        self.mem.edits.insert(id, Edit { cursor: to, anchor: 0, scroll: 0.0 });
    }

    pub fn has_focus(&self, name: &str) -> bool {
        self.mem.focus == id_of(name)
    }

    fn edit(&mut self, e: &mut Edit, v: &mut String, k: &KeyPress, out: &mut Typed) -> bool {
        let prev = |i: usize| v[..i].char_indices().next_back().map_or(0, |c| c.0);
        let next = |i: usize| v[i..].chars().next().map_or(i, |c| i + c.len_utf8());
        let word_left = |i: usize| {
            let t = v[..i].trim_end();
            t.rfind(|c: char| c.is_whitespace()).map_or(0, |p| p + 1)
        };
        let word_right = |i: usize| {
            let skip = v[i..].find(|c: char| c.is_whitespace()).map_or(v.len(), |p| i + p);
            v[skip..].find(|c: char| !c.is_whitespace()).map_or(v.len(), |p| skip + p)
        };
        let sel = (e.cursor.min(e.anchor), e.cursor.max(e.anchor));
        let picked = v[sel.0..sel.1].to_string();
        let m = k.mods;
        let go = match k.key {
            Key::Left if m.ctrl => Some(word_left(e.cursor)),
            Key::Right if m.ctrl => Some(word_right(e.cursor)),
            Key::Left if sel.0 != sel.1 && !m.shift => Some(sel.0),
            Key::Right if sel.0 != sel.1 && !m.shift => Some(sel.1),
            Key::Left => Some(prev(e.cursor)),
            Key::Right => Some(next(e.cursor)),
            Key::Home => Some(0),
            Key::End => Some(v.len()),
            _ => None,
        };
        if let Some(to) = go {
            e.cursor = to;
            if !m.shift {
                e.anchor = to;
            }
            return true;
        }
        match k.key {
            Key::Enter => {
                out.done = true;
                return true;
            }
            Key::Escape => {
                out.cancelled = true;
                return true;
            }
            Key::Backspace | Key::Delete => {
                if sel.0 == sel.1 {
                    e.anchor = match (k.key == Key::Backspace, m.ctrl) {
                        (true, true) => word_left(e.cursor),
                        (true, false) => prev(e.cursor),
                        (false, true) => word_right(e.cursor),
                        (false, false) => next(e.cursor),
                    };
                }
                replace(e, v, "");
                out.changed = true;
                return true;
            }
            Key::Char('a') if m.only_ctrl() => {
                (e.anchor, e.cursor) = (0, v.len());
                return true;
            }
            Key::Char('c') if m.only_ctrl() => {
                if !picked.is_empty() {
                    self.mem.cmds.push(Cmd::Copy(picked));
                }
                return true;
            }
            Key::Char('x') if m.only_ctrl() => {
                if !picked.is_empty() {
                    self.mem.cmds.push(Cmd::Copy(picked));
                    replace(e, v, "");
                    out.changed = true;
                }
                return true;
            }
            _ => {}
        }
        if let Some(t) = &k.text {
            replace(e, v, t);
            out.changed = true;
            return true;
        }
        false
    }

    /// A scrolling area. `f` gets the area shifted up by how far it is scrolled.
    pub fn scroll(&mut self, name: &str, r: Rect, content: i32, f: impl FnOnce(&mut Ui, Rect)) {
        let id = id_of((name, "scroll"));
        let room = (content - r.h).max(0) as f32;
        let mut at = self.mem.scroll.get(&id).copied().unwrap_or(0.0);
        if let Some(Ev::Scroll(d)) = self.ev {
            if self.over(r) && room > 0.0 {
                at += d * 48.0;
                self.ev = None;
            }
        }
        let bar = rect(r.right() - 12, r.y, 12, r.h);
        let thumb_h = ((r.h as f32 * r.h as f32 / content.max(1) as f32) as i32).max(30).min(r.h);
        let track = (r.h - thumb_h).max(1) as f32;
        if room > 0.0 {
            let h = self.hit(id, bar);
            let ty = r.y + (at / room * track) as i32;
            match self.ev {
                Some(Ev::Down { button: Button::Left, .. }) if h.hover => {
                    self.mem.grab = if self.mouse.1 >= ty && self.mouse.1 < ty + thumb_h {
                        (self.mouse.1 - ty) as f32
                    } else {
                        thumb_h as f32 / 2.0
                    };
                    at = (self.mouse.1 - r.y) as f32 - self.mem.grab;
                    at = at / track * room;
                }
                Some(Ev::Move) if self.mem.active == id => {
                    at = ((self.mouse.1 - r.y) as f32 - self.mem.grab) / track * room;
                }
                _ => {}
            }
        }
        at = at.clamp(0.0, room).round();
        self.mem.scroll.insert(id, at);
        self.clipped(r, |ui| f(ui, rect(r.x, r.y - at as i32, r.w - if room > 0.0 { 12 } else { 0 }, content.max(r.h))));
        if room > 0.0 {
            let ty = r.y + (at / room * track) as i32;
            let wide = self.mem.hot == id || self.mem.active == id;
            let w = if wide { 8 } else { 4 };
            let c = crate::canvas::scale(self.th.dim, if wide { 200 } else { 130 });
            self.cv.round_rect(rect(r.right() - w - 2, ty + 2, w, thumb_h - 4), w / 2, c);
        }
    }

    pub fn scroll_to(&mut self, name: &str, y: i32, h: i32, view: i32) {
        let at = self.mem.scroll.entry(id_of((name, "scroll"))).or_default();
        *at = at.clamp((y + h - view).max(0) as f32, y.max(0) as f32);
    }

    pub fn scroll_reset(&mut self, name: &str) {
        self.mem.scroll.remove(&id_of((name, "scroll")));
    }

    /// A pop-up menu at `at`. `Some(None)` means it was dismissed.
    pub fn menu(&mut self, at: (i32, i32), items: &[MenuItem]) -> Option<Option<usize>> {
        let w = items
            .iter()
            .map(|i| (text::measure(Font::Ui, 14.0, i.label) + text::measure(Font::Ui, 13.0, i.keys)) as i32)
            .max()
            .unwrap_or(0)
            + 84;
        let h: i32 = items.iter().map(|i| if i.label.is_empty() { 9 } else { 32 }).sum::<i32>() + 12;
        let full = self.full();
        let x = at.0.min(full.w - w - 4).max(4);
        let y = at.1.min(full.h - h - 4).max(4);
        let r = rect(x, y, w, h);
        self.overlay(|ui| {
            let th = ui.th;
            ui.cv.shadow(r, 16, 90);
            ui.cv.round_rect(r, 8, th.card);
            ui.cv.round_border(r, 8, 1.0, th.line);
            let mut out = None;
            let mut list = r.inset(6);
            for (i, it) in items.iter().enumerate() {
                if it.label.is_empty() {
                    let l = list.cut_top(9);
                    ui.line(rect(l.x + 6, l.y + 4, l.w - 12, 1));
                    continue;
                }
                let mut row = list.cut_top(32);
                if it.enabled {
                    let h = ui.item(id_of((it.label, x, y)), row, false);
                    if h.click || (h.hover && matches!(ui.ev, Some(Ev::Up { button: Button::Right }))) {
                        out = Some(Some(i));
                    }
                }
                let c = if it.enabled { th.text } else { crate::canvas::scale(th.dim, 140) };
                let ic = row.cut_left(38);
                if !it.icon.is_empty() {
                    ui.icon(ic, it.icon, 17, c);
                }
                let keys = row.cut_right(12 + text::measure(Font::Ui, 13.0, it.keys) as i32);
                ui.text(row, it.label, Font::Ui, 14.0, c, Align::Left);
                ui.text(keys, it.keys, Font::Ui, 13.0, th.dim, Align::Left);
            }
            let away = matches!(ui.ev, Some(Ev::Down { .. })) && !r.contains(ui.mouse.0, ui.mouse.1);
            if out.is_none() && (away || ui.shortcut(Key::Escape, false, false)) {
                out = Some(None);
            }
            if out.is_some() {
                ui.ev = None;
            }
            out
        })
    }

    /// A box in the middle of the window that has to be answered.
    pub fn dialog<R>(&mut self, w: i32, h: i32, f: impl FnOnce(&mut Ui, Rect) -> R) -> R {
        let r = self.full().centered(w.min(self.cv.w - 16), h.min(self.cv.h - 16));
        self.overlay(|ui| {
            let full = ui.full();
            ui.cv.fill(full, rgba(0x0C1220, 110));
            ui.cv.shadow(r, 24, 110);
            ui.cv.round_rect(r, 12, ui.th.back);
            ui.cv.round_border(r, 12, 1.0, ui.th.line);
            f(ui, r.inset(22))
        })
    }

    pub fn close(&mut self) {
        self.mem.cmds.push(Cmd::Close);
    }

    pub fn copy(&mut self, s: String) {
        self.mem.cmds.push(Cmd::Copy(s));
    }
}

pub struct MenuItem<'a> {
    pub icon: &'a str,
    pub label: &'a str,
    pub keys: &'a str,
    pub enabled: bool,
}

pub fn entry<'a>(icon: &'a str, label: &'a str, keys: &'a str, enabled: bool) -> MenuItem<'a> {
    MenuItem { icon, label, keys, enabled }
}

pub fn separator() -> MenuItem<'static> {
    entry("", "", "", false)
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Typed {
    pub changed: bool,
    pub done: bool,
    pub cancelled: bool,
}

fn snap(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn replace(e: &mut Edit, v: &mut String, with: &str) {
    let (a, b) = (e.cursor.min(e.anchor), e.cursor.max(e.anchor));
    v.replace_range(a..b, with);
    e.cursor = a + with.len();
    e.anchor = e.cursor;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::LIGHT;
    use candor_core::keys::Mods;

    fn run(mem: &mut Mem, ev: Option<Ev>, mouse: (i32, i32), f: impl FnOnce(&mut Ui)) {
        match ev {
            Some(ev) => event_pass(mem, &LIGHT, 200, 200, ev, mouse, f),
            None => draw_pass(mem, &LIGHT, &mut vec![0; 200 * 200], 200, 200, mouse, f),
        };
    }

    fn key(key: Key, text: &str, mods: Mods) -> Option<Ev> {
        let text = (!text.is_empty()).then(|| text.to_string());
        Some(Ev::Key(KeyPress { code: 0, key, text, mods, repeat: false }))
    }

    #[test]
    fn a_click_needs_press_and_release_on_the_button() {
        let mut mem = Mem::default();
        let b = rect(10, 10, 80, 30);
        let left = Button::Left;
        let mut clicks = 0;
        for (ev, at) in [
            (Ev::Down { button: left, count: 1 }, (20, 20)),
            (Ev::Up { button: left }, (20, 20)), // yes
            (Ev::Down { button: left, count: 1 }, (20, 20)),
            (Ev::Up { button: left }, (150, 150)), // moved off: no
            (Ev::Down { button: left, count: 1 }, (150, 150)),
            (Ev::Up { button: left }, (20, 20)), // moved on: no
        ] {
            run(&mut mem, Some(ev), at, |ui| clicks += ui.button(b, "Go", Kind::Main) as i32);
        }
        assert_eq!(clicks, 1);
        // Tab, then Enter
        run(&mut mem, key(Key::Tab, "", Mods::default()), (0, 0), |ui| {
            ui.button(b, "Go", Kind::Main);
        });
        run(&mut mem, key(Key::Enter, "", Mods::default()), (0, 0), |ui| clicks += ui.button(b, "Go", Kind::Main) as i32);
        assert_eq!(clicks, 2);
    }

    #[test]
    fn typing_in_a_field() {
        let mut mem = Mem::default();
        let mut v = String::new();
        let r = rect(10, 10, 100, 30);
        let ctrl = Mods { ctrl: true, ..Default::default() };
        let mut step = |mem: &mut Mem, ev: Option<Ev>| {
            run(mem, ev, (20, 20), |ui| {
                ui.field("f", r, &mut v, "");
            });
            v.clone()
        };
        step(&mut mem, Some(Ev::Down { button: Button::Left, count: 1 }));
        for c in ["h", "é", "y"] {
            step(&mut mem, key(Key::Char('x'), c, Mods::default()));
        }
        step(&mut mem, key(Key::Left, "", Mods::default()));
        assert_eq!(step(&mut mem, key(Key::Backspace, "", Mods::default())), "hy");
        step(&mut mem, key(Key::Char('a'), "", ctrl));
        assert_eq!(step(&mut mem, key(Key::Char('x'), "", ctrl)), "");
        assert_eq!(mem.cmds, vec![Cmd::Copy("hy".into())]);
        assert_eq!(step(&mut mem, Some(Ev::Paste("a\nb".into()))), "ab");
    }

    #[test]
    fn a_menu_blocks_what_is_under_it() {
        let mut mem = Mem::default();
        let mut under = 0;
        let mut chosen = None;
        let mut step = |mem: &mut Mem, ev, at| {
            run(mem, ev, at, |ui| {
                under += ui.button(rect(0, 0, 200, 200), "Under", Kind::Normal) as i32;
                if let Some(c) = ui.menu((10, 10), &[entry("", "One", "", true)]) {
                    chosen = Some(c);
                }
            });
            (under, chosen)
        };
        step(&mut mem, None, (30, 30));
        step(&mut mem, Some(Ev::Down { button: Button::Left, count: 1 }), (30, 30));
        assert_eq!(step(&mut mem, Some(Ev::Up { button: Button::Left }), (30, 30)), (0, Some(Some(0))));
    }
}

/// An app's coloured tile, or the picture of a program that brought its own:
/// then `app` is where that is.
pub fn app_tile(cv: &mut Canvas, r: Rect, app: &str) {
    if app.starts_with('/') {
        if own_picture(cv, r, app) {
            return;
        }
        return app_tile(cv, r, "program");
    }
    let (ic, color) = candor_core::apps::find(app).map_or(("app-window", 0x5B6B86), |a| (a.icon, a.color));
    tile(cv, r, ic, color);
}

/// A program's picture, kept at the sizes it was drawn in.
pub fn own_picture(cv: &mut Canvas, r: Rect, path: &str) -> bool {
    use std::{cell::RefCell, collections::HashMap, rc::Rc};
    // without one, it is remembered that there is none
    type Pictures = HashMap<(String, i32), Option<Rc<Vec<u32>>>>;
    thread_local!(static KEPT: RefCell<Pictures> = RefCell::default());
    let key = (path.to_string(), r.w);
    let kept = KEPT.with_borrow(|k| k.get(&key).cloned());
    let px = kept.unwrap_or_else(|| {
        // no program needs a larger one, and a huge file is a mistake
        let small = || std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() < 2 << 20);
        let p = if candor_core::windows::may_have_picture(path.as_ref()) {
            crate::image::of_program(path.as_ref(), r.w)
        } else {
            small().then(|| crate::image::load(path.as_ref()).ok()).flatten()
        };
        let px = p.map(|p| {
            let mut px = vec![0; (r.w * r.h) as usize];
            Canvas::new(&mut px, r.w, r.h).image(rect(0, 0, r.w, r.h), &p.px, p.w, p.h);
            Rc::new(px)
        });
        KEPT.with_borrow_mut(|k| {
            if k.len() > 200 {
                k.clear();
            }
            k.insert(key, px.clone())
        });
        px
    });
    if let Some(px) = &px {
        cv.blend(r.x, r.y, px, r.w, r.h);
    }
    px.is_some()
}

pub fn tile(cv: &mut Canvas, r: Rect, ic: &str, color: u32) {
    let radius = (r.w * 22 / 100).max(3);
    cv.round_rect(r, radius, crate::canvas::rgb(color));
    // a little light from above
    let old = cv.push_clip(rect(r.x, r.y, r.w, r.h / 2));
    cv.round_rect(r, radius, rgba(0xffffff, 14));
    cv.restore_clip(old);
    let s = r.w * 62 / 100;
    crate::icons::icon_weight(cv, ic, r, s, (s as f32 / 11.0).max(1.4), crate::canvas::rgb(0xffffff));
}
