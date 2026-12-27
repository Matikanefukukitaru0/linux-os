//! Behind the speaker on the taskbar: how loud, where it comes out, who is
//! playing, who is listening, and why there is nothing to hear.

use crate::panels::{Do, PanelId};
use candor_core::proto::{Act, State, ToSteward};
use candor_core::why::Fix;
use candor_core::sound::{Ask, Doing, Kind as Place, Listening, Meters, Port, Sound, Step};
use candor_core::{clock, words};
use candor_ui::canvas::scale;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::{self, Font};
use candor_ui::theme::bar;
use candor_ui::ui::{app_tile, id_of, Align, Kind, Ui};

/// What the panel remembers while it is open.
#[derive(Default)]
pub struct View {
    /// The program whose way to the ear is spelled out.
    open: Option<String>,
    noises: bool,
    pub meters: Meters,
    pub want: i32,
}

impl View {
    pub fn new() -> View {
        View { want: 420, ..Default::default() }
    }
}

fn icon(s: &Sound) -> &'static str {
    match s.volume {
        _ if s.output().is_none() || s.muted || s.hushed.is_some() || s.volume == 0 => "volume-x",
        1..34 => "volume",
        34..67 => "volume-1",
        _ => "volume-2",
    }
}

/// For the taskbar.
pub fn symbol(s: &Sound, ui: &mut Ui, r: Rect) {
    ui.icon(r, icon(s), 18, if s.output().is_some() { bar::DIM } else { scale(bar::DIM, 90) });
    // Mute speaks for itself, and what sends nothing but silence may mean to,
    // as many web pages do. Sound that gets lost needs pointing out.
    let sent = s.playing.iter().any(|p| !matches!(p.doing, Doing::Paused | Doing::Silence(_)));
    if sent && s.silence().is_some_and(|_| !s.muted && s.volume > 0) {
        let c = rect(r.x + r.w / 2 + 2, r.y + r.h / 2 - 1, 11, 11);
        ui.cv.round_rect(c, 5, bar::TROUBLE);
        ui.text(c, "!", Font::Bold, 10.0, bar::BACK, Align::Center);
    }
}

/// Somebody hears what the microphone hears.
pub fn listened(s: &Sound) -> bool {
    !s.mic_muted && s.listening.iter().any(|l| l.allowed == Some(true))
}

/// Programs that wait to be allowed to listen.
pub fn waiting(s: &Sound) -> impl Iterator<Item = &Listening> {
    s.listening.iter().filter(|l| l.allowed.is_none())
}

/// How far a level reaches along a slider.
fn reach(level: f32) -> f32 {
    level.max(0.0).cbrt().min(1.0)
}

fn state_of(p: &Port) -> String {
    if let Some(problem) = &p.problem {
        return problem.clone();
    }
    match p.plugged {
        Some(false) => "Nothing is plugged in".into(),
        _ if p.used => "In use".into(),
        _ if p.air && p.kind == Place::Microphone => "While it is in use, its headphones sound like a telephone.".into(),
        _ => String::new(),
    }
}

/// One slider with its mute button in front and the number behind it.
fn volume(ui: &mut Ui, mut r: Rect, name: &str, icons: (&str, &str), value: u8, muted: bool, level: f32) -> (Option<u8>, bool) {
    let press = ui.icon_button(r.cut_left(34).centered(32, 32), if muted { icons.1 } else { icons.0 }, &format!("Mute {name}"), true);
    let number = r.cut_right(34);
    let mut v = value;
    let moved = ui.slider(r.inset2(4, 0), name, &mut v, if muted { 0.0 } else { reach(level) }, !muted);
    ui.text(number, &v.to_string(), Font::Bold, 14.0, if muted { ui.th.dim } else { ui.th.text }, Align::Right);
    (moved.then_some(v), press)
}

