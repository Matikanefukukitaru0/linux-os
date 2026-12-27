//! Settings. Every change takes effect at once and is kept.

use candor_core::clock;
use candor_core::graphics::{self, Drawer};
use candor_core::keys::layouts;
use candor_core::proto::{Act, Link, ToSteward};
use candor_core::settings::Settings;
use candor_core::update::{Version, ABOUT};
use candor_core::words;
use candor_ui::canvas::{rgb, Color};
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::{self, Font};
use candor_ui::ui::{id_of, Align, Kind, Ui};
use std::time::Duration;

const PAGES: [(&str, &str); 10] = [
    ("Look", "palette"),
    ("Screens", "monitor"),
    ("Keyboard", "keyboard"),
    ("Clock", "clock"),
    ("Mouse and touchpad", "mouse-pointer"),
    ("Sound", "volume-2"),
    ("Bluetooth", "bluetooth"),
    ("Speed", "gauge"),
    ("Updates", "package"),
    ("About this PC", "info"),
];

const UPDATES: usize = 8;

pub struct SettingsApp {
    s: Settings,
    page: usize,
    find: String,
    failed: bool,
    trying: bool,
    updates: crate::updates::Page,
}

impl SettingsApp {
    pub fn new(args: &[String]) -> Self {
        let page = match args.first().map(String::as_str) {
            Some("screens") => 1,
            Some("keyboard") => 2,
            Some("clock") => 3,
            Some("sound") => 5,
            Some("bluetooth") => 6,
            Some("speed") => 7,
            Some("updates") => UPDATES,
            Some("about") => 9,
            _ => 0,
        };
        let trying = std::path::Path::new("/run/candor/trying").exists();
        let mut updates = crate::updates::Page::default();
        updates.attend(page == UPDATES);
        SettingsApp { s: Settings::load(), page, find: String::new(), failed: false, trying, updates }
    }

    fn save(&mut self) {
        self.failed = self.s.save().is_err();
    }

    fn look(&mut self, ui: &mut Ui, mut r: Rect) -> bool {
        let th = ui.th;
        let mut any = false;
        title(ui, &mut r, "Colours");
        let mut at = self.s.dark as usize;
        let c = r.cut_top(38);
        if ui.choice(rect(c.x, c.y, c.w.min(280), c.h), &["Light", "Dark"], &mut at) {
            self.s.dark = at == 1;
            any = true;
        }
        r.cut_top(18);
        title(ui, &mut r, "Wallpaper");
        let papers: [(&str, &str, Color, Color); 4] = [
            ("dusk", "Dusk", rgb(0x2B3363), rgb(0xF0A889)),
            ("morning", "Morning", rgb(0x8FC1E8), rgb(0xF7E3C4)),
            ("night", "Night", rgb(0x0B1026), rgb(0x2C3E6E)),
            ("plain", "Plain", rgb(0x2C4A7C), rgb(0x2C4A7C)),
        ];
        let row = r.cut_top(104);
        for (i, (id, name, a, b)) in papers.iter().enumerate() {
            let c = rect(row.x + i as i32 * 128, row.y, 118, 100);
            let on = self.s.wallpaper == *id;
            let h = ui.item(id_of(("paper", id)), c, on);
            let p = rect(c.x + 6, c.y + 6, c.w - 12, 62);
            ui.cv.gradient(p, *a, *b);
            if on {
                ui.cv.round_border(p.inset(-2), 4, 2.0, th.accent);
            }
            ui.text(rect(c.x, c.y + 72, c.w, 24), name, Font::Ui, 13.5, th.text, Align::Center);
            if h.click {
                self.s.wallpaper = id.to_string();
                any = true;
            }
        }
        r.cut_top(10);
        ui.para(r, "To use a photo of your own, open it in Pictures and choose “Use as wallpaper”.", 13.5, th.dim);
        any
    }

