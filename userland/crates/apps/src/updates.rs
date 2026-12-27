//! Settings > Updates: which version this is, whether there is a newer one,
//! how this one does compared with the one before, and the way back.

use candor_core::proto::{FromSteward, Link, ToSteward};
use candor_core::settings::Settings;
use candor_core::update::{Ask, Stage, Updates, Verdict, Version};
use candor_core::{clock, words};
use candor_ui::geom::{rect, Rect};
use candor_ui::text::{self, Font};
use candor_ui::ui::{Align, Kind, Ui};

#[derive(Default)]
pub struct Page {
    link: Option<Link>,
    u: Option<Updates>,
    /// Going back is asked about first.
    sure: bool,
    height: i32,
}

impl Page {
    /// Only while somebody looks at it.
    pub fn attend(&mut self, there: bool) {
        if !there {
            *self = Page::default();
        } else if self.link.is_none() {
            self.link = Link::connect().ok();
            if let Some(l) = &mut self.link {
                l.send(&ToSteward::Watch);
                l.flush();
            }
        }
    }

    pub fn fd(&self) -> Option<i32> {
        self.link.as_ref().map(|l| l.fd())
    }

    pub fn read(&mut self) -> bool {
        let Some(l) = &mut self.link else { return false };
        let mut news = false;
        for m in l.receive::<FromSteward>() {
            if let FromSteward::State(s) = m {
                news |= self.u.as_ref() != Some(&s.updates);
                self.u = Some(s.updates);
            }
        }
        if l.closed {
            self.link = None;
        }
        news
    }

