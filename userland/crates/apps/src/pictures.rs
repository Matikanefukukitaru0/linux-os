//! Pictures: look at an image, and at its neighbours.

use crate::pick::{Pick, Picked};
use candor_core::keys::Key;
use candor_core::settings::{home, Settings};
use candor_core::words;
use candor_ui::canvas::rgb;
use candor_ui::client::App;
use candor_ui::geom::rect;
use candor_ui::image::{load, Picture};
use candor_ui::text::Font;
use candor_ui::ui::{id_of, Align, Button, Ev, Kind, Ui};
use std::path::{Path, PathBuf};

const KINDS: &[&str] = &["png", "jpg", "jpeg"];

pub struct Pictures {
    path: Option<PathBuf>,
    list: Vec<PathBuf>,
    pic: Result<Picture, String>,
    /// 0 fits the window.
    zoom: f32,
    pan: (f32, f32),
    from: Option<(i32, i32)>,
    pick: Option<Pick>,
    said: Option<String>,
}

impl Pictures {
    pub fn new(args: &[String]) -> Self {
        let mut p = Pictures { path: None, list: vec![], pic: Err(String::new()), zoom: 0.0, pan: (0.0, 0.0), from: None, pick: None, said: None };
        match args.first() {
            Some(a) => p.show(Path::new(a)),
            None => {
                p.list = neighbours(&home().join("Pictures"));
                if let Some(f) = p.list.first().cloned() {
                    p.show(&f);
                }
            }
        }
        p
    }

    fn show(&mut self, p: &Path) {
        self.pic = load(p);
        self.path = Some(p.into());
        self.list = p.parent().map(neighbours).unwrap_or_default();
        (self.zoom, self.pan, self.said) = (0.0, (0.0, 0.0), None);
    }

    fn step(&mut self, by: i32) {
        let n = self.list.len() as i32;
        let at = self.list.iter().position(|x| Some(x) == self.path.as_ref()).unwrap_or(0) as i32;
        if n > 1 {
            let next = self.list[(at + by).rem_euclid(n) as usize].clone();
            self.show(&next);
        }
    }

    fn turn(&mut self) {
        if let Ok(p) = &mut self.pic {
            let (w, h) = (p.w, p.h);
            let mut out = vec![0; p.px.len()];
            for y in 0..h {
                for x in 0..w {
                    out[(x * h + h - 1 - y) as usize] = p.px[(y * w + x) as usize];
                }
            }
            *p = Picture { px: out, w: h, h: w };
        }
    }
}

fn neighbours(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    v.retain(|p| p.extension().is_some_and(|e| KINDS.contains(&e.to_string_lossy().to_lowercase().as_str())));
    v.sort();
    v
}

