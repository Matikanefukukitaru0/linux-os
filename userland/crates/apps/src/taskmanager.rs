//! Task Manager: what runs, what it costs, and the diary.

use candor_core::proto::{Act, AppState, Entry, FromSteward, Link, RunState, State, ToSteward};
use candor_core::settings::Settings;
use candor_core::why::Level;
use candor_core::{clock, words};
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::Font;
use candor_ui::ui::{app_tile, id_of, Align, Kind, Ui};
use std::collections::VecDeque;
use std::os::fd::RawFd;

pub struct TaskManager {
    tab: usize,
    link: Option<Link>,
    s: State,
    /// Processor and memory use over the last minutes, 0 to 1.
    past: VecDeque<(f32, f32)>,
    picked: Option<String>,
    diary: Vec<Entry>,
    settings: Settings,
}

impl TaskManager {
    pub fn new(args: &[String]) -> Self {
        let mut t = TaskManager {
            tab: if args.first().is_some_and(|a| a == "diary") { 2 } else { 0 },
            link: Link::connect().ok(),
            s: State::default(),
            past: VecDeque::new(),
            picked: None,
            diary: vec![],
            settings: Settings::load(),
        };
        if let Some(l) = &mut t.link {
            l.send(&ToSteward::Watch);
            l.send(&ToSteward::Diary);
        }
        t
    }