    fn keyboard(&mut self, ui: &mut Ui, mut r: Rect) -> bool {
        let th = ui.th;
        let mut any = false;
        title(ui, &mut r, "Layouts");
        let all: Vec<(&str, &str)> = layouts().collect();
        let name = |id: &str| all.iter().find(|l| l.0 == id).map_or(id.to_string(), |l| l.1.to_string());
        let n = self.s.layouts.len();
        let mut drop = None;
        for (i, l) in self.s.layouts.iter().enumerate() {
            let mut row = r.cut_top(38);
            ui.card(rect(row.x, row.y, row.w, 34));
            row = rect(row.x + 12, row.y, row.w - 18, 34);
            let x = row.cut_right(30);
            if n > 1 && ui.icon_button(x, "x", &format!("Remove {i}"), true) {
                drop = Some(i);
            }
            ui.label(row, &name(l));
        }
        if let Some(i) = drop {
            self.s.layouts.remove(i);
            any = true;
        }
        if n > 1 {
            ui.dim(r.cut_top(24), "Windows+Space, or a click on the taskbar, changes between them.");
        }
        r.cut_top(8);
        title(ui, &mut r, "Add another");
        let f = r.cut_top(34);
        ui.field("find-layout", rect(f.x, f.y, f.w.min(320), f.h), &mut self.find, "Search, for example: Deutsch");
        r.cut_top(6);
        let q = self.find.to_lowercase();
        let hits: Vec<_> = all.iter().filter(|l| !self.s.layouts.contains(&l.0.to_string()) && l.1.to_lowercase().contains(&q)).collect();
        let mut add = None;
        ui.scroll("layouts", r, hits.len() as i32 * 32, |ui, mut c| {
            for (id, name) in &hits {
                let row = c.cut_top(32);
                if ui.item(id_of(("layout", id)), row, false).click {
                    add = Some(id.to_string());
                }
                ui.label(row.inset2(12, 0), name);
            }
        });
        if hits.is_empty() {
            ui.text(rect(r.x, r.y, r.w, 40), "No layout by that name yet", Font::Ui, 14.0, th.dim, Align::Left);
        }
        if let Some(id) = add {
            // whoever adds a layout wants to use it now
            self.s.layouts.insert(0, id);
            self.find.clear();
            any = true;
        }
        any
    }

    fn clock(&mut self, ui: &mut Ui, mut r: Rect) -> bool {
        let th = ui.th;
        let mut any = false;
        let now = clock::local(&self.s.zone, clock::now());
        let c = r.cut_top(48);
        ui.text(c, &now.time(self.s.clock_24h), Font::Bold, 34.0, th.text, Align::Left);
        ui.dim(r.cut_top(24), &now.date());
        r.cut_top(10);
        any |= row(ui, &mut r, "24-hour clock", "", &mut self.s.clock_24h);
        r.cut_top(6);
        title(ui, &mut r, "Where are you?");
        let f = r.cut_top(34);
        ui.field("find-city", rect(f.x, f.y, f.w.min(320), f.h), &mut self.find, "Search for a big city nearby");
        r.cut_top(6);
        let q = self.find.to_lowercase();
        let zones: Vec<&str> = clock::zones().map(|z| z.0).filter(|z| city(z).to_lowercase().contains(&q)).collect();
        let t = clock::now();
        ui.scroll("zones", r, zones.len() as i32 * 32, |ui, mut c| {
            for z in &zones {
                let row = c.cut_top(32);
                if ui.item(id_of(("zone", z)), row, self.s.zone == *z).click {
                    self.s.zone = z.to_string();
                    any = true;
                }
                let mut l = row.inset2(12, 0);
                let right = l.cut_right(90);
                ui.label(l, &city(z));
                ui.text(right, &clock::local(z, t).time(self.s.clock_24h), Font::Ui, 13.5, th.dim, Align::Right);
            }
        });
        any
    }

    fn mouse(&mut self, ui: &mut Ui, mut r: Rect) -> bool {
        let mut any = false;
        title(ui, &mut r, "Pointer speed");
        let mut at = match self.s.pointer_speed {
            v if v < 0.6 => 0,
            v if v < 0.9 => 1,
            v if v < 1.2 => 2,
            v if v < 1.7 => 3,
            _ => 4,
        };
        let c = r.cut_top(38);
        if ui.choice(rect(c.x, c.y, c.w.min(460), c.h), &["Slowest", "Slow", "Normal", "Fast", "Fastest"], &mut at) {
            self.s.pointer_speed = [0.5, 0.75, 1.0, 1.4, 2.0][at];
            any = true;
        }
        r.cut_top(14);
        any |= row(ui, &mut r, "Tap the touchpad to click", "Two fingers for a right click", &mut self.s.tap_to_click);
        any |= row(ui, &mut r, "Natural scrolling", "The page follows your fingers, as on a phone", &mut self.s.natural_scroll);
        any
    }