/// The links of a chain, each with what can be done about it.
fn steps(ui: &mut Ui, r: &mut Rect, steps: &[Step], out: &mut Vec<Do>) {
    let th = ui.th;
    for s in steps {
        let (ic, color) = if s.ok { ("circle-check", th.good) } else { ("circle-x", th.trouble) };
        ui.icon(rect(r.x, r.y, 20, 20), ic, 16, color);
        let h = ui.para(rect(r.x + 28, r.y + 1, r.w - 28, 200), &s.text, 13.5, if s.ok { th.dim } else { th.text });
        r.cut_top(h + 6);
        if let Some(f) = &s.fix {
            if ui.button(rect(r.x + 28, r.y, Ui::button_width(&f.label), 30), &f.label, Kind::Normal) {
                out.push(Do::Tell(ToSteward::Do(f.act.clone())));
            }
            r.cut_top(38);
        }
    }
}

fn steps_height(steps: &[Step], w: i32) -> i32 {
    let one = |s: &Step| text::wrap(Font::Ui, 13.5, &s.text, (w - 28) as f32).len() as i32 * text::line_height(13.5) + 6 + if s.fix.is_some() { 38 } else { 0 };
    steps.iter().map(one).sum()
}

fn title(ui: &mut Ui, r: &mut Rect, words: &str) {
    r.cut_top(8);
    ui.line(r.cut_top(1));
    r.cut_top(10);
    ui.text(r.cut_top(20), words, Font::Bold, 13.5, ui.th.dim, Align::Left);
    r.cut_top(4);
}

