//! Behind the Bluetooth symbol on the taskbar: what is connected without a
//! cable, what is around to be connected, and why something does not work.

use crate::panels::{Do, PanelId};
use candor_core::bluetooth::{Ask, Bluetooth, Busy, Device, Failed, Kind as Sort, LOW, Question, Radio, Trouble, how_to_pair};
use candor_core::proto::{State, ToSteward};
use candor_ui::geom::{Rect, rect};
use candor_ui::text::{self, Font};
use candor_ui::theme::bar;
use candor_ui::ui::{Align, Kind, Ui, id_of};

/// What the panel remembers while it is open.
#[derive(Default)]
pub struct View {
    /// The device whose row is unfolded.
    chosen: Option<String>,
    code: String,
    /// What is only done after one more question, and that question.
    sure: Option<(Ask, &'static str)>,
    pub want: i32,
}

impl View {
    pub fn new(s: &State) -> View {
        View { want: 480, chosen: s.bluetooth.failed.as_ref().map(|f| f.id.clone()), ..Default::default() }
    }

    /// Something changed. True if the panel has to be opened for it.
    pub fn news(&mut self, old: &Bluetooth, new: &Bluetooth) -> bool {
        if let Some(c) = &self.chosen {
            // done, and there is nothing more to say about it
            let on = |b: &Bluetooth| b.device(c).is_some_and(|d| d.connected);
            if on(new) && !on(old) {
                self.chosen = None;
            }
        }
        let asks = |b: &Bluetooth| b.question.as_ref().map(|q| (q.id().to_string(), std::mem::discriminant(q)));
        if asks(new) != asks(old) {
            self.code.clear();
        }
        new.question.is_some() && asks(new) != asks(old)
    }
}

/// Whether nothing would be left to click with, if one or all of them went.
fn last_pointer(gone: Option<&str>) -> bool {
    std::fs::read_to_string("/proc/bus/input/devices").is_ok_and(|l| candor_core::bluetooth::last_pointer(&l, gone))
}

/// For the taskbar. PCs without Bluetooth do not get one.
pub fn symbol(b: &Bluetooth, ui: &mut Ui, r: Rect) {
    let faint = candor_ui::canvas::scale(bar::DIM, 90);
    let off = matches!(b.radio, Radio::Off | Radio::Blocked | Radio::Unusable(_));
    let on = b.connected().next().is_some();
    ui.icon(r, if off { "bluetooth-off" } else { "bluetooth" }, 17, if on { bar::DIM } else { faint });
}

pub fn draw(s: &State, ui: &mut Ui, v: &mut View, out: &mut Vec<Do>) {
    let th = ui.th;
    let full = ui.full();
    ui.cv.round_rect(full, 12, th.back);
    ui.cv.round_border(full, 12, 1.0, th.line);
    let b = &s.bluetooth;
    let mut tell = |a: Ask| out.push(Do::Tell(ToSteward::Bluetooth(a)));
    ui.scroll("devices", full.inset2(0, 1), v.want - 2, |ui, a| {
        let mut r = a.inset2(16, 0);
        r.h = 20000;
        let top = r.y;
        r.cut_top(12);
        let mut head = r.cut_top(30);
        if matches!(b.radio, Radio::On | Radio::Off | Radio::Starting) {
            let mut on = b.radio != Radio::Off;
            if ui.toggle(head.cut_right(44), "bluetooth", &mut on) {
                if !on && last_pointer(None) {
                    v.sure = Some((Ask::Switch(false), "The only mouse of this PC is connected this way. Once Bluetooth is off, you need another one to switch it on again."));
                } else {
                    tell(Ask::Switch(on));
                }
            }
        }
        ui.heading(head, "Bluetooth");
        r.cut_top(10);
        let say = |ui: &mut Ui, r: &mut Rect, text: &str| {
            let h = ui.para(*r, text, 14.0, th.text);
            r.cut_top(h + 14);
        };
        match &b.radio {
            Radio::None => say(ui, &mut r, "This PC has no Bluetooth. A small USB adapter adds it."),
            Radio::Unusable(why) => say(ui, &mut r, why),
            Radio::Blocked => say(ui, &mut r, "Bluetooth is switched off on the PC itself. Look for a small switch at the edge, or a key with an aerial or waves on it, often pressed together with Fn."),
            Radio::Off => say(ui, &mut r, "Bluetooth is off. Nothing can connect to this PC, and headphones, keyboards and mice that need it do nothing."),
            Radio::Starting | Radio::On => {
                // no longer true if the mouse has gone meanwhile, or there is another
                v.sure.take_if(|(ask, _)| !last_pointer(if let Ask::Forget(id) = ask { Some(id) } else { None }));
                if let Some((ask, text)) = v.sure.clone() {
                    let c = card(ui, &mut r, text, 0);
                    let label = if matches!(ask, Ask::Forget(_)) { "Forget it anyway" } else { "Switch off anyway" };
                    if let Some(yes) = answer(ui, c, (label, Kind::Normal), ("Cancel", Kind::Main)) {
                        v.sure = None;
                        if yes {
                            tell(ask);
                        }
                    }
                }
                if let Some(q) = &b.question {
                    question(q, b, ui, v, &mut r, &mut tell);
                }
                list(b, ui, v, &mut r, &mut tell);
            }
        }
        r.cut_top(8);
        // It only ever grows, or rows would move away from under the mouse.
        v.want = v.want.max(r.y - top + 2);
    });
    if ui.key().is_some_and(|k| k.key == candor_core::keys::Key::Escape) {
        out.push(Do::Hide(PanelId::Devices));
    }
}

/// A box for a question, with room for `more` below the text and for buttons
/// below that. Returns that room.
fn card(ui: &mut Ui, r: &mut Rect, text: &str, more: i32) -> Rect {
    let th = ui.th;
    let h = text::wrap(Font::Ui, 14.0, text, (r.w - 28) as f32).len() as i32 * text::line_height(14.0);
    let c = r.cut_top(h + 72 + more);
    r.cut_top(12);
    ui.cv.round_rect(c, 10, th.soft);
    let mut c = c.inset2(14, 12);
    ui.para(c.cut_top(h + 10), text, 14.0, th.text);
    c
}

/// The buttons below a question, and which one was pressed.
fn answer(ui: &mut Ui, mut c: Rect, yes: (&str, Kind), no: (&str, Kind)) -> Option<bool> {
    let mut foot = c.cut_top(34);
    let mut said = None;
    if !yes.0.is_empty() {
        if ui.button(foot.cut_right(Ui::button_width(yes.0)), yes.0, yes.1) {
            said = Some(true);
        }
        foot.cut_right(8);
    }
    if ui.button(foot.cut_right(Ui::button_width(no.0)), no.0, no.1) {
        said = Some(false);
    }
    said
}

/// Something that only a person can do or decide.
fn question(q: &Question, b: &Bluetooth, ui: &mut Ui, v: &mut View, r: &mut Rect, tell: &mut impl FnMut(Ask)) {
    let th = ui.th;
    let (name, sort) = b.device(q.id()).map_or(("It", Sort::Other), |d| (d.name.as_str(), d.kind));
    let (text, code, yes, no) = match q {
        Question::Same { code, .. } => (format!("Does “{name}” show this number, too? Then nobody else has got in between."), Some((code, None)), "Yes, the same", "No"),
        Question::Type { code, typed, .. } => (format!("Type this on “{name}”, then press Enter there."), Some((code, Some(*typed as usize))), "", "Cancel"),
        Question::Code { .. } => (format!("“{name}” wants to hear its code. It is printed on it or in its manual, and very often it is 0000 or 1234."), None, "Go on", "Cancel"),
        Question::Allow { .. } => (format!("“{name}” wants to connect to this PC. Was that you?"), None, "Yes", "No"),
    };
    let field = matches!(q, Question::Code { .. });
    let mut c = card(ui, r, &text, if code.is_some() { 52 } else { 0 } + if field { 46 } else { 0 });
    if let Some((code, typed)) = code {
        let line = c.cut_top(52);
        let n = code.chars().count() as i32;
        let mut x = line.x + (line.w - n * 30) / 2;
        for (i, d) in code.chars().enumerate() {
            let done = typed.is_some_and(|t| i < t);
            ui.text(rect(x, line.y, 30, 40), &d.to_string(), Font::Bold, 28.0, if done { th.good } else { th.text }, Align::Center);
            x += 30;
        }
    }
    let mut enter = false;
    if field {
        enter = ui.field("bluetooth-code", c.cut_top(36), &mut v.code, if sort.types() { "Its code" } else { "0000" }).done;
        c.cut_top(10);
    }
    match answer(ui, c, (yes, Kind::Main), (no, Kind::Normal)).or(enter.then_some(true)) {
        Some(true) if field => tell(Ask::Code(if v.code.is_empty() { "0000".into() } else { v.code.clone() })),
        Some(yes) => tell(Ask::Answer(yes)),
        None => {}
    }
}

fn list(b: &Bluetooth, ui: &mut Ui, v: &mut View, r: &mut Rect, tell: &mut impl FnMut(Ask)) {
    let th = ui.th;
    let mut devices = b.devices.clone();
    // what failed may no longer be around, and there still is something to say
    if let Some(f) = b.failed.as_ref().filter(|f| b.device(&f.id).is_none()) {
        devices.push(Device { id: f.id.clone(), name: f.name.clone(), kind: f.kind, ..Default::default() });
    }
    let title = |ui: &mut Ui, r: &mut Rect, words: &str| {
        ui.text(r.cut_top(22), words, Font::Bold, 13.5, th.dim, Align::Left);
        r.cut_top(2);
    };
    let (known, found): (Vec<Device>, Vec<Device>) = devices.into_iter().partition(|d| d.paired);
    if !known.is_empty() {
        title(ui, r, "Yours");
        for d in &known {
            row(d, b, ui, v, r, tell);
        }
        r.cut_top(8);
        ui.line(r.cut_top(1));
        r.cut_top(10);
    }
    title(ui, r, "Around you");
    for d in &found {
        row(d, b, ui, v, r, tell);
    }
    if found.is_empty() {
        ui.dim(r.cut_top(26), if b.radio == Radio::Starting { "Waking up Bluetooth…" } else { "Looking for devices…" });
    }
    r.cut_top(8);
    let help = format!("Not in the list? {}", how_to_pair(Sort::Headphones));
    let h = ui.para(*r, &help, 13.0, th.dim);
    r.cut_top(h + 4);
}

fn percent(d: &Device) -> Option<String> {
    Some(format!("{}%", d.battery?))
}

fn row(d: &Device, b: &Bluetooth, ui: &mut Ui, v: &mut View, r: &mut Rect, tell: &mut impl FnMut(Ask)) {
    let th = ui.th;
    let failed = b.failed.as_ref().filter(|f| f.id == d.id);
    let open = v.chosen.as_ref() == Some(&d.id);
    let at = *r;
    let remark = remark(d, failed).filter(|_| d.busy.is_none() || b.question.is_none());
    let words_height = |w: i32| remark.as_ref().map_or(0, |t| text::wrap(Font::Ui, 13.5, &t.0, w as f32).len() as i32 * text::line_height(13.5) + 10);
    let refused = d.kind.refusal().is_some() && !d.paired;
    let used = if open { 44 + words_height(at.w - 24) + if refused { 4 } else { 46 } } else { 44 };
    if open {
        ui.card(rect(at.x, at.y, at.w, used));
    }
    let line = rect(at.x, at.y, at.w, 44);
    if ui.row(id_of(("device", &d.id)), line, open).click {
        v.chosen = (!open).then(|| d.id.clone());
    }
    let ink = if d.connected { th.accent } else if refused { th.dim } else { th.text };
    ui.icon(rect(line.x + 12, line.y, 24, 44), d.kind.icon(), 20, ink);
    let mut words = rect(line.x + 48, line.y, line.w - 60, 44);
    let (state, color) = match d.busy {
        Some(Busy::Pairing) => ("Getting to know it…", th.dim),
        Some(Busy::Connecting) => ("Connecting…", th.dim),
        Some(Busy::Leaving) => ("Disconnecting…", th.dim),
        None if d.connected => ("Connected", th.good),
        None if failed.is_some() => ("Did not work", th.trouble),
        None => ("", th.dim),
    };
    let mut right = |ui: &mut Ui, s: &str, color| {
        let w = text::measure(Font::Ui, 13.0, s).ceil() as i32;
        ui.text(words.cut_right(w), s, Font::Ui, 13.0, color, Align::Right);
        words.cut_right(8);
    };
    if !state.is_empty() {
        right(ui, state, color);
    }
    if let Some(p) = percent(d) {
        right(ui, &p, if d.battery <= Some(LOW) { th.trouble } else { th.dim });
    }
    ui.text(words, &d.name, if d.connected { Font::Bold } else { Font::Ui }, 14.5, th.text, Align::Left);
    if open {
        let mut c = rect(at.x + 12, at.y + 44, at.w - 24, used - 44);
        if let Some((text, bad)) = &remark {
            let h = ui.para(c, text, 13.5, if *bad { th.trouble } else { th.dim });
            c.cut_top(h + 10);
        }
        if !refused {
            let mut foot = c.cut_top(34);
            let lost = failed.is_some_and(|f| f.why == Trouble::Forgotten);
            if d.connected || d.busy.is_some() {
                let label = if d.connected { "Disconnect" } else { "Stop" };
                if ui.button_with(foot.cut_right(110), None, label, Kind::Normal, d.busy != Some(Busy::Leaving)) {
                    tell(Ask::Disconnect(d.id.clone()));
                }
            } else if !lost {
                let free = !b.devices.iter().any(|d| d.busy.is_some());
                if ui.button_with(foot.cut_right(110), None, "Connect", Kind::Main, free) {
                    tell(Ask::Connect(d.id.clone()));
                }
            }
            foot.cut_right(8);
            if d.paired && ui.button_with(foot.cut_right(84), None, "Forget", if lost { Kind::Main } else { Kind::Normal }, true) {
                if d.connected && last_pointer(Some(&d.id)) {
                    v.sure = Some((Ask::Forget(d.id.clone()), "This is the only mouse of this PC. To connect it again, you need another one."));
                } else {
                    tell(Ask::Forget(d.id.clone()));
                }
            }
        }
    }
    r.cut_top(used + if open { 6 } else { 2 });
}

/// What there is to say about a device, and whether it is bad news.
fn remark(d: &Device, failed: Option<&Failed>) -> Option<(String, bool)> {
    if let Some(f) = failed.filter(|_| d.busy.is_none() && !d.connected) {
        return Some((f.words(), true));
    }
    if let Some(no) = d.kind.refusal().filter(|_| !d.paired) {
        return Some((no.into(), false));
    }
    match d {
        _ if d.busy == Some(Busy::Pairing) => Some(("If it asks for something, or a light blinks on it, press its button.".into(), false)),
        _ if d.connected => {
            let mut v = vec![];
            if let Some(p) = d.battery {
                v.push(format!("It says that its battery is at {p}%."));
            }
            if d.kind.sounds() {
                v.push("Where sound comes out and how loud it is, you find behind the speaker symbol.".into());
            }
            (!v.is_empty()).then(|| (v.join(" "), false))
        }
        _ if d.paired && d.kind.sounds() => Some(("Switch it on, and it usually connects by itself. If it went to a phone instead, disconnect it there.".into(), false)),
        _ if d.paired => Some(("It connects by itself as soon as you use it.".into(), false)),
        _ if d.kind == Sort::Other => Some(("It does not say what it is. Candor can use headphones, speakers, keyboards, mice and drawing tablets.".into(), false)),
        _ if d.bars == 1 => Some(("Its signal is weak from here. Move it closer first.".into(), false)),
        _ => None,
    }
}
