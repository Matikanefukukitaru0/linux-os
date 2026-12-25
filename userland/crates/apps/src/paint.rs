//! Paint.

use crate::pick::{Pick, Picked};
use candor_core::keys::Key;
use candor_core::settings::{home, write_atomically};
use candor_ui::canvas::{rgb, Color};
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::image::{encode_png, load};
use candor_ui::ui::{id_of, Button, Cursor, Ev, Kind, Ui};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Brush,
    Eraser,
    Fill,
    Line,
    Box,
    Pick,
}

const COLORS: [u32; 20] = [
    0x000000, 0x5A6372, 0x8B1E1E, 0xD9412B, 0xF08A24, 0xF5C518, 0x2E8B4A, 0x1E8FA8, 0x2C57C9, 0x7B4BC4, 0xFFFFFF, 0xC3CAD5, 0x8A5A3B, 0xF29C9C, 0xF7C59F,
    0xF7EDA0, 0xA8D8A0, 0xA0D8E8, 0xA9BEF5, 0xD2B8F0,
];

pub struct Paint {
    px: Vec<Color>,
    w: i32,
    h: i32,
    tool: Tool,
    color: Color,
    size: usize,
    /// Where the current stroke started, and was last.
    from: Option<((i32, i32), (i32, i32))>,
    undo: Vec<(Vec<Color>, i32, i32)>,
    redo: Vec<(Vec<Color>, i32, i32)>,
    pan: (i32, i32),
    path: Option<PathBuf>,
    changed: bool,
    pick: Option<Pick>,
    ask: bool,
    leaving: bool,
    problem: Option<String>,
}

impl Paint {
    pub fn new(args: &[String]) -> Self {
        let mut p = Paint {
            px: vec![rgb(0xffffff); 900 * 600],
            w: 900,
            h: 600,
            tool: Tool::Brush,
            color: rgb(0),
            size: 1,
            from: None,
            undo: vec![],
            redo: vec![],
            pan: (0, 0),
            path: None,
            changed: false,
            pick: None,
            ask: false,
            leaving: false,
            problem: None,
        };
        if let Some(a) = args.first() {
            p.open(Path::new(a));
        }
        p
    }

    fn open(&mut self, f: &Path) {
        match load(f) {
            Ok(i) => {
                (self.w, self.h) = (i.w, i.h);
                // paper is white, whatever was transparent
                self.px = i.px.iter().map(|c| candor_ui::canvas::over(rgb(0xffffff), *c)).collect();
                self.undo.clear();
                self.redo.clear();
                self.path = Some(f.into());
                self.changed = false;
                self.pan = (0, 0);
            }
            Err(e) => self.problem = Some(e),
        }
    }

    fn save_to(&mut self, f: &Path) {
        // saving always writes a PNG, so call it one
        let f = if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { f.to_path_buf() } else { f.with_extension("png") };
        match write_atomically(&f, &encode_png(&self.px, self.w, self.h)) {
            Ok(()) => {
                self.path = Some(f);
                self.changed = false;
            }
            Err(e) => {
                self.leaving = false;
                self.problem = Some(candor_core::files::plain(&e, &f.file_name().unwrap_or_default().to_string_lossy()));
            }
        }
    }