    fn apps(&mut self, ui: &mut Ui, mut r: Rect) {
        let th = ui.th;
        let foot = r.cut_bottom(52);
        let cols = [90, 90, 100];
        let mut head = r.cut_top(28).inset2(16, 0);
        head.cut_right(12);
        for (n, w) in ["Disk", "Memory", "Processor"].iter().zip(cols.iter().rev()) {
            let c = head.cut_right(*w);
            ui.text(c, n, Font::Ui, 12.5, th.dim, Align::Right);
        }
        ui.dim(head, "App");
        ui.line(rect(r.x, r.y, r.w, 1));
        let mut list = self.s.apps.clone();
        list.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)));
        // sorting by a number that wobbles makes rows jump; only clear differences count
        list.sort_by_key(|a| std::cmp::Reverse((a.cpu * 4.0) as i32));
        let cores = self.s.cores.max(1) as f32;
        ui.scroll("apps", r, list.len() as i32 * 44 + 8, |ui, mut c| {
            c.cut_top(4);
            for a in &list {
                let row = c.cut_top(44);
                let mut l = row.inset2(8, 1);
                if ui.item(id_of(&a.id), l, self.picked.as_ref() == Some(&a.id)).click {
                    self.picked = Some(a.id.clone());
                }
                l = l.inset2(8, 0);
                let share = a.cpu / cores;
                for (text, w, hot) in [
                    (if a.disk > 1000.0 { words::speed(a.disk) } else { "–".into() }, cols[2], a.disk > 20e6),
                    (words::size(a.memory + a.packed), cols[1], a.memory > self.s.memory_total / 3),
                    (format!("{:.0}%", share * 100.0), cols[0], share > 0.4),
                ] {
                    let c = l.cut_right(w);
                    ui.text(c, &text, if hot { Font::Bold } else { Font::Ui }, 13.5, if hot { th.busy } else { th.text }, Align::Right);
                }
                let i = l.cut_left(30);
                app_tile(&mut ui.cv, i.centered(26, 26), a.sign());
                l.cut_left(10);
                let word = run_word(a);
                if word.is_empty() {
                    ui.label(l, &a.name);
                } else {
                    let mut l = l.inset2(0, 4);
                    let t = l.cut_top(19);
                    ui.label(t, &a.name);
                    ui.text(l, &word, Font::Ui, 12.0, th.dim, Align::Left);
                }
            }
        });
        if list.is_empty() {
            ui.text(r, if self.link.is_some() { "No apps are running" } else { "The steward does not answer" }, Font::Ui, 14.0, th.dim, Align::Center);
        }

        ui.line(foot);
        let mut foot = foot.inset2(12, 9);
        let Some(a) = list.iter().find(|a| Some(&a.id) == self.picked.as_ref()) else {
            ui.dim(foot, "Pick an app to see what you can do with it.");
            return;
        };
        let id = a.id.clone();
        let mut act = None;
        let mut button = |ui: &mut Ui, label: &str, kind: Kind, a: Act| {
            let b = foot.cut_right(Ui::button_width(label));
            foot.cut_right(8);
            if ui.button(b, label, kind) {
                act = Some(a);
            }
        };
        button(ui, "End it now", Kind::Danger, Act::End(id.clone()));
        button(ui, "Close", Kind::Normal, Act::Close(id.clone()));
        if a.run == RunState::Running {
            button(ui, "Pause", Kind::Normal, Act::Pause(id.clone()));
        } else {
            button(ui, "Continue", Kind::Normal, Act::Resume(id.clone()));
        }
        if a.slowed {
            button(ui, "Full speed", Kind::Normal, Act::FullSpeed(id));
        } else {
            button(ui, "Slow down", Kind::Normal, Act::Slow(id));
        }
        ui.text(foot, "Ending loses unsaved work", Font::Ui, 12.5, th.dim, Align::Left);
        if let (Some(a), Some(l)) = (act, &mut self.link) {
            l.send(&ToSteward::Do(a));
        }
    }

    fn performance(&mut self, ui: &mut Ui, r: Rect) {
        let s = &self.s;
        let mut r = r.inset(16);
        let h = (r.h - 110).max(160) / 2;
        let used = s.memory_total.saturating_sub(s.memory_free);
        let packed: u64 = s.apps.iter().map(|a| a.packed).sum();
        let note = if packed > 1 << 20 { format!(", {} packed away", words::size(packed)) } else { String::new() };
        for (name, now, f) in [
            ("Processor", format!("{:.0}% of {} {}", s.cpu * 100.0, s.cores, if s.cores == 1 { "core" } else { "cores" }), (|p| p.0) as fn(&(f32, f32)) -> f32),
            ("Memory", format!("{} of {}{note}", words::size(used), words::size(s.memory_total)), |p| p.1),
        ] {
            let mut c = r.cut_top(h);
            r.cut_top(12);
            let mut l = c.cut_top(24);
            let right = l.cut_right(l.w - 120);
            ui.text(l, name, Font::Bold, 14.0, ui.th.text, Align::Left);
            ui.text(right, &now, Font::Ui, 13.5, ui.th.dim, Align::Right);
            graph(ui, c, self.past.iter().map(f).collect());
        }
        let cell = r.w / 3;
        let mut facts = vec![("Disk free", words::size(s.disk_free))];
        facts.push(("Temperature", s.temperature.map_or("Not measured on this PC".into(), |t| format!("{t:.0} °C"))));
        if let Some(b) = &s.battery {
            facts.push(("Battery", format!("{:.0}%{}", b.percent, if b.charging { ", charging" } else { "" })));
        }
        let up = std::fs::read_to_string("/proc/uptime").ok().and_then(|t| t.split(' ').next()?.parse::<f64>().ok()).unwrap_or(0.0);
        facts.push(("Switched on", words::ago(up)));
        for (i, (k, v)) in facts.iter().enumerate() {
            let c = rect(r.x + cell * (i as i32 % 3), r.y + 44 * (i as i32 / 3), cell - 8, 42);
            ui.dim(rect(c.x, c.y, c.w, 18), k);
            ui.text(rect(c.x, c.y + 18, c.w, 22), v, Font::Bold, 14.5, ui.th.text, Align::Left);
        }
    }

    fn diary(&mut self, ui: &mut Ui, r: Rect) {
        let th = ui.th;
        if self.diary.is_empty() {
            ui.text(r, "Nothing to tell yet", Font::Ui, 14.0, th.dim, Align::Center);
            return;
        }
        let zone = &self.settings.zone;
        let w = r.w - 130;
        let tall = |e: &Entry| 34 + candor_ui::text::wrap(Font::Ui, 13.5, &e.text, w as f32).len() as i32 * candor_ui::text::line_height(13.5) + 14;
        let mut day = String::new();
        let mut rows = vec![];
        let mut total = 16;
        for e in self.diary.iter().rev() {
            let l = clock::local(zone, e.time);
            let d = l.date();
            let fresh = d != day;
            total += tall(e) + if fresh { 34 } else { 0 };
            day = d.clone();
            rows.push((e, l.time(self.settings.clock_24h), fresh.then_some(d)));
        }
        ui.scroll("diary", r, total, |ui, mut c| {
            c = c.inset2(16, 0);
            for (e, time, day) in rows {
                if let Some(d) = day {
                    let h = c.cut_top(34);
                    ui.text(h, &d, Font::Bold, 14.0, th.dim, Align::Left);
                }
                let mut row = c.cut_top(tall(e));
                row.cut_bottom(6);
                ui.card(row);
                let mut row = row.inset2(12, 8);
                let t = row.cut_left(52);
                ui.dim(rect(t.x, t.y, t.w, 20), &time);
                let i = row.cut_left(26);
                let ic = match e.level {
                    Level::Good => "circle-check",
                    Level::Busy => "info",
                    Level::Trouble => "triangle-alert",
                };
                ui.icon(rect(i.x, i.y, 20, 20), ic, 17, th.level(e.level));
                let h = row.cut_top(22);
                ui.text(h, &e.title, Font::Bold, 14.0, th.text, Align::Left);
                ui.para(row, &e.text, 13.5, th.text);
            }
        });
    }
}