impl App for Pictures {
    fn id(&self) -> &'static str {
        "pictures"
    }
    fn title(&self) -> String {
        match &self.path {
            Some(p) => format!("{} - Pictures", p.file_name().unwrap_or_default().to_string_lossy()),
            None => "Pictures".into(),
        }
    }
    fn size(&self) -> (i32, i32) {
        (820, 580)
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full();
        let mut bar = r.cut_bottom(48);
        ui.line(bar);
        bar = bar.inset2(10, 7);
        ui.cv.fill(r, if th.dark { rgb(0x10141C) } else { rgb(0xE4E8EF) });

        let mut act = "";
        if self.pick.is_none() {
            for (k, a) in [(Key::Left, "prev"), (Key::Right, "next"), (Key::Char('r'), "turn"), (Key::Char('0'), "fit"), (Key::Char('+'), "in"), (Key::Char('-'), "out")] {
                if ui.key().is_some_and(|p| p.key == k && !p.mods.alt && !p.mods.logo) {
                    act = a;
                }
            }
            if ui.shortcut(Key::Char('o'), true, false) {
                act = "open";
            }
        }
        if let Ok(p) = &self.pic {
            let fit = (r.w as f32 / p.w as f32).min(r.h as f32 / p.h as f32).min(1.0);
            let z = if self.zoom == 0.0 { fit } else { self.zoom };
            if let Some(Ev::Scroll(d)) = ui.ev {
                if ui.over(r) {
                    let new = (z * 1.15f32.powf(-d)).clamp(fit.min(0.1), 16.0);
                    // keep what is under the pointer under the pointer
                    let (cx, cy) = ((ui.mouse.0 - r.x) as f32 - r.w as f32 / 2.0, (ui.mouse.1 - r.y) as f32 - r.h as f32 / 2.0);
                    self.pan = (cx - (cx - self.pan.0) * new / z, cy - (cy - self.pan.1) * new / z);
                    self.zoom = if new <= fit { 0.0 } else { new };
                }
            }
            match act {
                "in" => self.zoom = (z * 1.25).min(16.0),
                "out" => self.zoom = if z * 0.8 <= fit { 0.0 } else { z * 0.8 },
                _ => {}
            }
            let id = id_of("picture");
            let h = ui.hit(id, r);
            match ui.ev {
                Some(Ev::Down { button: Button::Left, count }) if h.hover => {
                    self.from = Some((ui.mouse.0 - self.pan.0 as i32, ui.mouse.1 - self.pan.1 as i32));
                    if count == 2 {
                        self.zoom = if self.zoom == 0.0 { 1.0 } else { 0.0 };
                    }
                }
                Some(Ev::Move) if ui.mem.is_active(id) => {
                    if let Some(f) = self.from {
                        self.pan = ((ui.mouse.0 - f.0) as f32, (ui.mouse.1 - f.1) as f32);
                    }
                }
                _ => {}
            }
            let z = if self.zoom == 0.0 { fit } else { self.zoom };
            let (w, hh) = ((p.w as f32 * z).max(1.0) as i32, (p.h as f32 * z).max(1.0) as i32);
            // it can be moved as far as its own edges
            let lim = |size: i32, room: i32| ((size - room).max(0) / 2) as f32;
            self.pan = (self.pan.0.clamp(-lim(w, r.w), lim(w, r.w)), self.pan.1.clamp(-lim(hh, r.h), lim(hh, r.h)));
            let at = rect(r.x + (r.w - w) / 2 + self.pan.0 as i32, r.y + (r.h - hh) / 2 + self.pan.1 as i32, w, hh);
            ui.clipped(r, |ui| ui.cv.image(at, &p.px, p.w, p.h));
        }
        let text = match (&self.pic, &self.path) {
            (Ok(_), _) => String::new(),
            (Err(_), None) => "No pictures here yet. Screenshots (the Print key) end up in your Pictures folder.".into(),
            (Err(e), _) => e.clone(),
        };
        ui.text(r.inset(20), &text, Font::Ui, 15.0, th.dim, Align::Center);
        if let Some(s) = &self.said {
            let c = rect(r.x + (r.w - 300) / 2, r.bottom() - 50, 300, 34);
            ui.cv.round_rect(c, 8, th.card);
            ui.text(c, s, Font::Ui, 14.0, th.text, Align::Center);
        }

        let have = self.pic.is_ok();
        for (ic, name, a, on) in [
            ("arrow-left", "Previous", "prev", self.list.len() > 1),
            ("arrow-right", "Next", "next", self.list.len() > 1),
            ("zoom-out", "Smaller", "out", have),
            ("zoom-in", "Larger", "in", have),
            ("rotate-cw", "Turn", "turn", have),
        ] {
            let b = bar.cut_left(34);
            bar.cut_left(4);
            if ui.icon_button(b, ic, name, on) {
                act = match a {
                    "in" | "out" if self.zoom == 0.0 && a == "in" => {
                        self.zoom = 1.0;
                        ""
                    }
                    "in" => {
                        self.zoom = (self.zoom * 1.25).min(16.0);
                        ""
                    }
                    "out" => {
                        self.zoom *= 0.8;
                        if self.zoom < 0.15 {
                            self.zoom = 0.0;
                        }
                        ""
                    }
                    a => a,
                };
            }
        }
        let b = bar.cut_right(90);
        if ui.button_with(b, Some("folder-open"), "Open", Kind::Quiet, true) {
            act = "open";
        }
        let b = bar.cut_right(170);
        if ui.button_with(b, Some("monitor"), "Use as wallpaper", Kind::Quiet, have) {
            act = "paper";
        }
        if let (Ok(p), Some(f)) = (&self.pic, &self.path) {
            let size = std::fs::metadata(f).map_or(0, |m| m.len());
            ui.dim(bar.inset2(10, 0), &format!("{} × {}, {}", p.w, p.h, words::size(size)));
        }
        match act {
            "prev" => self.step(-1),
            "next" => self.step(1),
            "turn" => self.turn(),
            "fit" => self.zoom = 0.0,
            "open" => {
                let d = self.path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or(home().join("Pictures"));
                self.pick = Some(Pick::open(&d, KINDS));
            }
            "paper" => {
                let mut s = Settings::load();
                s.wallpaper = self.path.as_ref().unwrap().to_string_lossy().into_owned();
                self.said = Some(if s.save().is_ok() { "It is your wallpaper now" } else { "That could not be kept" }.into());
            }
            _ => {}
        }
        if let Some(p) = &mut self.pick {
            match p.ui(ui) {
                Some(Picked::Path(p)) => {
                    self.pick = None;
                    self.show(&p);
                }
                Some(Picked::Cancelled) => self.pick = None,
                None => {}
            }
        }
    }
}