    fn save(&mut self) {
        match self.path.clone().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))) {
            Some(p) => self.save_to(&p),
            None => self.pick = Some(Pick::save(&home().join("Pictures"), "Drawing.png")),
        }
    }

    fn remember(&mut self) {
        self.undo.push((self.px.clone(), self.w, self.h));
        // about 60 MB at most: this has to run on small PCs
        let most = (60 << 20) / (self.px.len() * 4).max(1);
        if self.undo.len() > most.clamp(3, 40) {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.changed = true;
    }

    fn back(&mut self, again: bool) {
        let (from, to) = if again { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        if let Some((p, w, h)) = from.pop() {
            to.push((std::mem::replace(&mut self.px, p), self.w, self.h));
            (self.w, self.h) = (w, h);
            self.changed = true;
        }
    }

    fn width(&self) -> i32 {
        [2, 5, 12, 28][self.size] * if self.tool == Tool::Eraser { 2 } else { 1 }
    }

    fn dab(&mut self, x: i32, y: i32, c: Color) {
        let d = self.width();
        let r = d as f32 / 2.0;
        for yy in (y - d / 2 - 1).max(0)..(y + d / 2 + 2).min(self.h) {
            for xx in (x - d / 2 - 1).max(0)..(x + d / 2 + 2).min(self.w) {
                let (dx, dy) = ((xx - x) as f32, (yy - y) as f32);
                if dx * dx + dy * dy <= r * r + 0.3 {
                    self.px[(yy * self.w + xx) as usize] = c;
                }
            }
        }
    }

    fn stroke(&mut self, a: (i32, i32), b: (i32, i32)) {
        let c = if self.tool == Tool::Eraser { rgb(0xffffff) } else { self.color };
        let n = (b.0 - a.0).abs().max((b.1 - a.1).abs()).max(1);
        for i in 0..=n {
            self.dab(a.0 + (b.0 - a.0) * i / n, a.1 + (b.1 - a.1) * i / n, c);
        }
    }

    fn shape(&mut self, a: (i32, i32), b: (i32, i32)) {
        if self.tool == Tool::Line {
            self.stroke(a, b);
        } else {
            for (p, q) in [(a, (b.0, a.1)), ((b.0, a.1), b), (b, (a.0, b.1)), ((a.0, b.1), a)] {
                self.stroke(p, q);
            }
        }
    }

    fn fill(&mut self, x: i32, y: i32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let old = self.px[(y * self.w + x) as usize];
        if old == self.color {
            return;
        }
        let mut todo = vec![(x, y)];
        while let Some((x, y)) = todo.pop() {
            let row = y * self.w;
            if self.px[(row + x) as usize] != old {
                continue;
            }
            let mut a = x;
            while a > 0 && self.px[(row + a - 1) as usize] == old {
                a -= 1;
            }
            let mut b = x;
            while b + 1 < self.w && self.px[(row + b + 1) as usize] == old {
                b += 1;
            }
            for i in a..=b {
                self.px[(row + i) as usize] = self.color;
            }
            for yy in [y - 1, y + 1] {
                if yy < 0 || yy >= self.h {
                    continue;
                }
                let mut open = false;
                for i in a..=b {
                    let same = self.px[(yy * self.w + i) as usize] == old;
                    if same && !open {
                        todo.push((i, yy));
                    }
                    open = same;
                }
            }
        }
    }

    fn draw(&mut self, ui: &mut Ui, r: Rect) {
        let room = (r.w - self.w, r.h - self.h);
        let lim = |v: i32, room: i32| if room >= 0 { 0 } else { v.clamp(room, 0) };
        if let Some(Ev::Scroll(d)) = ui.ev {
            if ui.over(r) {
                if ui.mem.mods.shift {
                    self.pan.0 -= (d * 48.0) as i32;
                } else {
                    self.pan.1 -= (d * 48.0) as i32;
                }
            }
        }
        self.pan = (lim(self.pan.0, room.0), lim(self.pan.1, room.1));
        let at = (r.x + room.0.max(0) / 2 + self.pan.0, r.y + room.1.max(0) / 2 + self.pan.1);
        let id = id_of("paper");
        let h = ui.hit(id, r);
        if h.hover {
            ui.cursor = Cursor::Cross;
        }
        let p = (ui.mouse.0 - at.0, ui.mouse.1 - at.1);
        match ui.ev {
            Some(Ev::Down { button: Button::Left, .. }) if h.hover => match self.tool {
                Tool::Pick => {
                    if p.0 >= 0 && p.1 >= 0 && p.0 < self.w && p.1 < self.h {
                        self.color = self.px[(p.1 * self.w + p.0) as usize];
                    }
                    self.tool = Tool::Brush;
                }
                Tool::Fill => {
                    self.remember();
                    self.fill(p.0, p.1);
                }
                _ => {
                    self.remember();
                    self.from = Some((p, p));
                    if matches!(self.tool, Tool::Brush | Tool::Eraser) {
                        self.stroke(p, p);
                    }
                }
            },
            Some(Ev::Move) if ui.mem.is_active(id) => {
                if let Some((start, last)) = self.from {
                    if matches!(self.tool, Tool::Brush | Tool::Eraser) {
                        self.stroke(last, p);
                    }
                    self.from = Some((start, p));
                }
            }
            Some(Ev::Up { button: Button::Left }) => {
                if let Some((start, last)) = self.from.take() {
                    if matches!(self.tool, Tool::Line | Tool::Box) {
                        self.shape(start, last);
                    }
                }
            }
            _ => {}
        }
        if !ui.drawing() {
            return;
        }
        ui.clipped(r, |ui| {
            ui.cv.shadow(rect(at.0, at.1, self.w, self.h), 8, 50);
            match self.from.filter(|_| matches!(self.tool, Tool::Line | Tool::Box)) {
                Some((a, b)) => {
                    // show the shape as it would be
                    let kept = self.px.clone();
                    self.shape(a, b);
                    ui.cv.copy(at.0, at.1, &self.px, self.w, self.h);
                    self.px = kept;
                }
                None => ui.cv.copy(at.0, at.1, &self.px, self.w, self.h),
            }
        });
    }
}

impl App for Paint {
    fn id(&self) -> &'static str {
        "paint"
    }
    fn title(&self) -> String {
        let n = self.path.as_ref().and_then(|p| p.file_name()).map_or("Untitled".into(), |n| n.to_string_lossy().into_owned());
        format!("{}{n} - Paint", if self.changed { "• " } else { "" })
    }
    fn size(&self) -> (i32, i32) {
        (980, 690)
    }
    fn min_size(&self) -> (i32, i32) {
        (560, 420)
    }
    fn closing(&mut self) -> bool {
        self.ask = self.changed && !self.leaving;
        !self.ask
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full();
        let mut bar = r.cut_top(46);
        ui.line(rect(0, bar.bottom() - 1, bar.w, 1));
        bar = bar.inset2(8, 6);
        let calm = self.pick.is_none() && !self.ask && self.problem.is_none();
        let mut act = 0;
        for (ic, l, a) in [("folder-open", "Open", 1), ("save", "Save", 2)] {
            let b = bar.cut_left(86);
            if ui.button_with(b, Some(ic), l, Kind::Quiet, true) {
                act = a;
            }
        }
        bar.cut_left(8);
        for (ic, l, a, on) in [("undo-2", "Undo", 3, !self.undo.is_empty()), ("redo-2", "Redo", 4, !self.redo.is_empty())] {
            let b = bar.cut_left(34);
            if ui.icon_button(b, ic, l, on) {
                act = a;
            }
        }
        bar.cut_left(12);
        ui.choice(bar.cut_left(260), &["Thin", "Normal", "Thick", "Huge"], &mut self.size);
        if calm {
            for (k, a) in [('o', 1), ('s', 2), ('z', 3), ('y', 4)] {
                if ui.shortcut(Key::Char(k), true, false) {
                    act = a;
                }
            }
        }

        let mut side = r.cut_left(96);
        ui.cv.fill(rect(side.right() - 1, side.y, 1, side.h), th.line);
        side = side.inset2(8, 10);
        for row in [[(Tool::Brush, "brush"), (Tool::Eraser, "eraser")], [(Tool::Fill, "paint-bucket"), (Tool::Pick, "pipette")], [(Tool::Line, "minus"), (Tool::Box, "square")]] {
            let mut c = side.cut_top(42);
            for (t, ic) in row {
                let b = c.cut_left(40).inset(1);
                if ui.item(id_of(("tool", ic)), b, self.tool == t).click {
                    self.tool = t;
                }
                ui.icon(b, ic, 20, if self.tool == t { th.accent } else { th.text });
            }
        }
        side.cut_top(10);
        let now = side.cut_top(34);
        ui.cv.round_rect(now.inset2(2, 2), 6, self.color);
        ui.cv.round_border(now.inset2(2, 2), 6, 1.0, th.line);
        side.cut_top(8);
        for (i, c) in COLORS.iter().enumerate() {
            let b = rect(side.x + 2 + (i as i32 / 10) * 38, side.y + (i as i32 % 10) * 28, 36, 25);
            if ui.hit(id_of(("color", i)), b).click {
                self.color = rgb(*c);
                if matches!(self.tool, Tool::Eraser | Tool::Pick) {
                    self.tool = Tool::Brush;
                }
            }
            ui.cv.round_rect(b, 5, rgb(*c));
            ui.cv.round_border(b, 5, 1.0, th.line);
        }
        ui.cv.fill(r, if th.dark { rgb(0x10141C) } else { rgb(0xDDE2EB) });
        if calm {
            self.draw(ui, r);
        } else {
            ui.clipped(r, |ui| ui.cv.copy(r.x + self.pan.0 + (r.w - self.w).max(0) / 2, r.y + self.pan.1 + (r.h - self.h).max(0) / 2, &self.px, self.w, self.h));
        }

        match act {
            1 if self.changed => self.problem = Some("Save this drawing first, or it would be lost.".into()),
            1 => self.pick = Some(Pick::open(&home().join("Pictures"), &["png", "jpg", "jpeg"])),
            2 => self.save(),
            3 => self.back(false),
            4 => self.back(true),
            _ => {}
        }
        if let Some(p) = &mut self.pick {
            let saving = p.is_saving();
            match p.ui(ui) {
                Some(Picked::Path(p)) => {
                    self.pick = None;
                    if saving { self.save_to(&p) } else { self.open(&p) }
                }
                Some(Picked::Cancelled) => (self.pick, self.leaving) = (None, false),
                None => {}
            }
        }
        if self.ask {
            let mut a = 0;
            ui.dialog(420, 160, |ui, mut r| {
                let h = r.cut_top(28);
                ui.heading(h, "Save your drawing?");
                r.cut_top(6);
                ui.para(r, "If you do not save it, it is thrown away.", 14.0, th.text);
                let mut f = r.cut_bottom(34);
                for (l, k, v) in [("Save", Kind::Main, 1), ("Don't save", Kind::Normal, 2), ("Cancel", Kind::Normal, 3)] {
                    let b = f.cut_right(Ui::button_width(l));
                    f.cut_right(8);
                    if ui.button(b, l, k) {
                        a = v;
                    }
                }
            });
            if a > 0 {
                self.ask = false;
                self.leaving = a < 3;
            }
            if a == 1 {
                self.save();
            } else if a == 2 {
                self.changed = false;
            }
        }
        if let Some(t) = self.problem.clone() {
            ui.dialog(420, 160, |ui, mut r| {
                let h = r.cut_top(28);
                ui.heading(h, "One moment");
                r.cut_top(6);
                ui.para(r, &t, 14.0, th.text);
                let mut f = r.cut_bottom(34);
                if ui.button(f.cut_right(90), "OK", Kind::Main) || ui.shortcut(Key::Escape, false, false) {
                    self.problem = None;
                }
            });
        }
        if self.leaving && !self.changed && self.pick.is_none() {
            ui.close();
        }
    }
}
