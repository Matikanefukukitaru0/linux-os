//! Putting the picture together, touching only what changed.

use crate::desk::{Desktop, Place, Win, SHADOW, TITLE};
use crate::panels::PanelId;
use candor_core::proto::RunState;
use candor_core::words;
use candor_ui::canvas::{rgb, rgba, scale, Canvas};
use candor_ui::geom::{rect, Rect};
use candor_ui::icons::icon;
use candor_ui::text::{self, Font};
use candor_ui::ui::app_tile;
use wayland_server::backend::ObjectId;

fn words_in(cv: &mut Canvas, r: Rect, s: &str, font: Font, size: f32, color: u32) {
    let s = text::ellipsize(font, size, s, r.w as f32);
    let y = r.y + (r.h - text::line_height(size)) / 2 + text::ascent(size) + 1;
    text::draw(cv, font, size, r.x as f32, y, &s, color);
}

fn words_mid(cv: &mut Canvas, r: Rect, s: &str, font: Font, size: f32, color: u32) {
    let w = text::measure(font, size, s);
    let y = r.y + (r.h - text::line_height(size)) / 2 + text::ascent(size) + 1;
    text::draw(cv, font, size, r.x as f32 + (r.w as f32 - w) / 2.0, y, s, color);
}

impl Desktop {
    /// Bring `fb` up to date and return the parts that changed.
    pub fn compose(&mut self, fb: &mut [u32], wallpaper: &Papers) -> Vec<Rect> {
        self.draw_panels();
        let list = std::mem::take(&mut self.damage);
        let (w, h) = (self.w, self.h);
        for r in &list {
            let mut cv = Canvas::new(fb, w, h);
            cv.push_clip(*r);
            self.layers(&mut cv, *r, wallpaper);
        }
        list
    }

    fn layers(&self, cv: &mut Canvas, part: Rect, wallpaper: &Papers) {
        // Whatever lies under a window that covers this part need not be drawn.
        let solid = |w: &Win| {
            let s = self.surfs.get(&w.surf);
            let whole = s.is_some_and(|s| s.opaque && s.geo.is_none() && (s.w, s.h) == (w.r.w, w.r.h));
            w.shown() && whole && w.r.covers(&part)
        };
        let from = self.wins.iter().rposition(solid);
        if from.is_none() {
            for r in self.screens.iter().map(|s| s.r).filter(|r| !r.intersect(&part).is_empty()) {
                if let Some(p) = wallpaper.of(r.w, r.h) {
                    cv.copy(r.x, r.y, p, r.w, r.h);
                }
            }
            self.panel(cv, PanelId::Icons, 0);
        }
        for w in &self.wins[from.unwrap_or(0)..] {
            if w.shown() && !w.frame().inset(-SHADOW - 8).intersect(&part).is_empty() {
                self.window(cv, w);
            }
        }
        if let Some((p, screen)) = self.snap {
            let room = self.room_of(screen);
            let r = match p {
                Place::Left => rect(room.x, room.y, room.w / 2, room.h),
                Place::Right => rect(room.x + room.w / 2, room.y, room.w - room.w / 2, room.h),
                _ => room,
            };
            cv.round_rect(r.inset(8), 12, rgba(0x6F95FF, 90));
            cv.round_border(r.inset(8), 12, 2.0, rgba(0xC9D8FF, 220));
        }
        // menus may need the room that the taskbar takes
        self.panel(cv, PanelId::Bar, 0);
        for p in self.popups.iter().filter(|p| p.mapped) {
            if let Some((x, y)) = self.origin(&p.surf) {
                self.surface(cv, &p.surf, x, y);
            }
        }
        for f in &self.floats {
            self.surface(cv, &f.surf, f.at.x, f.at.y);
        }
        for (id, shade) in [(PanelId::Start, 110), (PanelId::Why, 110), (PanelId::Net, 110), (PanelId::Devices, 110), (PanelId::Sound, 110), (PanelId::Screens, 110), (PanelId::Toasts, 0), (PanelId::Flash, 60), (PanelId::Menu, 90)] {
            self.panel(cv, id, shade);
        }
        self.switcher(cv);
        self.pointer(cv);
    }

    fn panel(&self, cv: &mut Canvas, id: PanelId, shade: u32) {
        let p = &self.panels[&id];
        if p.open && p.px.len() == (p.r.w * p.r.h) as usize {
            if shade > 0 {
                cv.shadow(p.r, 18, shade);
            }
            cv.blend(p.r.x, p.r.y, &p.px, p.r.w, p.r.h);
        }
    }