pub fn draw(all: &State, ui: &mut Ui, v: &mut View, out: &mut Vec<Do>) {
    let (s, th) = (&all.sound, ui.th);
    let full = ui.full();
    ui.cv.round_rect(full, 12, th.back);
    ui.cv.round_border(full, 12, 1.0, th.line);
    let ask = |out: &mut Vec<Do>, a: Ask| out.push(Do::Tell(ToSteward::Sound(a)));
    ui.scroll("sound", full.inset2(0, 1), v.want - 2, |ui, a| {
        let mut r = a.inset2(16, 0);
        r.h = 20000;
        let top = r.y;
        r.cut_top(12);
        let mut head = r.cut_top(30);
        if s.output().is_some() && ui.button_with(head.cut_right(Ui::button_width("Test")), None, "Test", Kind::Normal, true) {
            ask(out, Ask::Test);
        }
        ui.heading(head, "Sound");
        r.cut_top(8);
        if s.output().is_some() {
            let level = v.meters.out;
            let quiet = s.muted || s.hushed.is_some();
            let (moved, press) = volume(ui, r.cut_top(36), "volume", (icon(s), "volume-x"), s.volume, quiet, level);
            if let Some(v) = moved {
                ask(out, Ask::Volume(v));
            }
            if press {
                ask(out, Ask::ToggleMute);
            }
            r.cut_top(4);
        }

        let answer = s.answer();
        if !answer.ok {
            let h = steps_height(std::slice::from_ref(&answer), r.w - 24);
            let c = r.cut_top(h + 14);
            ui.cv.round_rect(c, 10, th.busy_soft);
            steps(ui, &mut c.inset(12), &[answer], out);
            r.cut_top(4);
        }

        title(ui, &mut r, "Playing");
        if s.playing.is_empty() {
            ui.dim(r.cut_top(24), "No program is playing anything.");
        }
        for p in &s.playing {
            let open = v.open.as_ref() == Some(&p.key);
            let chain = if open { s.chain(p) } else { vec![] };
            let h = 62 + if open { steps_height(&chain, r.w - 24) + 6 } else { 0 };
            let c = r.cut_top(h);
            if open {
                ui.card(c);
            }
            let name = rect(c.x + 40, c.y, c.w - 40, 30);
            if ui.row(id_of(("playing", &p.key)), name, open).click {
                v.open = (!open).then(|| p.key.clone());
            }
            let sign = all.apps.iter().find(|a| a.id == p.id).map_or("candor", |a| a.sign());
            app_tile(&mut ui.cv, rect(c.x + 6, c.y + 2, 26, 26), sign);
            let mut words = name.inset2(8, 0);
            ui.icon(words.cut_right(16), if open { "chevron-up" } else { "chevron-down" }, 15, th.dim);
            let w = (text::measure(Font::Bold, 14.0, &p.name).ceil() as i32 + 8).min(words.w);
            ui.text(words.cut_left(w), &p.name, Font::Bold, 14.0, th.text, Align::Left);
            let doing = match (&p.doing, &p.title) {
                (Doing::Paused, _) => "paused",
                (Doing::Silence(_), _) => "sends silence",
                (_, Some(t)) => t,
                _ => "",
            };
            ui.text(words, doing, Font::Ui, 13.0, th.dim, Align::Left);
            let level = v.meters.programs.iter().find(|x| x.0 == p.key).map_or(0.0, |x| x.1);
            let (moved, press) = volume(ui, rect(c.x + 2, c.y + 29, c.w - 8, 30), &p.key, ("volume-2", "volume-x"), p.volume, p.muted, level);
            if let Some(v) = moved {
                ask(out, Ask::ProgramVolume(p.key.clone(), v));
            }
            if press {
                ask(out, Ask::ProgramMute(p.key.clone(), !p.muted));
            }
            if open {
                steps(ui, &mut rect(c.x + 12, c.y + 64, c.w - 24, 4000), &chain, out);
            }
            r.cut_top(4);
        }

        if !s.outputs.is_empty() {
            title(ui, &mut r, "Comes out of");
            ports(ui, &mut r, &s.outputs, out);
            if let Some(name) = &s.like_a_phone {
                let who = s.listening.first().map_or("A program", |l| &l.name);
                let text = format!("“{name}” sounds like a telephone because {who} listens through its microphone. Bluetooth cannot do that and good sound at once.");
                let other = s.inputs.iter().find(|p| !p.used && !p.air && p.plugged != Some(false) && p.problem.is_none());
                let fix = other.map(|p| Fix { label: format!("Listen with {} instead", candor_core::sound::lower(&p.name)), act: Act::Sound(Ask::Use(p.key.clone())) });
                let s = Step { ok: false, text, fix };
                let c = r.cut_top(steps_height(std::slice::from_ref(&s), r.w - 24) + 14);
                ui.cv.round_rect(c, 10, th.busy_soft);
                steps(ui, &mut c.inset(12), &[s], out);
                r.cut_top(4);
            }
        }

        if !s.inputs.is_empty() || !s.listening.is_empty() {
            title(ui, &mut r, "Microphone");
            if s.input().is_some() {
                let level = if listened(s) { v.meters.mic } else { 0.0 };
                let (moved, press) = volume(ui, r.cut_top(36), "microphone", ("mic", "mic-off"), s.mic_volume, s.mic_muted, level);
                if let Some(v) = moved {
                    ask(out, Ask::MicVolume(v));
                }
                if press {
                    ask(out, Ask::ToggleMicMute);
                }
            } else {
                ui.dim(r.cut_top(24), "No microphone is connected.");
            }
            if s.inputs.len() > 1 {
                ports(ui, &mut r, &s.inputs, out);
            }
            listeners(s, ui, &mut r, out);
        }

        r.cut_top(8);
        ui.line(r.cut_top(1));
        r.cut_top(6);
        let row = r.cut_top(38);
        if ui.row(id_of("noises"), row, false).click {
            v.noises = !v.noises;
        }
        ui.icon(rect(row.x + 8, row.y, 20, row.h), "history", 17, th.dim);
        ui.text(rect(row.x + 38, row.y, row.w - 70, row.h), "What was that noise?", Font::Ui, 14.0, th.text, Align::Left);
        ui.icon(rect(row.right() - 28, row.y, 20, row.h), if v.noises { "chevron-up" } else { "chevron-down" }, 15, th.dim);
        if v.noises {
            noises(s, ui, &mut r, out);
        }
        r.cut_top(8);
        v.want = r.y - top + 2;
    });
    if ui.key().is_some_and(|k| k.key == candor_core::keys::Key::Escape) {
        out.push(Do::Hide(PanelId::Sound));
    }
}