    fn send(&mut self, m: ToSteward) {
        if let Some(l) = &mut self.link {
            l.send(&m);
            l.flush();
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, r: Rect, s: &mut Settings) -> bool {
        let Some(u) = self.u.clone() else {
            ui.dim(rect(r.x, r.y, r.w, 26), if self.link.is_some() { "One moment…" } else { "The steward does not answer." });
            return false;
        };
        let mut any = false;
        let mut sent = None;
        let height = self.height;
        ui.scroll("updates", r, height, |ui, c| {
            // room for the scroll bar, so that nothing jumps when it comes
            let mut c = rect(c.x, c.y, c.w - 14, c.h.max(height));
            let top = c.y;
            self.page(ui, &mut c, &u, s, &mut any, &mut sent);
            self.height = c.y - top;
        });
        if let Some(m) = sent {
            self.send(m);
        }
        any
    }

    fn page(&mut self, ui: &mut Ui, r: &mut Rect, u: &Updates, s: &mut Settings, any: &mut bool, sent: &mut Option<ToSteward>) {
        let th = ui.th;
        ui.text(r.cut_top(36), &format!("Candor {}", u.now.name), Font::Bold, 26.0, th.text, Align::Left);
        r.cut_top(4);
        words(ui, r, &u.words(), th.text);
        if let (Stage::Nothing, Some(t), None) = (&u.stage, u.looked, u.cannot) {
            words(ui, r, &format!("Candor looked {}, and looks about once a day.", words::ago((clock::now() - t).max(0) as f64)), th.dim);
        }
        let bar = match &u.stage {
            Stage::Fetching { done, of, .. } => Some(*done as f32 / (*of).max(1) as f32),
            Stage::Writing { done, .. } => Some(*done),
            _ => None,
        };
        if let Some(d) = bar {
            r.cut_top(6);
            ui.progress(r.cut_top(8), d);
        }
        if let Some(t) = &u.trouble {
            words(ui, r, t, th.trouble);
        }
        let button = match &u.stage {
            Stage::Nothing if u.cannot.is_none() => Some(("Look now", Kind::Normal, ToSteward::Update(Ask::Look))),
            Stage::Found { .. } => Some(("Get it", Kind::Main, ToSteward::Update(Ask::Fetch))),
            Stage::Ready { .. } => Some(("Restart now", Kind::Main, ToSteward::Restart)),
            Stage::GoingBack { .. } => Some(("Stay with this one", Kind::Normal, ToSteward::Update(Ask::Stay))),
            _ => None,
        };
        if let Some((label, kind, m)) = button {
            r.cut_top(10);
            let mut row = r.cut_top(34);
            if ui.button(row.cut_left(Ui::button_width(label)), label, kind) {
                *sent = Some(m);
            }
            if matches!(u.stage, Stage::GoingBack { .. }) {
                row.cut_left(10);
                if ui.button(row.cut_left(Ui::button_width("Restart now")), "Restart now", Kind::Main) {
                    *sent = Some(ToSteward::Restart);
                }
            }
        }
        r.cut_top(14);

        // what comes, or what came
        let next = match &u.stage {
            Stage::Found { version, .. } | Stage::Fetching { version, .. } | Stage::Writing { version, .. } | Stage::Ready { version } => Some(version),
            _ => None,
        };
        for v in next.into_iter().chain([&u.now]) {
            changes(ui, r, v);
        }

        if !u.compared.is_empty() {
            let before = u.other.as_ref().map_or(String::new(), |v| v.name.clone());
            title(ui, r, "On this PC, measured");
            let card = r.cut_top(12 + 26 * (u.compared.len() as i32 + 1));
            ui.card(card);
            let mut c = card.inset2(14, 6);
            let mut line = |cells: [(&str, Font, candor_ui::canvas::Color); 4]| {
                let mut l = c.cut_top(26);
                for ((t, f, col), w) in cells.into_iter().zip([190, 110, 110, 90]) {
                    ui.text(l.cut_left(w), t, f, 13.5, col, Align::Left);
                }
            };
            line([("", Font::Ui, th.dim), ("Now", Font::Ui, th.dim), (&format!("With {before}"), Font::Ui, th.dim), ("", Font::Ui, th.dim)]);
            for x in &u.compared {
                let (say, col) = match x.verdict {
                    Verdict::Same => ("the same", th.dim),
                    Verdict::Better => ("better", th.good),
                    Verdict::Worse => ("worse", th.trouble),
                };
                line([(&x.what, Font::Ui, th.text), (&x.now, Font::Bold, th.text), (&x.before, Font::Ui, th.text), (say, Font::Bold, col)]);
            }
            r.cut_top(14);
        }

        if u.cannot.is_none() {
            let text = "They are fetched while you work, and take over the next time you switch on. Candor never restarts by itself. If the internet comes from a phone, it asks first";
            *any |= crate::settings::row(ui, r, "Get new versions without asking", text, &mut s.updates);
        }
        let back = u.other.as_ref().filter(|_| matches!(u.stage, Stage::Nothing | Stage::Found { .. }));
        if let Some(v) = back {
            r.cut_top(6);
            title(ui, r, &format!("Candor {} is still on this PC", v.name));
            if self.sure {
                let after = if v.newer_than(&u.now.name) { String::new() } else { format!(" Candor {} is not offered again, but the one after it is.", u.now.name) };
                words(ui, r, &format!("Candor {} then takes over at the next start. Your files and settings stay as they are.{after}", v.name), th.text);
                r.cut_top(6);
                let mut row = r.cut_top(34);
                let label = format!("Change to {}", v.name);
                if ui.button(row.cut_left(Ui::button_width(&label)), &label, Kind::Main) {
                    *sent = Some(ToSteward::Update(Ask::Back));
                    self.sure = false;
                }
                row.cut_left(10);
                if ui.button(row.cut_left(Ui::button_width("Cancel")), "Cancel", Kind::Normal) {
                    self.sure = false;
                }
            } else {
                let text = if v.newer_than(&u.now.name) { "You went back from it, and can change your mind." } else { "If something worked better before, you can return to it." };
                words(ui, r, &format!("{text} Your files stay as they are."), th.dim);
                r.cut_top(6);
                let label = if v.newer_than(&u.now.name) { "Change to it…" } else { "Go back…" };
                if ui.button(r.cut_top(34).cut_left(Ui::button_width(label)), label, Kind::Normal) {
                    self.sure = true;
                }
            }
        } else {
            self.sure = false;
        }
        r.cut_top(8);
    }
}

fn words(ui: &mut Ui, r: &mut Rect, s: &str, c: candor_ui::canvas::Color) {
    let lines = text::wrap(Font::Ui, 14.0, s, r.w as f32).len() as i32;
    let at = r.cut_top(lines * text::line_height(14.0) + 4);
    ui.para(at, s, 14.0, c);
}

fn title(ui: &mut Ui, r: &mut Rect, t: &str) {
    let c = r.cut_top(28);
    ui.text(rect(c.x, c.y, c.w, 22), t, Font::Bold, 15.0, ui.th.text, Align::Left);
}

fn changes(ui: &mut Ui, r: &mut Rect, v: &Version) {
    if v.changes.is_empty() {
        return;
    }
    title(ui, r, &format!("New in {}", v.name));
    for c in &v.changes {
        let lines = text::wrap(Font::Ui, 14.0, c, (r.w - 18) as f32).len() as i32;
        let mut at = r.cut_top(lines * text::line_height(14.0) + 5);
        let dot = at.cut_left(18);
        ui.cv.round_rect(rect(dot.x + 3, dot.y + 8, 5, 5), 2, ui.th.accent);
        ui.para(at, c, 14.0, ui.th.text);
    }
    r.cut_top(12);
}