    fn surface(&self, cv: &mut Canvas, id: &ObjectId, x: i32, y: i32) {
        let Some(s) = self.surfs.get(id) else { return };
        if s.opaque {
            cv.copy(x, y, &s.px, s.w, s.h);
        } else if !s.px.is_empty() {
            cv.blend(x, y, &s.px, s.w, s.h);
        }
        for c in &s.subs {
            if let Some(crate::desk::Role::Sub { x: sx, y: sy, .. }) = self.surfs.get(c).map(|c| &c.role) {
                self.surface(cv, c, x + sx, y + sy);
            }
        }
    }

    fn window(&self, cv: &mut Canvas, w: &Win) {
        let th = self.th;
        let f = w.frame();
        let front = self.front == Some(w.id);
        let run = self.run_state(w);
        if w.framed {
            if w.place == Place::Normal {
                cv.shadow(f, if front { SHADOW - 6 } else { SHADOW - 12 }, if front { 120 } else { 70 });
                let edge = if th.dark { rgb(0x465268) } else { rgb(0xAEB9CA) };
                cv.round_rect(rect(f.x - 1, f.y - 1, f.w + 2, TITLE + 20), 9, edge);
                cv.fill(rect(f.x - 1, w.r.y, f.w + 2, w.r.h + 1), edge);
            }
            if w.title_height() > 0 {
                self.title(cv, w, front);
            }
            let old = cv.push_clip(w.r);
            cv.fill(w.r, th.back);
            if let Some((x, y)) = self.origin(&w.surf) {
                self.surface(cv, &w.surf, x, y);
            }
            cv.restore_clip(old);
        } else if let Some((x, y)) = self.origin(&w.surf) {
            self.surface(cv, &w.surf, x, y);
        }

        // Why nothing happens when you click it
        let say = match run {
            RunState::Napping => Some(("moon", "Napping to make room", "Click to wake it up".to_string())),
            RunState::Paused => Some(("pause", "Paused", "Click to carry on".into())),
            RunState::Held => Some(("pause", "On hold", "Click to see why".into())),
            RunState::Running => w.silent.map(|at| {
                ("hourglass", "Not answering", format!("for {}. Click to see why", words::duration(at.elapsed().as_secs_f64())))
            }),
        };
        if let Some((ic, title, sub)) = say {
            let old = cv.push_clip(w.r);
            cv.fill(w.r, rgba(0x101828, 120));
            let c = w.r.centered(270.min(w.r.w - 10), 64);
            cv.round_rect(c, 12, rgba(0x141B29, 235));
            icon(cv, if ic == "hourglass" { "clock" } else { ic }, rect(c.x + 14, c.y, 30, c.h), 26, rgb(0xffffff));
            words_in(cv, rect(c.x + 56, c.y + 10, c.w - 64, 22), title, Font::Bold, 15.0, rgb(0xffffff));
            words_in(cv, rect(c.x + 56, c.y + 32, c.w - 64, 20), &sub, Font::Ui, 13.0, rgb(0xB9C4D6));
            cv.restore_clip(old);
        }
    }

    fn title(&self, cv: &mut Canvas, w: &Win, front: bool) {
        use crate::desk::{Part, Target};
        let th = self.th;
        let f = w.frame();
        let bar = rect(f.x, f.y, f.w, TITLE);
        let round = if w.place == Place::Normal { 8 } else { 0 };
        let old = cv.push_clip(bar);
        cv.round_rect(rect(bar.x, bar.y, bar.w, bar.h + 20), round, if front { th.title } else { th.title_idle });
        let ink = if front { th.text } else { scale(th.dim, 210) };
        app_tile(cv, rect(bar.x + 9, bar.y + 7, 20, 20), self.sign(w));
        words_in(cv, rect(bar.x + 38, bar.y, bar.w - 38 - 46 * w.buttons() - 8, TITLE), &w.title, Font::Bold, 13.5, ink);
        let max = w.place == Place::Max;
        for (i, (part, ic)) in [(Part::Close, "x"), (Part::Max, if max { "copy" } else { "square" }), (Part::Min, "minus")].iter().take(w.buttons() as usize).enumerate() {
            let b = rect(bar.right() - 46 * (i as i32 + 1), bar.y, 46, TITLE);
            let over = *self.target() == Target::Frame(w.id, *part);
            let mut c = if *part == Part::Max && w.fixed() { scale(th.dim, 120) } else { ink };
            if over && !(*part == Part::Max && w.fixed()) {
                let old = cv.push_clip(b);
                if *part == Part::Close {
                    cv.round_rect(rect(bar.x, bar.y, bar.w, bar.h + 20), round, rgb(0xC8371F));
                    c = rgb(0xffffff);
                } else {
                    cv.fill(b, th.press);
                }
                cv.restore_clip(old);
            }
            icon(cv, ic, b, if *part == Part::Max { 13 } else { 17 }, c);
        }
        cv.restore_clip(old);
    }

