//! "Save as" and "Open": a small dialog inside the app's own window.

use candor_core::settings::home;
use candor_ui::text::Font;
use candor_ui::ui::{id_of, Align, Kind, Ui};
use std::path::{Path, PathBuf};

pub struct Pick {
    saving: bool,
    dir: PathBuf,
    name: String,
    list: Vec<(String, bool)>,
    /// Endings to show when opening; empty means everything.
    kinds: &'static [&'static str],
    replace: bool,
    fresh: bool,
}

pub enum Picked {
    Path(PathBuf),
    Cancelled,
}

/// Places to start from: name, icon, folder.
pub fn places() -> Vec<(String, &'static str, PathBuf)> {
    let h = home();
    let mut v = vec![
        ("Desktop".to_string(), "monitor", h.join("Desktop")),
        ("Documents".into(), "file-text", h.join("Documents")),
        ("Downloads".into(), "download", h.join("Downloads")),
        ("Music".into(), "music", h.join("Music")),
        ("Pictures".into(), "image", h.join("Pictures")),
    ];
    let mut m: Vec<_> = std::fs::read_dir("/media").map(|d| d.flatten().collect()).unwrap_or_default();
    m.sort_by_key(|e| e.file_name());
    v.extend(m.into_iter().map(|e| (e.file_name().to_string_lossy().into_owned(), "usb", e.path())));
    v
}

impl Pick {
    pub fn save(dir: &Path, name: &str) -> Pick {
        Pick::new(true, dir, name, &[])
    }
    pub fn open(dir: &Path, kinds: &'static [&'static str]) -> Pick {
        Pick::new(false, dir, "", kinds)
    }

    fn new(saving: bool, dir: &Path, name: &str, kinds: &'static [&'static str]) -> Pick {
        let mut p = Pick { saving, dir: dir.into(), name: name.into(), list: vec![], kinds, replace: false, fresh: true };
        p.go(dir.into());
        p
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    fn go(&mut self, dir: PathBuf) {
        self.dir = dir;
        self.list = std::fs::read_dir(&self.dir)
            .map(|d| d.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir())).collect())
            .unwrap_or_default();
        let kinds = self.kinds;
        self.list.retain(|(n, dir)| {
            let end = n.rsplit('.').next().unwrap_or("").to_lowercase();
            !n.starts_with('.') && (*dir || kinds.is_empty() || kinds.contains(&end.as_str()))
        });
        self.list.sort_by_key(|(n, dir)| (!dir, n.to_lowercase()));
    }

    /// Draw it on top of everything. `Some` when the user is done with it.
    pub fn ui(&mut self, ui: &mut Ui) -> Option<Picked> {
        let mut out = None;
        ui.dialog(620, 440, |ui, mut r| {
            let th = ui.th;
            let head = r.cut_top(28);
            ui.heading(head, if self.saving { "Save as" } else { "Open" });
            r.cut_top(8);
            let mut foot = r.cut_bottom(34);
            r.cut_bottom(10);
            if self.saving {
                let mut f = r.cut_bottom(34);
                r.cut_bottom(10);
                let l = f.cut_left(60);
                ui.label(l, "Name");
                if std::mem::take(&mut self.fresh) {
                    let stem = self.name.rfind('.').unwrap_or(self.name.len());
                    ui.focus_field("pick-name", &self.name.clone(), stem);
                }
                let t = ui.field("pick-name", f, &mut self.name, "Give it a name");
                if t.done {
                    out = self.finish();
                }
                if t.cancelled {
                    out = Some(Picked::Cancelled);
                }
            }
            let mut side = r.cut_left(150);
            r.cut_left(10);
            for (name, ic, path) in places() {
                let mut row = side.cut_top(32);
                if ui.item(id_of(("place", &path)), row, self.dir == path).click {
                    self.go(path);
                }
                let i = row.cut_left(32);
                ui.icon(i, ic, 17, th.dim);
                ui.label(row, &name);
            }
            let mut top = r.cut_top(30);
            let up = top.cut_left(30);
            let can = self.dir != home() && self.dir.parent().is_some_and(|p| p != Path::new("/"));
            if ui.icon_button(up, "arrow-up", "Up", can) {
                if let Some(p) = self.dir.parent().map(Path::to_path_buf) {
                    self.go(p);
                }
            }
            top.cut_left(6);
            ui.dim(top, &self.dir.to_string_lossy());
            r.cut_top(4);
            ui.card(r);
            let area = r.inset(4);
            let list = self.list.clone();
            let mut into = None;
            ui.scroll("pick", area, list.len() as i32 * 30, |ui, mut c| {
                for (n, dir) in &list {
                    let mut row = c.cut_top(30);
                    let h = ui.item(id_of(("pick", n)), row, *n == self.name);
                    let i = row.cut_left(32);
                    ui.icon(i, if *dir { "folder" } else { "file" }, 17, if *dir { candor_ui::canvas::rgb(0xE0A02B) } else { th.dim });
                    ui.label(row, n);
                    if *dir && (h.double || (h.click && self.saving)) {
                        into = Some(self.dir.join(n));
                    } else if h.click && !*dir {
                        self.name = n.clone();
                    }
                    if h.double && !*dir {
                        out = Some(Picked::Path(self.dir.join(n)));
                    }
                }
            });
            if list.is_empty() {
                ui.text(area, "Nothing here yet", Font::Ui, 14.0, th.dim, Align::Center);
            }
            if let Some(d) = into {
                self.go(d);
            }
            let word = if self.saving { "Save" } else { "Open" };
            let b = foot.cut_right(100);
            if ui.button_with(b, None, word, Kind::Main, !self.name.trim().is_empty()) {
                out = self.finish();
            }
            foot.cut_right(8);
            let b = foot.cut_right(100);
            if ui.button(b, "Cancel", Kind::Normal) || ui.shortcut(candor_core::keys::Key::Escape, false, false) {
                out = Some(Picked::Cancelled);
            }
        });
        if self.replace {
            let mut done = None;
            ui.dialog(400, 170, |ui, mut r| {
                let h = r.cut_top(28);
                ui.heading(h, "Replace it?");
                r.cut_top(6);
                ui.para(r, &format!("There is already something called “{}” here. Replacing it cannot be undone.", self.name.trim()), 14.0, ui.th.text);
                let mut f = r.cut_bottom(34);
                let b = f.cut_right(100);
                if ui.button(b, "Replace", Kind::Danger) {
                    done = Some(true);
                }
                f.cut_right(8);
                let b = f.cut_right(100);
                if ui.button(b, "Go back", Kind::Normal) {
                    done = Some(false);
                }
            });
            match done {
                Some(true) => return Some(Picked::Path(self.dir.join(self.name.trim()))),
                Some(false) => self.replace = false,
                None => {}
            }
            return None;
        }
        out
    }

    fn finish(&mut self) -> Option<Picked> {
        let n = self.name.trim();
        if n.is_empty() || n.contains('/') {
            return None;
        }
        let p = self.dir.join(n);
        if self.saving && p.exists() {
            self.replace = true;
            return None;
        }
        Some(Picked::Path(p))
    }
}
