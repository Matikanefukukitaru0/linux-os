//! Put Candor on this PC. Says plainly what will be lost before anything is.

use candor_core::proto::{Disk, FromSteward, Link, ToSteward};
use candor_core::words;
use candor_ui::client::App;
use candor_ui::geom::Rect;
use candor_ui::text::Font;
use candor_ui::ui::{id_of, Align, Kind, Ui};
use std::os::fd::RawFd;
use std::time::Instant;

enum Step {
    Choose,
    Sure,
    Working { done: f32, text: String, since: Instant },
    Done(Option<String>),
}

pub struct Install {
    link: Option<Link>,
    disks: Option<Vec<Disk>>,
    picked: Option<String>,
    understood: bool,
    step: Step,
}

impl Install {
    pub fn new() -> Self {
        let mut link = Link::connect().ok();
        if let Some(l) = &mut link {
            l.send(&ToSteward::Disks);
        }
        Install { link, disks: None, picked: None, understood: false, step: Step::Choose }
    }

    fn tell(&mut self, m: ToSteward) {
        if let Some(l) = &mut self.link {
            l.send(&m);
        }
    }

    fn disk(&self) -> Option<&Disk> {
        self.disks.as_ref()?.iter().find(|d| Some(&d.device) == self.picked.as_ref())
    }
}

fn foot(r: &mut Rect) -> Rect {
    let f = r.cut_bottom(36);
    r.cut_bottom(14);
    f
}

