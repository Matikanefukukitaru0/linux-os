//! Behind the network symbol on the taskbar: the way to the internet, step by
//! step, and the Wi-Fi networks to choose from.

use crate::panels::{Do, PanelId};
use candor_core::net::{Join, Lock, Radio, Reach, Secret, Spot, Trouble, Wifi, WifiAsk, hex, password_problem};
use candor_core::proto::{Network, State, ToSteward};
use candor_ui::canvas::Color;
use candor_ui::geom::{Rect, rect};
use candor_ui::text::{self, Font};
use candor_ui::theme::bar;
use candor_ui::ui::{Align, Kind, Ui, id_of};

/// What the panel remembers while it is open.
#[derive(Default)]
pub struct View {
    /// The network whose row is unfolded.
    chosen: Option<String>,
    password: String,
    reveal: bool,
    /// Opened because a password is needed: the next key is part of it.
    eager: bool,
    /// Typing the name of a network that hides.
    other: bool,
    name: String,
    /// Rows stay where they are while someone is about to click one.
    order: Vec<String>,
    pub want: i32,
}

impl View {
    pub fn new(s: &State) -> View {
        let mut v = View { want: 420, ..Default::default() };
        if let Some(f) = &s.wifi.failed {
            v.chosen = Some(f.id.clone());
            v.eager = true;
        }
        v
    }

    /// Something changed while the panel may be open.
    pub fn news(&mut self, old: &Wifi, new: &Wifi) {
        let now = new.joined().map(|j| j.0);
        // done, unless we only fell back to another network
        if now.is_some() && now != old.joined().map(|j| j.0) && new.failed.is_none() {
            *self = View { want: self.want, order: std::mem::take(&mut self.order), ..Default::default() };
        }
    }
}

fn wave(bars: u8) -> &'static str {
    match bars {
        4.. => "wifi",
        3 => "wifi-high",
        2 => "wifi-low",
        _ => "wifi-zero",
    }
}

/// The strength as part of the full symbol, so that it reads as "2 of 4".
fn strength(ui: &mut Ui, r: Rect, size: i32, bars: u8, faint: Color, color: Color) {
    ui.icon(r, "wifi", size, faint);
    ui.icon(r, wave(bars), size, color);
}