fn ports(ui: &mut Ui, r: &mut Rect, list: &[Port], out: &mut Vec<Do>) {
    let th = ui.th;
    for p in list {
        let note = state_of(p);
        // what is wrong gets the room to say so
        let long = text::measure(Font::Ui, 12.5, &note) > 130.0;
        let h = if long { text::wrap(Font::Ui, 12.5, &note, (r.w - 56) as f32).len() as i32 * text::line_height(12.5) + 4 } else { 0 };
        let c = r.cut_top(36 + h);
        if ui.row(id_of(("port", &p.key)), c, p.used).click && !p.used {
            out.push(Do::Tell(ToSteward::Sound(Ask::Use(p.key.clone()))));
        }
        if p.used {
            ui.cv.round_rect(c, 6, th.soft);
        }
        let color = if p.used { th.accent } else { th.dim };
        ui.icon(rect(c.x + 10, c.y, 22, 36), p.kind.icon(), 18, color);
        let mut words = rect(c.x + 44, c.y, c.w - 56, 36);
        if long {
            ui.para(rect(words.x, c.y + 31, words.w, h), &note, 12.5, th.dim);
        } else {
            let w = text::measure(Font::Ui, 12.5, &note).ceil() as i32;
            ui.text(words.cut_right(w), &note, Font::Ui, 12.5, th.dim, Align::Right);
        }
        ui.text(words, &p.name, if p.used { Font::Bold } else { Font::Ui }, 14.0, th.text, Align::Left);
        r.cut_top(2);
    }
}

fn listeners(s: &Sound, ui: &mut Ui, r: &mut Rect, out: &mut Vec<Do>) {
    let th = ui.th;
    let mut row = |ui: &mut Ui, r: &mut Rect, key: &str, name: &str, text: &str, live: bool, allowed: bool| {
        let mut c = r.cut_top(42);
        let label = if allowed { "Forbid" } else { "Allow" };
        if ui.button(c.cut_right(Ui::button_width(label)).inset2(0, 6), label, Kind::Normal) {
            out.push(Do::Tell(ToSteward::Sound(Ask::Listen(key.into(), !allowed))));
        }
        ui.icon(rect(c.x + 10, c.y, 22, c.h), if live { "mic" } else { "lock" }, 17, if live { th.trouble } else { th.dim });
        ui.text(rect(c.x + 44, c.y + 3, c.w - 52, 19), name, Font::Bold, 13.5, th.text, Align::Left);
        ui.text(rect(c.x + 44, c.y + 21, c.w - 52, 18), text, Font::Ui, 12.5, th.dim, Align::Left);
    };
    for l in &s.listening {
        let since = words::duration((clock::now() - l.since).max(1) as f64);
        let (text, live) = match l.allowed {
            Some(true) if s.mic_muted => ("Listens, and hears silence".into(), false),
            Some(true) => (format!("Listens to you, for {since}"), true),
            Some(false) => ("Tries to listen, and hears silence".into(), false),
            None => ("Asks to listen, and hears silence".into(), false),
        };
        row(ui, r, &l.key, &l.name, &text, live, l.allowed == Some(true));
    }
    for t in s.trusted.iter().filter(|t| !s.listening.iter().any(|l| l.key == t.key)) {
        row(ui, r, &t.key, &t.name, if t.allowed { "May listen when it wants to" } else { "May not listen" }, false, t.allowed);
    }
}