    fn speed(&mut self, ui: &mut Ui, mut r: Rect) -> bool {
        let mut any = row(
            ui,
            &mut r,
            "The window you use goes first",
            "It gets most of the processor and the disk whenever something else wants them too",
            &mut self.s.focus_boost,
        );
        any |= row(
            ui,
            &mut r,
            "Let unused apps nap when memory runs low",
            "They are paused and packed away, and carry on where they were when you click them. Without this, a full memory makes everything slow",
            &mut self.s.nap,
        );
        r.cut_top(8);
        ui.para(
            r,
            "An app that is about to use up all memory is always put on hold, whatever you choose here. The alternative is a frozen PC.",
            13.5,
            ui.th.dim,
        );
        any
    }

    fn about(&mut self, ui: &mut Ui, mut r: Rect) {
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        let field = |t: &str, k: &str| t.lines().find_map(|l| l.strip_prefix(k)?.split_once(':').map(|v| v.1.trim().to_string()));
        let cpu = field(&read("/proc/cpuinfo"), "model name").unwrap_or("Unknown".into());
        let mem = field(&read("/proc/meminfo"), "MemTotal").and_then(|m| m.split(' ').next()?.parse::<u64>().ok()).unwrap_or(0);
        let id = |n: &str| read(&format!("/sys/class/dmi/id/{n}")).trim().to_string();
        let pc = format!("{} {}", id("sys_vendor"), id("product_name"));
        let by = match graphics::drawer() {
            Drawer::Chip(whose) => format!("Drawn by {whose}"),
            Drawer::Processor(because) => format!("Drawn by the processor: {because}"),
        };
        let kernel = read("/proc/sys/kernel/osrelease");
        let h = r.cut_top(40);
        ui.text(h, &format!("Candor {}", Version::read(ABOUT).unwrap_or_default().name), Font::Bold, 26.0, ui.th.text, Align::Left);
        ui.dim(r.cut_top(26), "The computer that tells you the truth");
        r.cut_top(10);
        for (k, v) in [
            ("This PC", if pc.trim().is_empty() { "Unknown".into() } else { pc.trim().to_string() }),
            ("Processor", cpu),
            ("3D graphics", by),
            ("Memory", words::size(mem * 1024)),
            ("Linux", kernel.trim().to_string()),
            ("Started from", if self.trying { "A stick or disc, nothing is kept".into() } else { "This PC's disk".to_string() }),
        ] {
            let mut l = r.cut_top(28);
            let a = l.cut_left(130);
            ui.dim(a, k);
            ui.label(l, &v);
        }
        r.cut_top(14);
        ui.para(
            r,
            "Candor is free software, built from Linux, BusyBox, musl, e2fsprogs and GRUB, with a desktop of its own. \
             The licences are in /usr/share/licences.",
            13.5,
            ui.th.dim,
        );
    }
}

fn city(zone: &str) -> String {
    zone.rsplit('/').next().unwrap_or(zone).replace('_', " ")
}

/// All of it is one click away from the taskbar. Two places for the same
/// thing would only be one more place to look.
fn sound(ui: &mut Ui, mut r: Rect) {
    title(ui, &mut r, "It is all behind the speaker in the taskbar");
    ui.para(
        r.cut_top(72),
        "How loud everything is, and each program on its own. Where sound comes out. Who may listen to the microphone. And if you hear nothing, why.",
        14.0,
        ui.th.dim,
    );
    open(ui, r, Act::ShowSound);
}

fn screens(ui: &mut Ui, mut r: Rect) {
    title(ui, &mut r, "It is all behind Windows+P");
    ui.para(
        r.cut_top(90),
        "How many dots a screen shows. And with a second one: whether it gives you more room or shows the same, and where it stands. The taskbar has a symbol for it as long as there is more than one.",
        14.0,
        ui.th.dim,
    );
    open(ui, r, Act::ShowScreens);
}