/// For the taskbar.
pub fn symbol(s: &State, ui: &mut Ui, r: Rect) {
    let faint = candor_ui::canvas::scale(bar::DIM, 90);
    match (&s.cable, &s.wifi.join, &s.wifi.radio) {
        (Network::Connected { .. } | Network::Connecting, ..) => ui.icon(r, "ethernet-port", 17, bar::DIM),
        (_, Join::Joined { bars, .. }, _) => strength(ui, r, 18, *bars, faint, bar::DIM),
        (_, Join::Trying { .. }, _) => ui.icon(r, "wifi", 18, faint),
        (_, _, Radio::On | Radio::Starting) => ui.icon(r, "wifi", 18, faint),
        (_, _, Radio::Off | Radio::Blocked | Radio::Unusable(_)) => ui.icon(r, "wifi-off", 18, faint),
        _ => ui.icon(r, "unplug", 17, faint),
    }
    if !matches!(s.reach, Reach::Unknown | Reach::Online) {
        let c = rect(r.x + r.w / 2 + 2, r.y + r.h / 2 - 1, 11, 11);
        ui.cv.round_rect(c, 5, bar::TROUBLE);
        ui.text(c, "!", Font::Bold, 10.0, bar::BACK, Align::Center);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Unknown,
    Busy,
    Good,
    Bad,
}

/// How each part of the way is doing: to the network, to the router, beyond.
fn steps(s: &State) -> [Step; 3] {
    let cable = matches!(s.cable, Network::Connected { .. } | Network::Connecting);
    let first = match &s.wifi.join {
        _ if cable => Step::Good,
        Join::Joined { .. } => Step::Good,
        Join::Trying { .. } => Step::Busy,
        Join::Idle if s.wifi.failed.is_some() => Step::Bad,
        Join::Idle => Step::Unknown,
    };
    if first != Step::Good {
        return [first, Step::Unknown, Step::Unknown];
    }
    let (router, beyond) = match s.reach {
        Reach::Unknown => (Step::Busy, Step::Unknown),
        Reach::NoAddress | Reach::NoRouter => (Step::Bad, Step::Unknown),
        Reach::NoInternet | Reach::NoNames | Reach::SignIn => (Step::Good, Step::Bad),
        Reach::Online => (Step::Good, Step::Good),
    };
    [first, router, beyond]
}

fn way(s: &State, ui: &mut Ui, r: Rect) {
    let th = ui.th;
    let cable = matches!(s.cable, Network::Connected { .. } | Network::Connecting);
    let name = match &s.wifi.join {
        _ if cable => "Cable".to_string(),
        Join::Joined { name, .. } | Join::Trying { name, .. } => name.clone(),
        Join::Idle => s.wifi.failed.as_ref().map_or("Wi-Fi".into(), |f| f.name.clone()),
    };
    let steps = steps(s);
    let nodes = [
        ("monitor", "This PC", Step::Good),
        (if cable { "cable" } else { "wifi" }, name.as_str(), steps[0]),
        ("router", "Router", steps[1]),
        ("globe", "Internet", steps[2]),
    ];
    let w = r.w / 4;
    let color = |s: Step| match s {
        Step::Good => (th.good, th.good_soft),
        Step::Bad => (th.trouble, th.trouble_soft),
        Step::Busy | Step::Unknown => (th.dim, th.press),
    };
    for (i, (ic, label, step)) in nodes.into_iter().enumerate() {
        let c = rect(r.x + i as i32 * w, r.y, w, r.h);
        let disc = rect(c.x + w / 2 - 20, c.y, 40, 40);
        let (ink, soft) = color(step);
        if i > 0 {
            let line = rect(disc.x - w + 46, disc.y + 19, w - 52, 2);
            match step {
                Step::Good => ui.cv.fill(line, th.good),
                Step::Bad => {
                    ui.cv.fill(rect(line.x, line.y, line.w / 2 - 8, 2), th.trouble);
                    ui.cv.fill(rect(line.x + line.w / 2 + 8, line.y, line.w - line.w / 2 - 8, 2), th.trouble);
                    ui.icon(rect(line.x + line.w / 2 - 8, line.y - 7, 16, 16), "x", 15, th.trouble);
                }
                Step::Busy | Step::Unknown => {
                    for x in (line.x..line.right()).step_by(7) {
                        ui.cv.fill(rect(x, line.y, 3, 2), if step == Step::Busy { th.accent } else { th.line });
                    }
                }
            }
        }
        ui.cv.round_rect(disc, 20, soft);
        ui.icon(disc, ic, 20, ink);
        let font = if i == 1 && step == Step::Good { Font::Bold } else { Font::Ui };
        ui.text(rect(c.x + 2, disc.bottom() + 4, w - 4, 18), label, font, 12.5, th.text, Align::Center);
    }
}

pub fn draw(s: &State, ui: &mut Ui, v: &mut View, out: &mut Vec<Do>) {
    let th = ui.th;
    let full = ui.full();
    ui.cv.round_rect(full, 12, th.back);
    ui.cv.round_border(full, 12, 1.0, th.line);
    let mut go = None;
    let mut tell = |a: WifiAsk| out.push(Do::Tell(ToSteward::Wifi(a)));
    let wifi = &s.wifi;
    ui.scroll("networks", full.inset2(0, 1), v.want - 2, |ui, a| {
        let mut r = a.inset2(16, 0);
        r.h = 20000;
        let top = r.y;
        r.cut_top(12);
        let mut head = r.cut_top(30);
        if matches!(wifi.radio, Radio::On | Radio::Off | Radio::Starting) {
            let mut on = wifi.radio != Radio::Off;
            let sw = head.cut_right(44);
            head.cut_right(8);
            ui.text(head.cut_right(44), "Wi-Fi", Font::Ui, 13.5, th.dim, Align::Right);
            if ui.toggle(sw, "wifi", &mut on) {
                tell(WifiAsk::Switch(on));
            }
        }
        ui.heading(head, "Internet");
        r.cut_top(12);

        // the way there, and what is wrong with it
        let connected = matches!(s.cable, Network::Connected { .. } | Network::Connecting) || wifi.join != Join::Idle || wifi.failed.is_some();
        if connected {
            way(s, ui, r.cut_top(66));
            r.cut_top(8);
        }
        let via = match (&s.cable, wifi.joined()) {
            (Network::Connected { .. } | Network::Connecting, _) => "your wired network".to_string(),
            (_, Some(j)) => format!("“{}”", j.1),
            _ => String::new(),
        };
        if let Some((title, text)) = s.reach.words(&via).filter(|_| !via.is_empty()) {
            let h = text::wrap(Font::Ui, 13.5, &text, (r.w - 28) as f32).len() as i32 * text::line_height(13.5);
            let sign_in = s.reach == candor_core::net::Reach::SignIn;
            let c = r.cut_top(h + 46 + if sign_in { 42 } else { 0 });
            ui.cv.round_rect(c, 10, th.busy_soft);
            ui.text(rect(c.x + 14, c.y + 10, c.w - 28, 20), title, Font::Bold, 14.5, th.text, Align::Left);
            ui.para(rect(c.x + 14, c.y + 34, c.w - 28, h), &text, 13.5, th.text);
            let label = "Open the sign-in page";
            if sign_in && ui.button(rect(c.x + 14, c.bottom() - 44, Ui::button_width(label), 32), label, Kind::Main) {
                go = Some(Do::Launch("browser".into(), vec![candor_core::net::SIGN_IN.into()]));
            }
            r.cut_top(12);
        }

        let say = |ui: &mut Ui, r: &mut Rect, text: &str| {
            let h = ui.para(*r, text, 14.0, th.text);
            r.cut_top(h + 14);
        };
        match &wifi.radio {
            Radio::NoCard if !connected && matches!(s.cable, Network::NoAdapter) => {
                say(ui, &mut r, "Candor cannot find a network card in this PC. A USB Wi-Fi adapter, a USB network cable, or a phone that shares its connection over USB can get you online.")
            }
            Radio::NoCard if !connected => {
                say(ui, &mut r, "No cable is plugged in, and Candor cannot find a Wi-Fi card in this PC. A USB Wi-Fi adapter, or a phone that shares its connection over USB, works too.")
            }
            Radio::NoCard => {}
            Radio::Unusable(why) => say(ui, &mut r, why),
            Radio::Blocked => {
                say(ui, &mut r, "Wi-Fi is switched off on the PC itself. Look for a small switch at the edge, or a key with an aerial or waves on it, often pressed together with Fn.")
            }
            Radio::Off => say(ui, &mut r, "Wi-Fi is off. This PC sends and receives nothing by radio."),
            Radio::Starting => say(ui, &mut r, "Waking up the Wi-Fi card…"),
            Radio::On => {
                list(wifi, s, ui, v, &mut r, &mut tell);
            }
        }
        r.cut_top(8);
        v.want = r.y - top + 2;
    });
    if let Some(go) = go {
        out.push(Do::Hide(PanelId::Net));
        out.push(go);
    }
    if ui.key().is_some_and(|k| k.key == candor_core::keys::Key::Escape) {
        out.push(Do::Hide(PanelId::Net));
    }
}

fn list(wifi: &Wifi, s: &State, ui: &mut Ui, v: &mut View, r: &mut Rect, tell: &mut impl FnMut(WifiAsk)) {
    let th = ui.th;
    let joined = wifi.joined().map(|j| j.0);
    v.order.retain(|id| wifi.spots.iter().any(|s| s.id == *id));
    for spot in &wifi.spots {
        if !v.order.contains(&spot.id) {
            v.order.push(spot.id.clone());
        }
    }
    let mut rows: Vec<Spot> = v.order.iter().filter_map(|id| wifi.spots.iter().find(|s| s.id == *id)).cloned().collect();
    // what failed may not be in range, and still has something to say
    let trying = if let Join::Trying { id, name } = &wifi.join { Some((id, name)) } else { None };
    for (id, name) in wifi.failed.iter().map(|f| (&f.id, &f.name)).chain(trying) {
        if !rows.iter().any(|s| s.id == *id) {
            rows.insert(0, Spot { id: id.clone(), name: name.clone(), bars: 0, ..Default::default() });
        }
    }
    rows.sort_by_key(|s| Some(s.id.as_str()) != joined);
    if rows.is_empty() {
        ui.dim(r.cut_top(28), "Looking for networks…");
    }
    for spot in &rows {
        let open = v.chosen.as_ref() == Some(&spot.id);
        let at = *r;
        let used = if open {
            // measure first, then draw on the card
            let h = 44 + details_height(spot, wifi, s, r.w - 24);
            ui.card(rect(at.x, at.y, at.w, h));
            h
        } else {
            44
        };
        let row = rect(at.x, at.y, at.w, 44);
        if ui.row(id_of(("spot", &spot.id)), row, open).click {
            v.chosen = (!open).then(|| spot.id.clone());
            v.other = false;
            v.password.clear();
            v.reveal = false;
            if !open && spot.lock.asks() && !spot.known {
                ui.focus_field("wifi-password", "", 0);
            }
        }
        let sign = rect(row.x + 12, row.y, 22, 44);
        strength(ui, sign, 20, spot.bars, th.line, if spot.bars == 0 { th.line } else { th.text });
        if spot.lock.asks() || matches!(spot.lock, Lock::Work | Lock::Wep) {
            ui.icon(rect(row.x + 38, row.y, 14, 44), "lock", 12, th.dim);
        }
        let mut words = rect(row.x + 58, row.y, row.w - 70, 44);
        let state = match &wifi.join {
            Join::Joined { id, .. } if *id == spot.id => "Connected",
            Join::Trying { id, .. } if *id == spot.id => "Connecting…",
            _ if spot.known => "Saved",
            _ => "",
        };
        if !state.is_empty() {
            let w = text::measure(Font::Ui, 13.0, state).ceil() as i32;
            let c = if state == "Connected" { th.good } else { th.dim };
            ui.text(words.cut_right(w), state, Font::Ui, 13.0, c, Align::Right);
            words.cut_right(8);
        }
        ui.text(words, &spot.name, if joined == Some(&spot.id) { Font::Bold } else { Font::Ui }, 14.5, th.text, Align::Left);
        if open {
            details(spot, wifi, s, ui, v, rect(at.x + 12, at.y + 44, at.w - 24, used - 44), tell);
        }
        r.cut_top(used + if open { 6 } else { 2 });
    }

    r.cut_top(4);
    ui.line(r.cut_top(1));
    r.cut_top(6);
    if ui.row(id_of("other"), r.cut_top(38), v.other).click {
        v.other = !v.other;
        v.chosen = None;
        v.password.clear();
        if v.other {
            ui.focus_field("wifi-name", "", 0);
        }
    }
    ui.text(rect(r.x + 12, r.y - 38, r.w - 24, 38), "A network that is not in the list", Font::Ui, 14.0, th.text, Align::Left);
    if v.other {
        r.cut_top(4);
        let name = ui.field("wifi-name", r.cut_top(36), &mut v.name, "Its exact name");
        r.cut_top(8);
        let done = password(ui, v, r.cut_top(36), "Password, if it has one");
        r.cut_top(10);
        let mut foot = r.cut_top(34);
        let fine = !v.name.is_empty() && v.name.len() <= 32 && (v.password.is_empty() || v.password.len() >= 8);
        let click = ui.button_with(foot.cut_right(110), None, "Connect", Kind::Main, fine);
        if fine && (click || done || name.done) {
            tell(WifiAsk::Join { id: hex(v.name.as_bytes()), password: (!v.password.is_empty()).then(|| Secret(v.password.clone())), hidden: true });
            v.chosen = Some(hex(v.name.as_bytes()));
            v.other = false;
        }
        r.cut_top(6);
    }
}

/// True when Enter was pressed.
fn password(ui: &mut Ui, v: &mut View, mut r: Rect, hint: &str) -> bool {
    let eye = r.cut_right(36);
    r.cut_right(6);
    let t = ui.secret_field("wifi-password", r, &mut v.password, hint, !v.reveal);
    if ui.icon_button(eye, if v.reveal { "eye-off" } else { "eye" }, if v.reveal { "Hide the password" } else { "Show the password" }, true) {
        v.reveal = !v.reveal;
    }
    t.done
}

/// What there is to say about a network before anything is typed.
fn remark(spot: &Spot, wifi: &Wifi, s: &State) -> Option<(String, bool)> {
    if let Some(f) = wifi.failed.as_ref().filter(|f| f.id == spot.id) {
        return Some((f.words(), true));
    }
    match &wifi.join {
        Join::Joined { id, bars, .. } if *id == spot.id => {
            let address = s.wifi_address.as_ref().map_or("No address yet".to_string(), |a| format!("This PC's address: {a}"));
            let weak = if *bars == 1 { ". The signal is weak here, so expect it to be slow." } else { "" };
            return Some((format!("{address}{weak}"), false));
        }
        _ => {}
    }
    if let Some(no) = spot.lock.refusal() {
        return Some((no.into(), false));
    }
    match spot.lock {
        Lock::Open if spot.bars > 0 => Some(("No password: anyone nearby can join, and see what you send to sites without https.".into(), false)),
        Lock::Private => Some(("No password, but what you send is still encrypted.".into(), false)),
        Lock::Weak => Some(("It uses old encryption that someone nearby can break. Its owner should switch the router to WPA2 or WPA3.".into(), false)),
        _ => None,
    }
}

/// Whether to ask for a password: when there is none, or the one we have is wrong.
fn asks(spot: &Spot, wifi: &Wifi) -> bool {
    let wrong = wifi.failed.as_ref().is_some_and(|f| f.id == spot.id && matches!(f.why, Trouble::WrongPassword | Trouble::WrongOrWeak));
    let here = matches!(&wifi.join, Join::Joined { id, .. } if *id == spot.id);
    !here && (wrong || (spot.lock.asks() && !spot.known))
}

fn details_height(spot: &Spot, wifi: &Wifi, s: &State, w: i32) -> i32 {
    let words = remark(spot, wifi, s).map_or(0, |t| text::wrap(Font::Ui, 13.5, &t.0, w as f32).len() as i32 * text::line_height(13.5) + 10);
    let field = if asks(spot, wifi) { 46 } else { 0 };
    let buttons = if spot.lock.refusal().is_none() { 46 } else { 4 };
    words + field + buttons
}

fn details(spot: &Spot, wifi: &Wifi, s: &State, ui: &mut Ui, v: &mut View, mut r: Rect, tell: &mut impl FnMut(WifiAsk)) {
    let th = ui.th;
    if let Some((text, bad)) = remark(spot, wifi, s) {
        let h = ui.para(r, &text, 13.5, if bad { th.trouble } else { th.dim });
        r.cut_top(h + 10);
    }
    if spot.lock.refusal().is_some() {
        return;
    }
    let ask = asks(spot, wifi);
    let mut enter = false;
    if ask {
        if std::mem::take(&mut v.eager) {
            ui.focus_field("wifi-password", "", 0);
        }
        enter = password(ui, v, r.cut_top(36), "Password");
        r.cut_top(10);
    }
    let mut foot = r.cut_top(34);
    let trying = matches!(&wifi.join, Join::Trying { id, .. } if *id == spot.id);
    if wifi.joined().is_some_and(|j| j.0 == spot.id) || trying {
        if ui.button_with(foot.cut_right(110), None, if trying { "Stop" } else { "Disconnect" }, Kind::Normal, true) {
            tell(WifiAsk::Leave);
        }
    } else {
        let fine = !ask || (!v.password.is_empty() && password_problem(&v.password, spot.lock).is_none());
        let click = ui.button_with(foot.cut_right(110), None, "Connect", Kind::Main, fine);
        if fine && (click || enter) {
            tell(WifiAsk::Join { id: spot.id.clone(), password: ask.then(|| Secret(v.password.clone())), hidden: false });
        }
    }
    foot.cut_right(8);
    if spot.known && ui.button_with(foot.cut_right(84), None, "Forget", Kind::Normal, true) {
        tell(WifiAsk::Forget(spot.id.clone()));
    }
    if ask && !v.password.is_empty() && password_problem(&v.password, spot.lock).is_some() {
        ui.text(foot, "At least 8 characters", Font::Ui, 12.5, th.dim, Align::Left);
    }
}