    fn switcher(&self, cv: &mut Canvas) {
        let Some((list, at)) = &self.switch else { return };
        let th = self.th;
        let main = self.main();
        let per = ((main.w - 80) / 200).clamp(1, 5);
        let n = list.len() as i32;
        let (cols, rows) = (n.min(per), (n + per - 1) / per);
        let r = main.centered(cols * 200 + 24, rows * 160 + 24);
        cv.shadow(r, 24, 130);
        cv.round_rect(r, 14, th.back);
        cv.round_border(r, 14, 1.0, th.line);
        for (i, id) in list.iter().enumerate() {
            let Some(w) = self.win(*id) else { continue };
            let i32i = i as i32;
            let c = rect(r.x + 12 + i32i % cols * 200, r.y + 12 + i32i / cols * 160, 200, 160).inset(4);
            if i == *at {
                cv.round_rect(c, 10, th.soft);
                cv.round_border(c, 10, 2.0, th.accent);
            }
            app_tile(cv, rect(c.x + 8, c.y + 8, 20, 20), self.sign(w));
            words_in(cv, rect(c.x + 34, c.y + 6, c.w - 42, 24), &w.title, Font::Ui, 13.0, th.text);
            if let Some(s) = self.surfs.get(&w.surf).filter(|s| !s.px.is_empty()) {
                let a = rect(c.x + 8, c.y + 34, c.w - 16, c.h - 42);
                let k = (a.w as f32 / s.w as f32).min(a.h as f32 / s.h as f32);
                let t = a.centered((s.w as f32 * k) as i32, (s.h as f32 * k) as i32);
                cv.image(t, &s.px, s.w, s.h);
                cv.round_border(t, 0, 1.0, th.line);
            }
        }
    }

    fn pointer(&self, cv: &mut Canvas) {
        let (x, y) = (self.px as i32, self.py as i32);
        if let Some((id, hx, hy)) = &self.guest_cursor {
            self.surface(cv, id, x - hx, y - hy);
        } else if !self.cursor_hidden {
            self.shapes.draw(cv, self.cursor, x, y);
        }
    }

    /// Frame callbacks: "you may draw the next one". Held back from apps
    /// whose windows cannot be seen, so they do not draw for nobody.
    pub fn frames_done(&mut self) {
        let t = self.now_ms();
        let hidden: Vec<ObjectId> = self.wins.iter().filter(|w| w.mapped && w.minimized).map(|w| w.surf.clone()).collect();
        for (id, s) in &mut self.surfs {
            if !s.frames.is_empty() && !hidden.iter().any(|h| h == id) {
                for f in s.frames.drain(..) {
                    f.done(t);
                }
            }
        }
    }
}

/// The wallpaper in each size that is needed.
#[derive(Default)]
pub struct Papers(Vec<(i32, i32, Vec<u32>)>);

impl Papers {
    /// `new`: it is another one now.
    pub fn fit(&mut self, name: &str, screens: &[crate::screens::Spot], new: bool) {
        self.0.retain(|p| !new && screens.iter().any(|s| (s.r.w, s.r.h) == (p.0, p.1)));
        for s in screens {
            if self.of(s.r.w, s.r.h).is_none() {
                self.0.push((s.r.w, s.r.h, crate::wallpaper::make(name, s.r.w, s.r.h)));
            }
        }
    }

    fn of(&self, w: i32, h: i32) -> Option<&[u32]> {
        self.0.iter().find(|p| (p.0, p.1) == (w, h)).map(|p| &p.2[..])
    }
}

/// A plain message in the middle of an otherwise empty screen.
pub fn message(px: &mut [u32], w: i32, h: i32, title: &str, text: &str) {
    let mut cv = Canvas::new(px, w, h);
    cv.clear(rgb(0x141B29));
    let r = rect(0, 0, w, h);
    words_mid(&mut cv, r.centered(w, 40).translate(0, -20), title, Font::Bold, 22.0, rgb(0xF0F3F8));
    for (i, l) in text::wrap(Font::Ui, 16.0, text, (w - 120).min(700) as f32).iter().enumerate() {
        words_mid(&mut cv, r.centered(w, 26).translate(0, 22 + i as i32 * 24), l, Font::Ui, 16.0, rgb(0xA3AFC2));
    }
}