fn run_word(a: &AppState) -> String {
    match a.run {
        RunState::Napping => format!("Napping to make room, {} packed away", words::size(a.packed)),
        RunState::Paused => "Paused by you".into(),
        RunState::Held => "On hold: it was using up all memory".into(),
        RunState::Running if a.slowed => "Slowed down by you".into(),
        RunState::Running => String::new(),
    }
}

fn graph(ui: &mut Ui, r: Rect, v: Vec<f32>) {
    let th = ui.th;
    ui.card(r);
    let r = r.inset(2);
    for i in 1..4 {
        ui.cv.fill(rect(r.x, r.y + r.h * i / 4, r.w, 1), candor_ui::canvas::scale(th.line, 140));
    }
    let step = 4;
    let n = v.len();
    let fill = candor_ui::canvas::scale(th.accent, 60);
    let at = |i: usize| r.bottom() - 1 - (v[i].clamp(0.0, 1.0) * (r.h - 3) as f32) as i32;
    for x in 0..r.w {
        let k = (r.w - 1 - x) / step;
        let Some(i) = n.checked_sub(k as usize + 1) else { continue };
        let t = ((r.w - 1 - x) % step) as f32 / step as f32;
        let y = if i > 0 { (at(i) as f32 * (1.0 - t) + at(i - 1) as f32 * t) as i32 } else { at(i) };
        ui.cv.fill(rect(r.x + x, y, 1, r.bottom() - y), fill);
        ui.cv.fill(rect(r.x + x, y - 1, 1, 2), th.accent);
    }
}

impl App for TaskManager {
    fn id(&self) -> &'static str {
        "taskmanager"
    }
    fn title(&self) -> String {
        "Task Manager".into()
    }
    fn size(&self) -> (i32, i32) {
        (640, 540)
    }
    fn min_size(&self) -> (i32, i32) {
        (520, 380)
    }
    fn settings(&mut self, s: &Settings) {
        self.settings = s.clone();
    }
    fn fds(&self) -> Vec<(RawFd, bool)> {
        self.link.iter().map(|l| (l.fd(), l.wants_write())).collect()
    }
    fn ready(&mut self) -> bool {
        let Some(l) = &mut self.link else { return false };
        l.flush();
        let mut any = false;
        for m in l.receive::<FromSteward>() {
            match m {
                FromSteward::State(s) => {
                    let used = 1.0 - s.memory_free as f32 / s.memory_total.max(1) as f32;
                    self.past.push_back((s.cpu, used));
                    if self.past.len() > 400 {
                        self.past.pop_front();
                    }
                    self.s = *s;
                    any = true;
                }
                FromSteward::Diary(d) => {
                    any |= d != self.diary;
                    self.diary = d;
                }
                _ => {}
            }
        }
        if self.tab == 2 && any {
            l.send(&ToSteward::Diary);
        }
        if l.closed {
            self.link = None;
        }
        any
    }
    fn wait(&self) -> Option<std::time::Duration> {
        self.link.is_none().then(|| std::time::Duration::from_secs(1))
    }
    fn tick(&mut self) -> bool {
        self.link = Link::connect().ok();
        if let Some(l) = &mut self.link {
            l.send(&ToSteward::Watch);
        }
        true
    }

    fn ui(&mut self, ui: &mut Ui) {
        let mut r = ui.full();
        let bar = r.cut_top(50);
        let c = bar.inset2(12, 8);
        let w = c.w.min(420);
        ui.choice(rect(c.x, c.y, w, c.h), &["Apps", "Performance", "Diary"], &mut self.tab);
        ui.line(rect(0, bar.bottom() - 1, bar.w, 1));
        match self.tab {
            0 => self.apps(ui, r),
            1 => self.performance(ui, r),
            _ => self.diary(ui, r),
        }
    }
}