fn noises(s: &Sound, ui: &mut Ui, r: &mut Rect, out: &mut Vec<Do>) {
    let th = ui.th;
    if s.noises.is_empty() {
        let h = ui.para(rect(r.x + 8, r.y, r.w - 16, 200), "Nothing has made a sound since the PC was switched on. The next time something does, its name will be here.", 13.5, th.dim);
        r.cut_top(h + 6);
    }
    for n in s.noises.iter().take(8) {
        let mut c = r.cut_top(42);
        let label = if n.muted { "Unmute" } else { "Mute" };
        let b = c.cut_right(Ui::button_width("Unmute"));
        if n.key != "candor" {
            if ui.button(b.inset2(0, 6), label, Kind::Normal) {
                out.push(Do::Tell(ToSteward::Sound(Ask::ProgramMute(n.key.clone(), !n.muted))));
            }
        }
        c.cut_left(8);
        c.cut_right(8);
        let what = n.title.as_ref().map_or(n.name.clone(), |t| format!("{}: {t}", n.name));
        let when = words::ago((clock::now() - n.began) as f64);
        let long = match n.lasted {
            None => "and it still plays".into(),
            Some(l) if l < 1.5 => "a short sound".into(),
            Some(l) => format!("for {}", words::duration(l as f64)),
        };
        let unheard = if n.unheard { ", turned down so far that nobody heard it" } else { "" };
        ui.text(rect(c.x, c.y + 3, c.w, 19), &what, Font::Bold, 13.5, th.text, Align::Left);
        ui.text(rect(c.x, c.y + 21, c.w, 18), &format!("{}{}, {long}{unheard}", when[..1].to_uppercase(), &when[1..]), Font::Ui, 12.5, th.dim, Align::Left);
    }
}

/// What the volume keys show for a moment.
pub fn flash(s: &Sound, mic: bool, ui: &mut Ui) {
    let full = ui.full();
    ui.cv.round_rect(full, 12, bar::BACK);
    ui.cv.round_border(full, 12, 1.0, bar::EDGE);
    let (ic, value, quiet) = if mic { (if s.mic_muted { "mic-off" } else { "mic" }, s.mic_volume, s.mic_muted) } else { (icon(s), s.volume, s.muted || s.hushed.is_some()) };
    let mut r = full.inset2(16, 0);
    let mut top = r.cut_top(FLASH);
    ui.icon(top.cut_left(24), ic, 22, if quiet { bar::DIM } else { bar::TEXT });
    if s.output().is_some() || mic {
        ui.text(top.cut_right(40), &value.to_string(), Font::Bold, 16.0, bar::TEXT, Align::Right);
        let t = rect(top.x + 14, top.y + top.h / 2 - 3, top.w - 22, 6);
        ui.cv.round_rect(t, 3, bar::ACTIVE);
        ui.cv.round_rect(rect(t.x, t.y, (t.w * value as i32 / 100).max(6), 6), 3, if quiet { bar::DIM } else { bar::ACCENT });
    }
    if let Some(w) = words_for_flash(s, mic) {
        r.cut_top(-6);
        ui.para(r, &w, 13.0, bar::DIM);
    }
}

pub const FLASH: i32 = 52;
pub const FLASH_WIDTH: i32 = 320;

pub fn flash_height(s: &Sound, mic: bool) -> i32 {
    FLASH + words_for_flash(s, mic).map_or(0, |w| text::wrap(Font::Ui, 13.0, &w, (FLASH_WIDTH - 32) as f32).len() as i32 * text::line_height(13.0) + 6)
}

/// Turning the volume up does not help if something else is in the way.
fn words_for_flash(s: &Sound, mic: bool) -> Option<String> {
    if mic {
        return Some(match (s.input(), s.mic_muted) {
            (None, _) => "No microphone is connected.".into(),
            (_, true) => "Whoever listens hears silence.".into(),
            _ => "The microphone is on.".into(),
        });
    }
    if let Some(bad) = s.way_out().into_iter().find(|s| !s.ok) {
        return Some(bad.text).filter(|_| !s.muted && s.volume > 0);
    }
    let o = s.output()?;
    (o.kind != Place::Speakers || s.outputs.len() > 1).then(|| o.name.clone())
}