impl App for Install {
    fn id(&self) -> &'static str {
        "install"
    }
    fn title(&self) -> String {
        "Install Candor".into()
    }
    fn size(&self) -> (i32, i32) {
        (620, 500)
    }
    fn min_size(&self) -> (i32, i32) {
        (540, 440)
    }
    fn fds(&self) -> Vec<(RawFd, bool)> {
        self.link.iter().map(|l| (l.fd(), l.wants_write())).collect()
    }
    fn ready(&mut self) -> bool {
        let Some(l) = &mut self.link else { return false };
        l.flush();
        for m in l.receive::<FromSteward>() {
            match m {
                FromSteward::Disks(d) => {
                    // the obvious choice, if there is one
                    let good: Vec<&Disk> = d.iter().filter(|d| d.problem.is_none() && !d.removable).collect();
                    if let ([one], true) = (&good[..], self.picked.is_none()) {
                        self.picked = Some(one.device.clone());
                    }
                    self.disks = Some(d);
                }
                FromSteward::InstallStep { done, text } => {
                    let since = if let Step::Working { since, .. } = self.step { since } else { Instant::now() };
                    self.step = Step::Working { done, text, since };
                }
                FromSteward::InstallEnd { error } => self.step = Step::Done(error),
                _ => {}
            }
        }
        if l.closed {
            self.link = None;
            if matches!(self.step, Step::Working { .. }) {
                self.step = Step::Done(Some("The connection to the steward was lost. The disk may be half finished; please start again.".into()));
            }
        }
        true
    }
    fn closing(&mut self) -> bool {
        !matches!(self.step, Step::Working { .. })
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full().inset(28);
        let head = r.cut_top(36);
        let title = |ui: &mut Ui, t: &str| ui.text(head, t, Font::Bold, 23.0, th.text, Align::Left);
        match &self.step {
            Step::Choose => {
                title(ui, "Where should Candor live?");
                let used = ui.para(r, "Candor takes over the whole disk you choose. Your files and settings from this session come along.", 14.5, th.text);
                r.cut_top(used + 14);
                let mut f = foot(&mut r);
                let ok = self.disk().is_some_and(|d| d.problem.is_none());
                if ui.button_with(f.cut_right(120), None, "Continue", Kind::Main, ok) {
                    self.step = Step::Sure;
                    self.understood = false;
                    return;
                }
                f.cut_right(8);
                if ui.button_with(f.cut_left(130), Some("refresh-cw"), "Look again", Kind::Quiet, true) {
                    self.tell(ToSteward::Disks);
                }
                let Some(disks) = self.disks.clone() else {
                    ui.dim(r.cut_top(30), if self.link.is_some() { "Looking for disks…" } else { "The steward does not answer. Try restarting the PC." });
                    return;
                };
                if disks.is_empty() {
                    ui.dim(r.cut_top(30), "No disks were found in this PC.");
                }
                ui.scroll("disks", r, disks.len() as i32 * 88, |ui, mut c| {
                    for d in &disks {
                        let mut row = c.cut_top(80);
                        c.cut_top(8);
                        let on = self.picked.as_ref() == Some(&d.device);
                        let good = d.problem.is_none();
                        ui.card(row);
                        if good && ui.item(id_of(("disk", &d.device)), row, on).click {
                            self.picked = Some(d.device.clone());
                        }
                        if on {
                            ui.cv.round_border(row, 10, 2.0, th.accent);
                        }
                        row = row.inset2(14, 9);
                        let i = row.cut_left(40);
                        ui.icon(i, if d.removable { "usb" } else { "hard-drive" }, 28, if good { th.accent } else { th.dim });
                        row.cut_left(12);
                        let mut a = row.cut_top(22);
                        let size = a.cut_right(90);
                        ui.text(a, &d.name, Font::Bold, 15.0, if good { th.text } else { th.dim }, Align::Left);
                        ui.text(size, &words::size(d.size), Font::Bold, 14.0, th.text, Align::Right);
                        let what = match (&d.problem, d.contents.is_empty()) {
                            (Some(p), _) => p.clone(),
                            (_, true) => "Looks empty".into(),
                            _ => format!("Now on it: {}", d.contents.join("; ")),
                        };
                        ui.para(row, &what, 13.0, th.dim);
                    }
                });
            }
            Step::Sure => {
                let Some(d) = self.disk().cloned() else {
                    self.step = Step::Choose;
                    return;
                };
                title(ui, "Everything on it will be erased");
                let mut c = r.cut_top(150);
                ui.cv.round_rect(c, 10, th.trouble_soft);
                c = c.inset(16);
                ui.text(c.cut_top(24), &format!("{}, {}", d.name, words::size(d.size)), Font::Bold, 15.5, th.text, Align::Left);
                c.cut_top(6);
                let text = if d.contents.is_empty() {
                    "Nothing was recognised on this disk. If there is something on it after all, it will be gone, and nobody can bring it back.".to_string()
                } else {
                    format!("This will be gone, and nobody can bring it back: {}.", d.contents.join("; "))
                };
                ui.para(c, &text, 14.5, th.text);
                r.cut_top(18);
                let mut l = r.cut_top(30);
                ui.toggle(l.cut_left(46), "understood", &mut self.understood);
                l.cut_left(12);
                ui.label(l, "I have copies of everything I want to keep");
                let mut f = foot(&mut r);
                let word = "Erase and install";
                if ui.button_with(f.cut_right(Ui::button_width(word)), None, word, Kind::Danger, self.understood) {
                    self.tell(ToSteward::Install { disk: d.device });
                    self.step = Step::Working { done: 0.0, text: "Starting".into(), since: Instant::now() };
                    return;
                }
                f.cut_right(8);
                if ui.button(f.cut_right(90), "Back", Kind::Normal) {
                    self.step = Step::Choose;
                }
            }
            Step::Working { done, text, since } => {
                title(ui, "Installing Candor");
                r.cut_top(20);
                ui.label(r.cut_top(26), &format!("{text}…"));
                r.cut_top(4);
                ui.progress(r.cut_top(12), *done);
                r.cut_top(8);
                ui.dim(r.cut_top(22), &format!("Started {}. Please leave the PC on.", words::ago(since.elapsed().as_secs_f64())));
            }
            Step::Done(None) => {
                title(ui, "Candor is installed");
                r.cut_top(8);
                ui.para(r, "Every byte was read back and checked. Press Restart, and take out the stick or disc when the screen goes dark.", 14.5, th.text);
                let mut f = foot(&mut r);
                if ui.button(f.cut_right(120), "Restart", Kind::Main) {
                    self.tell(ToSteward::Restart);
                }
                f.cut_right(8);
                if ui.button(f.cut_right(90), "Later", Kind::Normal) {
                    ui.close();
                }
            }
            Step::Done(Some(e)) => {
                title(ui, "It did not work");
                r.cut_top(8);
                ui.para(r, &e.clone(), 14.5, th.text);
                let mut f = foot(&mut r);
                if ui.button(f.cut_right(120), "Start over", Kind::Main) {
                    self.step = Step::Choose;
                    self.picked = None;
                    self.tell(ToSteward::Disks);
                }
            }
        }
    }
}