fn bluetooth(ui: &mut Ui, mut r: Rect) {
    title(ui, &mut r, "It is all behind the Bluetooth symbol in the taskbar");
    ui.para(
        r.cut_top(90),
        "Headphones, speakers, keyboards and mice without a cable: connect them, see how full their batteries are, and why one does not work. A PC that has no Bluetooth has no such symbol. A small USB adapter adds both.",
        14.0,
        ui.th.dim,
    );
    open(ui, r, Act::ShowBluetooth);
}

fn open(ui: &mut Ui, mut r: Rect, what: Act) {
    if ui.button(r.cut_top(34).cut_left(Ui::button_width("Open it")), "Open it", Kind::Main) {
        if let Ok(mut l) = Link::connect() {
            l.send(&ToSteward::Do(what));
            l.flush();
        }
    }
}

fn title(ui: &mut Ui, r: &mut Rect, t: &str) {
    let c = r.cut_top(30);
    ui.text(rect(c.x, c.y, c.w, 24), t, Font::Bold, 15.0, ui.th.text, Align::Left);
}

pub fn row(ui: &mut Ui, r: &mut Rect, name: &str, about: &str, on: &mut bool) -> bool {
    let w = r.w - 76;
    let lines = if about.is_empty() { 0 } else { text::wrap(Font::Ui, 13.0, about, (w - 14) as f32).len() as i32 };
    let mut c = r.cut_top(44 + lines * text::line_height(13.0));
    r.cut_top(10);
    ui.card(c);
    c = c.inset2(14, 0);
    let sw = c.cut_right(48);
    let changed = ui.toggle(sw, name, on);
    if about.is_empty() {
        ui.label(c, name);
    } else {
        ui.label(rect(c.x, c.y + 10, w, 20), name);
        ui.para(rect(c.x, c.y + 32, w - 14, c.h), about, 13.0, ui.th.dim);
    }
    changed
}

impl App for SettingsApp {
    fn id(&self) -> &'static str {
        "settings"
    }
    fn title(&self) -> String {
        "Settings".into()
    }
    fn size(&self) -> (i32, i32) {
        (780, 560)
    }
    fn min_size(&self) -> (i32, i32) {
        (640, 420)
    }
    fn settings(&mut self, s: &Settings) {
        self.s = s.clone();
    }
    fn wait(&self) -> Option<Duration> {
        (self.page == 2).then_some(Duration::from_secs(10))
    }
    fn fds(&self) -> Vec<(i32, bool)> {
        self.updates.fd().map(|f| (f, false)).into_iter().collect()
    }
    fn ready(&mut self) -> bool {
        self.updates.read()
    }
    fn tick(&mut self) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        let mut r = ui.full();
        let mut side = r.cut_left(212);
        ui.cv.fill(rect(side.right() - 1, 0, 1, side.h), th.line);
        side = side.inset(10);
        for (i, (name, ic)) in PAGES.iter().enumerate() {
            let mut c = side.cut_top(38);
            if ui.item(id_of(("page", i)), c, self.page == i).click && self.page != i {
                self.page = i;
                self.find.clear();
                self.updates.attend(i == UPDATES);
                ui.mem.focus = 0;
            }
            let k = c.cut_left(38);
            ui.icon(k, ic, 18, if self.page == i { th.accent } else { th.dim });
            ui.label(c, name);
        }
        if self.failed {
            let c = r.cut_bottom(40);
            ui.cv.fill(c, th.trouble_soft);
            ui.label(c.inset2(16, 0), "This change could not be kept: the disk is full or cannot be written to.");
        }
        let r = r.inset2(24, 20);
        let any = match self.page {
            0 => self.look(ui, r),
            1 => {
                screens(ui, r);
                false
            }
            2 => self.keyboard(ui, r),
            3 => self.clock(ui, r),
            4 => self.mouse(ui, r),
            5 => {
                sound(ui, r);
                false
            }
            6 => {
                bluetooth(ui, r);
                false
            }
            7 => self.speed(ui, r),
            UPDATES => self.updates.ui(ui, r, &mut self.s),
            _ => {
                self.about(ui, r);
                false
            }
        };
        if any {
            self.save();
        }
    }
}
