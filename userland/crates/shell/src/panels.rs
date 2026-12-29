//! The parts of the screen that belong to the desktop itself: taskbar, Start
//! menu, the Why panel, notices, desktop icons and small menus.

use crate::desk::{Place, Desktop, BAR};
use candor_core::bluetooth::Ask as Look;
use candor_core::net::WifiAsk;
use candor_core::proto::{Act, DriveState, Entry, RunState, Span, ToSteward};
use candor_core::settings::home;
use candor_core::sound::{Ask, Doing};
use candor_core::why::Level;
use candor_core::installed::{self, Installed};
use candor_core::{apps, calc, clock, program, windows, words};
use candor_ui::canvas::{rgb, rgba, scale};
use candor_ui::geom::{rect, Rect};
use candor_ui::text::{self, Font};
use candor_ui::theme::bar;
use candor_ui::ui::{app_tile, draw_pass, entry, event_pass, id_of, own_picture, separator, tile, Align, Button, Ev, Kind, Mem, MenuItem, Ui};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelId {
    Bar,
    Start,
    Why,
    Net,
    /// Bluetooth.
    Devices,
    Sound,
    /// Which screens are used, and how.
    Screens,
    Toasts,
    /// What the volume keys show for a moment.
    Flash,
    Menu,
    Icons,
}

impl PanelId {
    pub const TOP_DOWN: [PanelId; 11] = [
        PanelId::Menu, PanelId::Flash, PanelId::Toasts, PanelId::Why, PanelId::Net, PanelId::Devices, PanelId::Sound, PanelId::Screens, PanelId::Start,
        PanelId::Bar, PanelId::Icons,
    ];
    /// Those that share a corner of the screen.
    const CORNER: [PanelId; 5] = [PanelId::Why, PanelId::Net, PanelId::Devices, PanelId::Sound, PanelId::Screens];
}

#[derive(Default)]
pub struct Panel {
    pub r: Rect,
    pub open: bool,
    pub dirty: bool,
    pub px: Vec<u32>,
    pub mem: Mem,
}

#[derive(Clone, Debug)]
pub enum MenuFor {
    Desktop,
    Window(u32),
    /// Which one of `Desktop::installed`.
    Program(u32),
}

/// Things panels ask the desktop to do.
pub enum Do {
    Toggle(PanelId),
    Hide(PanelId),
    Launch(String, Vec<String>),
    Window(u32),
    Focus(u32),
    CloseWindow(u32),
    Tell(ToSteward),
    /// Change the volume, and show it.
    Loud(Ask),
    Screens(crate::screens::Wish),
    NextLayout,
    Dismiss(usize),
    Menu((i32, i32), MenuFor),
    /// Remove a program's file from the Start menu's folder.
    Forget(PathBuf),
}

#[derive(Default)]
pub struct Data {
    query: String,
    chosen: usize,
    found: Vec<PathBuf>,
    /// The Start menu was opened with the power button.
    pub power: bool,
    pub hidden: Vec<u32>,
    pub history: Vec<Span>,
    pub toasts: Vec<(Entry, Instant)>,
    pub menu: Option<((i32, i32), MenuFor)>,
    pub new_wallpaper: bool,
    icons: Vec<Icon>,
    icon_chosen: Option<usize>,
    pub net: crate::networks::View,
    pub devices: crate::devices::View,
    pub sound: crate::sounds::View,
    pub arrange: crate::screens::View,
    /// Since when the volume is shown, and whether it is the microphone's.
    pub flash: Option<(Instant, bool)>,
    /// Height the Why panel's contents asked for.
    want: i32,
}

struct Icon {
    label: String,
    app: String,
    pic: (&'static str, u32),
    args: Vec<String>,
}

fn open(app: &str, args: &[&str]) -> Do {
    Do::Launch(app.into(), args.iter().map(|a| a.to_string()).collect())
}

/// The icon and colour a file or folder is shown with.
fn face(path: &Path) -> (&'static str, u32) {
    if path.is_dir() {
        return ("folder", 0xE0A02B);
    }
    match apps::for_file(path) {
        "program" => program::glance(path).map_or(("app-window", 0x8A93A3), |g| (g.0, g.1)),
        "pictures" => ("image", 0x8A5BC7),
        "music" => ("music", 0xC2487B),
        "files" => ("file-archive", 0x9A6B2F),
        "browser" => ("globe", 0x3559C7),
        _ => ("file-text", 0x5B86B5),
    }
}

/// Open a file or folder with whatever opens it.
fn open_file(path: &Path) -> (String, Vec<String>) {
    if path.is_dir() { ("files".into(), vec![path.to_string_lossy().into_owned()]) } else { apps::opener(path) }
}

impl Desktop {
    pub fn make_panels(&mut self) {
        for id in PanelId::TOP_DOWN {
            self.panels.insert(id, Panel { dirty: true, ..Default::default() });
        }
        self.read_installed();
        self.read_desktop_folder();
        for id in [PanelId::Bar, PanelId::Icons] {
            self.open_panel(id, true);
        }
    }

    /// Which programs from elsewhere have a place in the Start menu.
    pub fn read_installed(&mut self) {
        self.installed = installed::list();
        self.web = installed::browser();
        for id in [PanelId::Bar, PanelId::Start] {
            self.panel_changed(id);
        }
    }

    /// What is on the desktop: the usual places, then the Desktop folder.
    pub fn read_desktop_folder(&mut self) {
        let icon = |label: &str, app, pic, args: &[&str]| Icon {
            label: label.into(),
            app: String::from(app),
            pic,
            args: args.iter().map(|a| a.to_string()).collect(),
        };
        let mut v = vec![
            icon("This PC", "files", ("monitor", 0x3E6FB5), &["pc:"]),
            icon("Recycle Bin", "files", ("trash-2", 0x6B7A90), &["recycle:"]),
        ];
        if self.state.trying {
            v.push(icon("Install Candor", "install", ("disc-3", 0x3559C7), &[]));
        }
        let mut own: Vec<_> = std::fs::read_dir(home().join("Desktop")).map(|d| d.flatten().collect()).unwrap_or_default();
        own.sort_by_key(|e| e.file_name());
        for e in own.iter().take(40) {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            // who opens it is only settled when it is opened
            let path = e.path().to_string_lossy().into_owned();
            v.push(Icon { label: name, app: String::new(), pic: face(&e.path()), args: vec![path] });
        }
        self.data.icons = v;
        self.panel_changed(PanelId::Icons);
    }

    fn panel_rect(&self, id: PanelId) -> Rect {
        // as if the main screen were the only one, and began at 0, 0
        let main = self.main();
        let room = rect(0, 0, main.w, main.h - BAR);
        if id == PanelId::Menu {
            let Some(((x, y), what)) = &self.data.menu else { return rect(0, 0, 0, 0) };
            let room = self.room_of(self.screen_at(*x, *y));
            let items = self.menu_items(what);
            let h = items.iter().map(|i| if i.0.label.is_empty() { 9 } else { 32 }).sum::<i32>() + 12;
            let w = 250;
            let y = if y + h > room.bottom() { y - h } else { *y };
            return rect((*x).min(room.right() - w - 4), y.max(room.y + 4), w, h);
        }
        let r = match id {
            PanelId::Bar => rect(0, main.h - BAR, main.w, BAR),
            PanelId::Start => {
                let h = 560.min(room.h - 16);
                rect(8, room.h - h - 8, 640.min(main.w - 16), h)
            }
            PanelId::Why => {
                let h = self.data.want.clamp(200, room.h - 16);
                rect(main.w - 468.min(main.w - 8), room.h - h - 8, 460.min(main.w - 16), h)
            }
            PanelId::Net => {
                let h = self.data.net.want.clamp(120, room.h - 16);
                rect(main.w - 408.min(main.w - 8), room.h - h - 8, 400.min(main.w - 16), h)
            }
            PanelId::Devices => {
                let h = self.data.devices.want.clamp(120, room.h - 16);
                rect(main.w - 408.min(main.w - 8), room.h - h - 8, 400.min(main.w - 16), h)
            }
            PanelId::Sound => {
                let h = self.data.sound.want.clamp(120, room.h - 16);
                rect(main.w - 408.min(main.w - 8), room.h - h - 8, 400.min(main.w - 16), h)
            }
            PanelId::Screens => {
                let h = self.data.arrange.want.clamp(120, room.h - 16);
                rect(main.w - 408.min(main.w - 8), room.h - h - 8, 400.min(main.w - 16), h)
            }
            PanelId::Flash => {
                let h = crate::sounds::flash_height(&self.state.sound, self.data.flash.is_some_and(|f| f.1));
                rect((main.w - crate::sounds::FLASH_WIDTH) / 2, room.h - h - 24, crate::sounds::FLASH_WIDTH, h)
            }
            PanelId::Toasts => {
                let asking = crate::sounds::waiting(&self.state.sound).count() as i32;
                let h: i32 = self.data.toasts.iter().map(|t| toast_height(&t.0) + 10).sum::<i32>() + asking * (QUESTION + 10);
                // beside the "Why?" panel rather than over it, if there is room
                let beside = match () {
                    _ if main.w < 880 => 0,
                    _ if self.panels[&PanelId::Why].open => 468,
                    _ if [PanelId::Net, PanelId::Devices, PanelId::Sound, PanelId::Screens].iter().any(|p| self.panels[p].open) => 408,
                    _ => 0,
                };
                rect(main.w - 398 - beside, room.h - h - 2, 390, h)
            }
            PanelId::Menu => unreachable!(),
            PanelId::Icons => {
                let rows = (room.h - 16) / 98;
                let n = self.data.icons.len() as i32;
                let cols = (n + rows - 1) / rows.max(1);
                rect(8, 8, cols * 96, rows.min(n) * 98)
            }
        };
        r.translate(main.x, main.y)
    }

    pub fn open_panel(&mut self, id: PanelId, open: bool) {
        if open {
            match id {
                PanelId::Start => {
                    if candor_core::windows::here() {
                        self.read_installed(); // an installer may have just finished
                    }
                    self.data.query.clear();
                    self.data.chosen = 0;
                    self.data.found = list_files();
                    self.panels.get_mut(&id).unwrap().mem.focus = id_of("search");
                }
                PanelId::Why => {
                    self.tell(ToSteward::History);
                    if self.data.want == 0 {
                        self.data.want = 460;
                    }
                }
                PanelId::Net => {
                    self.data.net = crate::networks::View::new(&self.state);
                    self.tell(ToSteward::Wifi(WifiAsk::Watch(true)));
                }
                PanelId::Devices => {
                    self.data.devices = crate::devices::View::new(&self.state);
                    self.tell(ToSteward::Bluetooth(Look::Watch(true)));
                }
                // it is opened again when the screens change
                PanelId::Screens if !self.panels[&id].open => self.data.arrange = crate::screens::View::new(),
                PanelId::Sound => {
                    self.data.sound = crate::sounds::View::new();
                    self.tell(ToSteward::Sound(Ask::Meters(true)));
                }
                _ => {}
            }
            if PanelId::CORNER.contains(&id) {
                for other in PanelId::CORNER {
                    if other != id && self.panels[&other].open {
                        self.open_panel(other, false);
                    }
                }
            }
        } else if id == PanelId::Start {
            self.data.power = false;
        } else if id == PanelId::Net && self.panels[&id].open {
            self.data.net = Default::default(); // there may be a password in it
            self.tell(ToSteward::Wifi(WifiAsk::Watch(false)));
        } else if id == PanelId::Devices && self.panels[&id].open {
            self.data.devices = Default::default();
            self.tell(ToSteward::Bluetooth(Look::Watch(false)));
        } else if id == PanelId::Sound && self.panels[&id].open {
            self.data.sound = Default::default();
            self.tell(ToSteward::Sound(Ask::Meters(false)));
        }
        let p = &self.panels[&id];
        let old = p.r;
        if p.open {
            self.hurt(old.inset(-SHADE));
        }
        let r = self.panel_rect(id);
        let p = self.panels.get_mut(&id).unwrap();
        p.open = open;
        p.dirty = open;
        if open {
            p.r = r;
        } else {
            // give the memory back
            p.px = Vec::new();
            p.mem = Mem::default();
        }
        if id != PanelId::Bar {
            self.panel_changed(PanelId::Bar);
        }
        if PanelId::CORNER.contains(&id) && self.panels[&PanelId::Toasts].open {
            self.open_panel(PanelId::Toasts, true); // make way, or come back
        }
        self.repoint();
    }

    /// Has somebody asked for something that lies above all windows?
    pub fn panels_called(&self) -> bool {
        self.switch.is_some() || [PanelId::Start, PanelId::Why, PanelId::Net, PanelId::Devices, PanelId::Sound, PanelId::Screens, PanelId::Menu].iter().any(|p| self.panels[p].open)
    }

    /// A film or a game that has the whole screen has the taskbar's part too.
    pub fn mind_bar(&mut self) {
        // it does so as well while somebody works on another screen
        let on_main = |w: &&crate::desk::Win| w.shown() && !w.frame().intersect(&self.main()).is_empty();
        let front = self.front.and_then(|f| self.win(f)).filter(on_main);
        let whole = front.or_else(|| self.wins.iter().rev().find(on_main).filter(|_| self.front.is_some())).is_some_and(|w| w.place == Place::Full);
        let open = !whole || self.panels_called();
        if self.panels[&PanelId::Bar].open != open {
            self.open_panel(PanelId::Bar, open);
        }
    }

    pub fn panel_changed(&mut self, id: PanelId) {
        if let Some(p) = self.panels.get_mut(&id) {
            p.dirty = true;
        }
    }

    pub fn panel_event(&mut self, id: PanelId, ev: Ev) {
        if id == PanelId::Screens && matches!(ev, Ev::Down { .. }) {
            self.data.arrange.asked = true;
        }
        let Some(mut p) = self.panels.remove(&id) else { return };
        let mut data = std::mem::take(&mut self.data);
        let mut acts = Vec::new();
        let mouse = if ev == Ev::Leave { (-1, -1) } else { (self.px as i32 - p.r.x, self.py as i32 - p.r.y) };
        let quiet = matches!(ev, Ev::Move | Ev::Leave);
        let out = event_pass(&mut p.mem, self.th, p.r.w, p.r.h, ev, mouse, |ui| self.describe(id, ui, &mut data, &mut acts));
        p.dirty |= !quiet || out.hot_changed || p.mem.dragging() || id == PanelId::Why;
        p.mem.cmds.clear();
        self.data = data;
        self.panels.insert(id, p);
        if matches!(self.target(), crate::desk::Target::Panel(on) if *on == id) {
            self.set_cursor(out.cursor);
        }
        for a in acts {
            self.act(a);
        }
    }

    /// Redraw the panels that need it.
    pub fn draw_panels(&mut self) {
        for id in PanelId::TOP_DOWN {
            if !self.panels[&id].open || !self.panels[&id].dirty {
                continue;
            }
            // twice if the first attempt finds that it needs another size
            for _ in 0..2 {
                let r = self.panel_rect(id);
                let mut p = self.panels.remove(&id).unwrap();
                self.hurt(p.r.union(&r).inset(-SHADE));
                p.r = r;
                p.dirty = false;
                p.px.clear();
                p.px.resize((r.w * r.h).max(0) as usize, 0);
                let mut data = std::mem::take(&mut self.data);
                let mouse = (self.px as i32 - r.x, self.py as i32 - r.y);
                draw_pass(&mut p.mem, self.th, &mut p.px, r.w, r.h, mouse, |ui| self.describe(id, ui, &mut data, &mut Vec::new()));
                self.data = data;
                self.panels.insert(id, p);
                if self.panel_rect(id) == r {
                    break;
                }
            }
        }
    }

    fn describe(&self, id: PanelId, ui: &mut Ui, d: &mut Data, out: &mut Vec<Do>) {
        match id {
            PanelId::Bar => self.bar(ui, out),
            PanelId::Start => self.start(ui, d, out),
            PanelId::Why => self.why(ui, d, out),
            PanelId::Net => crate::networks::draw(&self.state, ui, &mut d.net, out),
            PanelId::Devices => crate::devices::draw(&self.state, ui, &mut d.devices, out),
            PanelId::Sound => crate::sounds::draw(&self.state, ui, &mut d.sound, out),
            PanelId::Screens => crate::screens::draw(&self.scr, ui, &mut d.arrange, out),
            PanelId::Flash => crate::sounds::flash(&self.state.sound, d.flash.is_some_and(|f| f.1), ui),
            PanelId::Toasts => self.toasts(ui, d, out),
            PanelId::Menu => self.menu(ui, d, out),
            PanelId::Icons => self.icons(ui, d, out),
        }
    }

    // ---- taskbar ----

    fn bar(&self, ui: &mut Ui, out: &mut Vec<Do>) {
        let mut r = ui.full();
        ui.cv.fill(r, bar::BACK);
        ui.cv.fill(rect(0, 0, r.w, 1), bar::EDGE);
        r.cut_top(1);

        // Start
        let b = r.cut_left(54).inset2(4, 4);
        let up = self.panels.get(&PanelId::Start).is_some_and(|p| p.open);
        if bar_button(ui, "start", b, up).click {
            out.push(Do::Toggle(PanelId::Start));
        }
        logo(ui, b.centered(24, 24), rgb(0xffffff));

        // from the right: clock, then what there is to know
        let l = clock::local(&self.settings.zone, clock::now());
        let c = r.cut_right(88).inset2(2, 4);
        let mut face = c.inset2(8, 1);
        ui.text(face.cut_top(18), &l.time(self.settings.clock_24h), Font::Bold, 13.5, bar::TEXT, Align::Right);
        ui.text(face, &l.short_date(), Font::Ui, 12.0, bar::DIM, Align::Right);

        if let Some(b) = &self.state.battery {
            let ic = match b.percent {
                _ if b.charging => "battery-charging",
                p if p <= 20.0 => "battery-low",
                _ => "battery",
            };
            let label = format!("{:.0}%", b.percent);
            let w = text::measure(Font::Ui, 12.5, &label) as i32 + 32;
            let mut a = r.cut_right(w);
            ui.icon(a.cut_left(26), ic, 18, if b.percent <= 10.0 && !b.charging { bar::TROUBLE } else { bar::DIM });
            ui.text(a, &label, Font::Ui, 12.5, bar::DIM, Align::Left);
        }
        let sound = &self.state.sound;
        let b = r.cut_right(36).inset2(2, 7);
        let h = bar_button(ui, "sound", b, self.panels.get(&PanelId::Sound).is_some_and(|p| p.open));
        match ui.ev {
            _ if h.click => out.push(Do::Toggle(PanelId::Sound)),
            Some(Ev::Scroll(l)) if h.hover => out.push(Do::Loud(Ask::Nudge(if l > 0.0 { -5 } else { 5 }))),
            Some(Ev::Up { button: Button::Middle }) if h.hover => out.push(Do::Loud(Ask::ToggleMute)),
            _ => {}
        }
        crate::sounds::symbol(sound, ui, b);
        if crate::sounds::listened(sound) {
            let b = r.cut_right(32).inset2(1, 7);
            if bar_button(ui, "mic", b, false).click {
                out.push(Do::Toggle(PanelId::Sound));
            }
            ui.icon(b, "mic", 17, bar::BUSY);
        }
        let b = r.cut_right(36).inset2(2, 7);
        if bar_button(ui, "net", b, self.panels.get(&PanelId::Net).is_some_and(|p| p.open)).click {
            out.push(Do::Toggle(PanelId::Net));
        }
        crate::networks::symbol(&self.state, ui, b);
        if self.state.bluetooth.there() {
            let b = r.cut_right(32).inset2(1, 7);
            if bar_button(ui, "bluetooth", b, self.panels.get(&PanelId::Devices).is_some_and(|p| p.open)).click {
                out.push(Do::Toggle(PanelId::Devices));
            }
            crate::devices::symbol(&self.state.bluetooth, ui, b);
        }
        if self.scr.several() {
            let b = r.cut_right(32).inset2(1, 7);
            if bar_button(ui, "screens", b, self.panels.get(&PanelId::Screens).is_some_and(|p| p.open)).click {
                out.push(Do::Toggle(PanelId::Screens));
            }
            crate::screens::symbol(ui, b);
        }
        if self.settings.layouts.len() > 1 {
            let k = r.cut_right(38).inset2(2, 7);
            if bar_button(ui, "layout", k, false).click {
                out.push(Do::NextLayout);
            }
            let name: String = self.layout_name().chars().take(2).collect::<String>().to_uppercase();
            ui.text(k, &name, Font::Bold, 12.5, bar::DIM, Align::Center);
        }

        // How the PC is doing, in words
        let (level, mood) = if self.steward.is_some() || !self.state.mood.is_empty() {
            (self.state.level, if self.state.mood.is_empty() { "Looking…" } else { &self.state.mood })
        } else {
            (Level::Good, "…")
        };
        let calm = level == Level::Good;
        let tail = if calm { "" } else { "Why?" };
        let mw = text::measure(Font::Ui, 13.5, mood).ceil() as i32;
        let tw = if calm { 0 } else { text::measure(Font::Bold, 13.5, tail).ceil() as i32 + 10 };
        let w = mw + tw + 42;
        r.cut_right(6);
        let p = r.cut_right(w).inset2(0, 7);
        let up = self.panels.get(&PanelId::Why).is_some_and(|p| p.open);
        let id = id_of("mood");
        let h = ui.hit(id, p);
        if h.click {
            out.push(Do::Toggle(PanelId::Why));
        }
        let color = bar::level(level);
        ui.cv.round_rect(p, 15, scale(color, if calm { 26 } else { 52 }));
        if h.hover || up {
            ui.cv.round_rect(p, 15, bar::HOVER);
        }
        ui.cv.round_rect(rect(p.x + 13, p.y + p.h / 2 - 4, 8, 8), 4, color);
        let mut t = rect(p.x + 30, p.y, mw + 2, p.h);
        ui.text(t, mood, Font::Ui, 13.5, bar::TEXT, Align::Left);
        if !calm {
            t = rect(t.right() + 8, p.y, tw, p.h);
            ui.text(t, tail, Font::Bold, 13.5, color, Align::Left);
        }

        // USB drives: may I pull it out?
        for d in &self.state.drives {
            r.cut_right(6);
            let (words, color) = match &d.state {
                DriveState::Safe => ("safe to unplug".to_string(), bar::GOOD),
                // The number we have is only what has been handed over so far.
                // In the middle of a long copy it would sound like the end.
                DriveState::Writing { .. } => ("wait, still writing".into(), bar::BUSY),
                DriveState::ReadOnly => ("read only".into(), bar::DIM),
                DriveState::Unreadable => ("cannot be read".into(), bar::TROUBLE),
            };
            let name = text::ellipsize(Font::Bold, 13.0, &d.name, 90.0);
            let nw = text::measure(Font::Bold, 13.0, &name).ceil() as i32;
            let ww = text::measure(Font::Ui, 13.0, &words).ceil() as i32;
            let p = r.cut_right(nw + ww + 46).inset2(0, 7);
            let h = bar_button(ui, &d.device, p, false);
            if h.click {
                out.push(open("files", &[&d.path]));
            }
            ui.cv.round_border(p, 6, 1.0, bar::EDGE);
            ui.icon(rect(p.x + 8, p.y, 18, p.h), "usb", 16, color);
            ui.text(rect(p.x + 31, p.y, nw + 2, p.h), &name, Font::Bold, 13.0, bar::TEXT, Align::Left);
            ui.text(rect(p.x + 37 + nw, p.y, ww + 2, p.h), &words, Font::Ui, 13.0, color, Align::Left);
        }
        r.cut_right(8);

        // pinned apps that are not open yet, then the open windows
        let web = self.web.as_ref();
        for app in ["files", "browser", "notepad", "terminal"] {
            let web = web.filter(|_| app == "browser");
            let sign = web.map_or(app.to_string(), |w| w.sign());
            if self.wins.iter().any(|w| w.mapped && self.sign(w) == sign) || self.state.apps.iter().any(|a| a.starting && a.sign() == sign) {
                continue;
            }
            let b = r.cut_left(42).inset2(2, 5);
            if bar_button(ui, app, b, false).click {
                out.push(web.map_or(open(app, &[]), |w| Do::Launch("program".into(), w.args(None))));
            }
            app_tile(&mut ui.cv, b.centered(24, 24), &sign);
        }
        r.cut_left(4);
        let mut wins: Vec<_> = self.wins.iter().filter(|w| w.mapped && !w.aside).collect();
        wins.sort_by_key(|w| w.id);
        let open = |id: &str| wins.iter().any(|w| w.run_id.as_deref() == Some(id));
        let starting: Vec<_> = self.state.apps.iter().filter(|a| a.starting && !open(&a.id)).collect();
        let each = (r.w / (wins.len() + starting.len()).max(1) as i32).clamp(30, 190);
        for w in wins {
            let b = r.cut_left(each).inset2(2, 5);
            let front = self.front == Some(w.id);
            let h = bar_button(ui, &w.id.to_string(), b, front);
            if h.click {
                out.push(Do::Window(w.id));
            }
            if h.right {
                let m = self.main();
                out.push(Do::Menu((m.x + b.x, m.bottom() - BAR - 4), MenuFor::Window(w.id)));
            }
            if h.hover && matches!(ui.ev, Some(Ev::Up { button: Button::Middle })) {
                out.push(Do::CloseWindow(w.id));
            }
            if front {
                ui.cv.round_rect(rect(b.x + b.w / 2 - 11, b.bottom() - 2, 22, 3), 1, bar::ACCENT);
            }
            let mut t = b;
            let i = t.cut_left(34.min(b.w)).centered(22, 22);
            app_tile(&mut ui.cv, i, self.sign(w));
            let run = self.run_state(w);
            if self.state.sound.playing.iter().any(|p| p.doing == Doing::Playing && w.run_id.as_ref() == Some(&p.id)) {
                let c = rect(i.right() - 8, i.bottom() - 9, 15, 15);
                ui.cv.round_rect(c, 7, bar::BACK);
                ui.icon(c, "volume-2", 11, bar::TEXT);
            }
            if run != RunState::Running {
                ui.cv.round_rect(i, 5, scale(bar::BACK, 150));
                let ic = if run == RunState::Napping { "moon" } else { "pause" };
                ui.icon(i, ic, 16, rgb(0xffffff));
            }
            t.cut_right(6);
            if t.w > 20 {
                let c = if front {
                    bar::TEXT
                } else if run != RunState::Running {
                    scale(bar::DIM, 160)
                } else {
                    bar::DIM
                };
                // some windows of programs from elsewhere have no title at all
                let of = self.state.apps.iter().find(|a| w.title.is_empty() && w.app_id == "program" && w.run_id.as_ref() == Some(&a.id));
                let name = of.map_or(if w.title.is_empty() { w.name() } else { &w.title }, |a| &a.name);
                ui.text(t, name, Font::Ui, 13.0, c, Align::Left);
            }
        }
        for a in starting {
            let mut t = r.cut_left(each).inset2(2, 5);
            let i = t.cut_left(34.min(t.w)).centered(22, 22);
            app_tile(&mut ui.cv, i, a.sign());
            ui.cv.round_rect(i, 5, scale(bar::BACK, 150));
            t.cut_right(6);
            if t.w > 20 {
                ui.text(t, &format!("Opening {}…", a.name), Font::Ui, 13.0, scale(bar::DIM, 200), Align::Left);
            }
        }
    }

    // ---- Start ----

    fn start(&self, ui: &mut Ui, d: &mut Data, out: &mut Vec<Do>) {
        let th = ui.th;
        let full = ui.full();
        ui.cv.round_rect(full, 12, th.back);
        ui.cv.round_border(full, 12, 1.0, th.line);
        let mut r = full.inset(14);

        // left: places and power
        let mut side = r.cut_left(178);
        r.cut_left(14);
        let mut head = side.cut_top(44);
        logo(ui, head.cut_left(34).centered(26, 26), th.accent);
        ui.text(head, "Candor", Font::Bold, 18.0, th.text, Align::Left);
        side.cut_top(6);
        for (label, ic, app, arg) in [
            ("Documents", "file-text", "files", Some("Documents")),
            ("Pictures", "image", "files", Some("Pictures")),
            ("Music", "music", "files", Some("Music")),
            ("Downloads", "download", "files", Some("Downloads")),
            ("This PC", "monitor", "files", None),
            ("Settings", "settings", "settings", None),
            ("What happened?", "history", "taskmanager", Some("diary")),
        ] {
            let row = side.cut_top(36);
            let h = ui.item(id_of(label), row, false);
            ui.icon(rect(row.x + 8, row.y, 20, row.h), ic, 18, th.dim);
            ui.text(rect(row.x + 38, row.y, row.w - 40, row.h), label, Font::Ui, 14.0, th.text, Align::Left);
            if h.click {
                let args = match (app, arg) {
                    ("files", Some(a)) => vec![home().join(a).to_string_lossy().into_owned()],
                    ("files", None) => vec!["pc:".into()],
                    (_, Some(a)) => vec![a.to_string()],
                    _ => vec![],
                };
                out.push(Do::Launch(app.into(), args));
            }
        }
        let row = |side: &mut Rect| {
            let b = side.cut_bottom(36);
            side.cut_bottom(4);
            b
        };
        for (label, ic, msg) in [
            ("Shut down", "power", ToSteward::PowerOff),
            ("Restart", "rotate-ccw", ToSteward::Restart),
            ("Sleep", "moon", ToSteward::Sleep),
        ] {
            if label == "Sleep" && !crate::desk::can_sleep() {
                continue;
            }
            let b = row(&mut side);
            let main = d.power && label == "Shut down";
            let id = id_of(label);
            let h = ui.item(id, b, main);
            ui.icon(rect(b.x + 8, b.y, 20, b.h), ic, 18, if main { th.accent } else { th.dim });
            // a new version takes over at the next start, whenever that is
            let to = self.state.updates.after_restart().filter(|_| label == "Restart").map(|v| format!("Restart to {}", v.name));
            ui.text(rect(b.x + 38, b.y, b.w - 40, b.h), to.as_deref().unwrap_or(label), if main { Font::Bold } else { Font::Ui }, 14.0, th.text, Align::Left);
            if h.click {
                out.push(Do::Hide(PanelId::Start));
                out.push(Do::Tell(msg));
            }
        }
        ui.cv.fill(rect(r.x - 8, full.y + 14, 1, full.h - 28), th.line);

        // right: search, then apps or results
        let typed = ui.field("search", r.cut_top(38), &mut d.query, "Type to find an app, a file, or do a sum");
        r.cut_top(12);
        if typed.changed {
            d.chosen = 0;
        }
        if d.query.trim().is_empty() {
            // ours, with the browser in its place once there is one, then the rest
            let ours = apps::APPS.iter().filter(|a| a.id != "install" || self.state.trying);
            let ours = ours.map(|a| match &self.web {
                Some(w) if a.id == "browser" => Err(w),
                _ => Ok(a),
            });
            let others = self.installed.iter().filter(|i| self.web.as_ref() != Some(i)).map(Err);
            let all: Vec<Result<&apps::AppInfo, &Installed>> = ours.chain(others).collect();
            let cols = 4;
            let cw = r.w / cols;
            ui.scroll("apps", r, (all.len() as i32 + cols - 1) / cols * 104, |ui, a| {
                for (i, app) in all.iter().enumerate() {
                    let i = i as i32;
                    let c = rect(a.x + i % cols * cw, a.y + i / cols * 104, cw, 104).inset(3);
                    let (name, sign, start) = match app {
                        Ok(a) => (a.name, a.id.to_string(), open(a.id, &[])),
                        Err(p) => (p.name.as_str(), p.sign(), Do::Launch("program".into(), p.args(None))),
                    };
                    let h = ui.item(id_of((name, i)), c, false);
                    if h.click {
                        out.push(start);
                    }
                    if let (true, Err(p)) = (h.right, app) {
                        let at = self.installed.iter().position(|i| i == *p).unwrap_or(0);
                        let me = self.panel_rect(PanelId::Start);
                        out.push(Do::Menu((me.x + c.x + 20, me.y + c.y + 60), MenuFor::Program(at as u32)));
                    }
                    app_tile(&mut ui.cv, rect(c.x + (c.w - 44) / 2, c.y + 12, 44, 44), &sign);
                    ui.text(rect(c.x + 2, c.y + 62, c.w - 4, 24), name, Font::Ui, 13.0, th.text, Align::Center);
                }
            });
            if typed.done && d.power {
                out.push(Do::Tell(ToSteward::PowerOff));
            }
            return;
        }

        enum Hit<'a> {
            App(&'a apps::AppInfo),
            Program(&'a Installed),
            Networks,
            Devices,
            Sound,
            File(&'a Path),
            Sum(String),
        }
        let mut hits: Vec<Hit> = Vec::new();
        if d.query.contains(|c: char| c.is_ascii_digit()) && d.query.trim().parse::<f64>().is_err() {
            hits.extend(calc::eval(&d.query).map(|v| Hit::Sum(calc::show(v))));
        }
        hits.extend(installed::search(&self.installed, &d.query, true).into_iter().map(Hit::Program));
        // whoever has a browser does not need the app that gets one
        hits.extend(apps::search(&d.query).into_iter().filter(|a| a.id != "browser" || self.web.is_none()).map(Hit::App));
        hits.extend(installed::search(&self.installed, &d.query, false).into_iter().map(Hit::Program));
        let q = d.query.trim().to_lowercase();
        if ["wi-fi", "wifi", "internet", "network", "wireless"].iter().any(|w| w.starts_with(&q)) {
            hits.push(Hit::Networks);
        }
        if ["bluetooth", "headphones", "headset", "keyboard", "mouse", "wireless", "pair"].iter().any(|w| w.starts_with(&q)) {
            hits.push(Hit::Devices);
        }
        if ["sound", "volume", "audio", "speakers", "headphones", "microphone", "mute"].iter().any(|w| w.starts_with(&q)) {
            hits.push(Hit::Sound);
        }
        hits.extend(
            d.found
                .iter()
                .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains(&q)))
                .take(20)
                .map(|p| Hit::File(p)),
        );
        if let Some(k) = ui.key() {
            use candor_core::keys::Key;
            match k.key {
                Key::Down => d.chosen += 1,
                Key::Up => d.chosen = d.chosen.saturating_sub(1),
                _ => {}
            }
        }
        d.chosen = d.chosen.min(hits.len().saturating_sub(1));
        if hits.is_empty() {
            ui.para(r, "Nothing by that name. Candor looks at your apps, at files in your home folder, and works out sums.", 14.0, th.dim);
        }
        let mut go = typed.done.then_some(d.chosen);
        ui.scroll("hits", r, hits.len() as i32 * 54, |ui, mut a| {
            for (i, h) in hits.iter().enumerate() {
                let row = a.cut_top(54).inset2(0, 2);
                if ui.item(id_of(("hit", i)), row, i == d.chosen).click {
                    go = Some(i);
                }
                let pic = rect(row.x + 10, row.y + 8, 34, 34);
                let (title, sub) = match h {
                    Hit::App(a) => {
                        app_tile(&mut ui.cv, pic, a.id);
                        (a.name.to_string(), a.about.to_string())
                    }
                    Hit::Program(p) => {
                        app_tile(&mut ui.cv, pic, &p.sign());
                        (p.name.clone(), if p.about.is_empty() { "Program".into() } else { p.about.clone() })
                    }
                    Hit::Networks => {
                        tile(&mut ui.cv, pic, "wifi", 0x3E6FB5);
                        ("Wi-Fi and internet".into(), "Join a network, or see why there is no internet".into())
                    }
                    Hit::Devices => {
                        tile(&mut ui.cv, pic, "bluetooth", 0x3E6FB5);
                        ("Bluetooth".into(), "Connect headphones, a keyboard or a mouse without a cable".into())
                    }
                    Hit::Sound => {
                        tile(&mut ui.cv, pic, "volume-2", 0x3E6FB5);
                        ("Sound and microphone".into(), "How loud, where it comes out, and why there is nothing to hear".into())
                    }
                    Hit::File(p) => {
                        let (ic, color) = face(p);
                        tile(&mut ui.cv, pic, ic, color);
                        let at = p.parent().map(|x| x.strip_prefix(home()).unwrap_or(x).to_string_lossy().into_owned()).unwrap_or_default();
                        (p.file_name().unwrap().to_string_lossy().into_owned(), if at.is_empty() { "Home".into() } else { at })
                    }
                    Hit::Sum(s) => {
                        app_tile(&mut ui.cv, pic, "calculator");
                        (format!("= {s}"), "Press Enter to open Calculator".into())
                    }
                };
                ui.text(rect(row.x + 56, row.y + 5, row.w - 60, 22), &title, Font::Bold, 14.0, th.text, Align::Left);
                ui.text(rect(row.x + 56, row.y + 25, row.w - 60, 20), &sub, Font::Ui, 12.5, th.dim, Align::Left);
            }
        });
        if let Some(h) = go.and_then(|g| hits.get(g)) {
            if matches!(h, Hit::Networks | Hit::Devices | Hit::Sound) {
                out.push(Do::Hide(PanelId::Start));
            }
            out.push(match h {
                Hit::App(a) => open(a.id, &[]),
                Hit::Program(p) => Do::Launch("program".into(), p.args(None)),
                Hit::Networks => Do::Toggle(PanelId::Net),
                Hit::Devices => Do::Toggle(PanelId::Devices),
                Hit::Sound => Do::Toggle(PanelId::Sound),
                Hit::File(p) => {
                    let (app, args) = open_file(p);
                    Do::Launch(app, args)
                }
                Hit::Sum(_) => open("calculator", &[&d.query]),
            });
        }
    }

    // ---- Why? ----

    fn why(&self, ui: &mut Ui, d: &mut Data, out: &mut Vec<Do>) {
        let th = ui.th;
        let full = ui.full();
        ui.cv.round_rect(full, 12, th.back);
        ui.cv.round_border(full, 12, 1.0, th.line);
        let s = &self.state;
        ui.scroll("why", full.inset2(0, 1), d.want - 2, |ui, a| {
            let mut r = a.inset2(16, 0);
            r.h = 4000;
            let top = r.y;
            r.cut_top(12);
            let mut head = r.cut_top(30);
            if ui.icon_button(head.cut_right(30), "x", "Close", true) {
                out.push(Do::Hide(PanelId::Why));
            }
            ui.heading(head, if s.findings.is_empty() { "How your PC is doing" } else { "What is going on" });
            r.cut_top(8);

            if s.findings.is_empty() {
                let c = r.cut_top(66);
                ui.cv.round_rect(c, 10, th.good_soft);
                ui.icon(rect(c.x + 14, c.y, 26, c.h), "circle-check", 24, th.good);
                ui.text(rect(c.x + 52, c.y + 11, c.w - 60, 22), "Nothing is holding your PC back", Font::Bold, 15.0, th.text, Align::Left);
                let sub = if s.memory_total > 0 {
                    format!("{:.0}% of the processor in use, {} of memory free", s.cpu * 100.0, words::size(s.memory_free))
                } else {
                    "Still looking".into()
                };
                ui.text(rect(c.x + 52, c.y + 33, c.w - 60, 20), &sub, Font::Ui, 13.0, th.dim, Align::Left);
                r.cut_top(12);
            }
            for f in s.findings.iter().take(3) {
                let w = r.w - 34;
                let title = text::wrap(Font::Bold, 15.5, &f.title, w as f32);
                let body = text::wrap(Font::Ui, 14.0, &f.text, w as f32);
                let h = 14 + title.len() as i32 * 21 + 4 + body.len() as i32 * 19 + 8 + f.facts.len() as i32 * 20
                    + if f.fixes.is_empty() { 6 } else { 52 };
                let c = r.cut_top(h);
                ui.cv.round_rect(c, 10, th.level_soft(f.level));
                let old = ui.cv.push_clip(rect(c.x, c.y, 5, c.h));
                ui.cv.round_rect(c, 10, th.level(f.level));
                ui.cv.restore_clip(old);
                let mut y = c.y + 12;
                for l in title {
                    ui.text(rect(c.x + 18, y, w, 21), &l, Font::Bold, 15.5, th.text, Align::Left);
                    y += 21;
                }
                y += 4;
                for l in body {
                    ui.text(rect(c.x + 18, y, w, 19), &l, Font::Ui, 14.0, th.text, Align::Left);
                    y += 19;
                }
                y += 8;
                for l in &f.facts {
                    ui.icon(rect(c.x + 18, y, 14, 20), "gauge", 14, th.level(f.level));
                    ui.text(rect(c.x + 38, y, w - 20, 20), l, Font::Ui, 13.0, th.dim, Align::Left);
                    y += 20;
                }
                let mut x = c.x + 18;
                for (i, fix) in f.fixes.iter().enumerate() {
                    let bw = Ui::button_width(&fix.label);
                    let kind = match (&fix.act, i) {
                        (Act::End(_), _) => Kind::Danger,
                        (_, 0) => Kind::Main,
                        _ => Kind::Normal,
                    };
                    if ui.button(rect(x, y + 8, bw, 32), &fix.label, kind) {
                        out.push(Do::Tell(ToSteward::Do(fix.act.clone())));
                    }
                    x += bw + 8;
                }
                r.cut_top(12);
            }

            // apps that are not running at full tilt, and why
            for a in s.apps.iter().filter(|a| a.slowed || matches!(a.run, RunState::Napping | RunState::Paused)) {
                let mut c = r.cut_top(48);
                app_tile(&mut ui.cv, c.cut_left(40).centered(28, 28), a.sign());
                let (label, act, text) = match a.run {
                    RunState::Napping => ("Wake", Act::Resume(a.id.clone()), if a.packed > 0 {
                        format!("Napping, {} packed away. Click its window to wake it.", words::size(a.packed))
                    } else {
                        "Napping to make room. Click its window to wake it.".into()
                    }),
                    RunState::Paused => ("Continue", Act::Resume(a.id.clone()), "Paused by you".into()),
                    _ => ("Full speed", Act::FullSpeed(a.id.clone()), "Slowed down by you".into()),
                };
                let b = c.cut_right(Ui::button_width(label));
                c.cut_right(8);
                if ui.button(b.inset2(0, 8), label, Kind::Normal) {
                    out.push(Do::Tell(ToSteward::Do(act)));
                }
                ui.text(rect(c.x + 4, c.y + 5, c.w, 20), &a.name, Font::Bold, 14.0, th.text, Align::Left);
                ui.text(rect(c.x + 4, c.y + 24, c.w, 18), &text, Font::Ui, 12.5, th.dim, Align::Left);
                r.cut_top(4);
            }

            // four numbers
            let gauges = r.cut_top(62);
            let gw = (gauges.w - 3 * 8) / 4;
            let part = |used: u64, total: u64| if total > 0 { used as f32 / total as f32 } else { 0.0 };
            let temp = s.temperature.map(|t| (format!("{t:.0} °C"), ((t - 30.0) / 70.0).clamp(0.0, 1.0)));
            let list = [
                ("Processor", format!("{:.0}%", s.cpu * 100.0), s.cpu),
                ("Memory free", words::size(s.memory_free), part(s.memory_total - s.memory_free.min(s.memory_total), s.memory_total)),
                ("Disk free", words::size(s.disk_free), part(s.disk_total - s.disk_free.min(s.disk_total), s.disk_total)),
                ("Temperature", temp.as_ref().map_or("no sensor".into(), |t| t.0.clone()), temp.map_or(0.0, |t| t.1)),
            ];
            for (i, (name, value, v)) in list.iter().enumerate() {
                let c = rect(gauges.x + i as i32 * (gw + 8), gauges.y, gw, gauges.h);
                ui.cv.round_rect(c, 8, th.card);
                ui.cv.round_border(c, 8, 1.0, th.line);
                let i = c.inset2(10, 7);
                ui.text(rect(i.x, i.y, i.w, 16), name, Font::Ui, 12.0, th.dim, Align::Left);
                ui.text(rect(i.x, i.y + 17, i.w, 20), value, Font::Bold, 14.5, th.text, Align::Left);
                ui.progress(rect(i.x, i.bottom() - 5, i.w, 4), *v);
            }
            r.cut_top(14);

            // the last ten minutes
            let now = clock::now();
            let head = r.cut_top(20);
            ui.text(head, "The last ten minutes", Font::Bold, 13.0, th.text, Align::Left);
            ui.text(head, "now", Font::Ui, 12.0, th.dim, Align::Right);
            r.cut_top(2);
            let strip = r.cut_top(26);
            ui.cv.round_rect(strip, 5, th.good_soft);
            let x_of = |t: i64| strip.x + strip.w - ((now - t).clamp(0, 600) as i32 * strip.w / 600);
            let mut said: Option<&Span> = None;
            let over = ui.over(strip);
            for sp in d.history.iter().filter(|s| s.level != Level::Good && now - s.to < 600) {
                let (a, b) = (x_of(sp.from), x_of(sp.to + 1));
                let c = rect(a, strip.y, (b - a).max(3), strip.h);
                ui.cv.round_rect(c, 2, th.level(sp.level));
                if over && ui.mouse.0 >= c.x - 3 && ui.mouse.0 < c.right() + 3 {
                    said = Some(sp);
                }
            }
            let last = d.history.iter().rev().find(|s| s.level != Level::Good && now - s.to < 600);
            let line = match said.or(last) {
                Some(s) => {
                    let long = words::duration((s.to - s.from + 1) as f64);
                    let when = if now - s.to < 5 { "Now".into() } else { format!("{}, for {long}", cap(&words::ago((now - s.to) as f64))) };
                    format!("{when}: {}", s.title)
                }
                None => "Quiet all along. If something slows down, it will be written here.".into(),
            };
            r.cut_top(4);
            let c = r.cut_top(20);
            ui.dim(c, &line);
            r.cut_top(10);
            let mut foot = r.cut_top(34);
            if ui.button_with(foot.cut_left(foot.w / 2).inset2(3, 0), Some("activity"), "Task Manager", Kind::Normal, true) {
                out.push(Do::Hide(PanelId::Why));
                out.push(open("taskmanager", &[]));
            }
            if ui.button_with(foot.inset2(3, 0), Some("book-open"), "Diary", Kind::Normal, true) {
                out.push(Do::Hide(PanelId::Why));
                out.push(open("taskmanager", &["diary"]));
            }
            r.cut_top(16);
            d.want = r.y - top + 2;
        });
    }

    // ---- notices ----

    pub fn toast(&mut self, e: Entry) {
        self.data.toasts.retain(|t| t.0.title != e.title);
        self.data.toasts.push((e, Instant::now()));
        if self.data.toasts.len() > 4 {
            self.data.toasts.remove(0);
        }
        self.open_panel(PanelId::Toasts, true);
    }

    pub fn dismiss(&mut self, i: usize) {
        if i < self.data.toasts.len() {
            self.data.toasts.remove(i);
        }
        self.show_toasts();
    }

    pub fn show_toasts(&mut self) {
        let any = !self.data.toasts.is_empty() || crate::sounds::waiting(&self.state.sound).next().is_some();
        self.open_panel(PanelId::Toasts, any);
    }

    /// Notices go away by themselves, bad news more slowly.
    pub fn age_toasts(&mut self) {
        let hover = matches!(self.target(), crate::desk::Target::Panel(PanelId::Toasts));
        if hover || self.data.toasts.is_empty() {
            return;
        }
        let n = self.data.toasts.len();
        self.data.toasts.retain(|t| {
            let life = match t.0.level {
                Level::Good => 6,
                Level::Busy => 10,
                Level::Trouble => 25,
            };
            t.1.elapsed().as_secs() < life
        });
        if self.data.toasts.len() != n {
            self.show_toasts();
        }
    }

    fn toasts(&self, ui: &mut Ui, d: &mut Data, out: &mut Vec<Do>) {
        let th = ui.th;
        let mut r = ui.full();
        for l in crate::sounds::waiting(&self.state.sound) {
            let c = r.cut_top(QUESTION);
            r.cut_top(10);
            ui.cv.round_rect(c, 10, th.card);
            ui.cv.round_border(c, 10, 1.0, th.line);
            ui.icon(rect(c.x + 12, c.y + 12, 24, 24), "mic", 21, th.busy);
            ui.text(rect(c.x + 46, c.y + 12, c.w - 60, 22), &format!("May {} listen?", l.name), Font::Bold, 14.5, th.text, Align::Left);
            ui.para(rect(c.x + 46, c.y + 36, c.w - 62, 60), "It wants to use the microphone. Until you decide, it hears silence.", 13.5, th.dim);
            let mut b = rect(c.x + 46, c.bottom() - 42, c.w - 62, 30);
            for (label, yes) in [("Allow", true), ("Don't allow", false)] {
                if ui.button(b.cut_left(Ui::button_width(label)), label, Kind::Normal) {
                    out.push(Do::Tell(ToSteward::Sound(Ask::Listen(l.key.clone(), yes))));
                }
                b.cut_left(8);
            }
        }
        for (i, (e, _)) in d.toasts.iter().enumerate() {
            let c = r.cut_top(toast_height(e));
            r.cut_top(10);
            ui.cv.round_rect(c, 10, th.card);
            ui.cv.round_border(c, 10, 1.0, th.line);
            let ic = match e.level {
                Level::Good => "circle-check",
                Level::Busy => "info",
                Level::Trouble => "triangle-alert",
            };
            ui.icon(rect(c.x + 12, c.y + 12, 24, 24), ic, 22, th.level(e.level));
            if ui.icon_button(rect(c.right() - 34, c.y + 8, 26, 26), "x", &format!("Dismiss {i}"), true) {
                out.push(Do::Dismiss(i));
            }
            ui.text(rect(c.x + 46, c.y + 12, c.w - 84, 22), &e.title, Font::Bold, 14.5, th.text, Align::Left);
            let h = ui.para(rect(c.x + 46, c.y + 36, c.w - 62, 200), &e.text, 13.5, th.dim);
            if let Some(f) = &e.fix {
                let b = rect(c.x + 46, c.y + 44 + h, Ui::button_width(&f.label), 30);
                if ui.button(b, &f.label, Kind::Normal) {
                    out.push(Do::Tell(ToSteward::Do(f.act.clone())));
                    out.push(Do::Dismiss(i));
                }
            }
        }
    }

    // ---- small menus ----

    fn menu_items(&self, what: &MenuFor) -> Vec<(MenuItem<'static>, fn(&Desktop, u32) -> Vec<Do>)> {
        let nothing: fn(&Desktop, u32) -> Vec<Do> = |_, _| vec![];
        match what {
            MenuFor::Desktop => vec![
                (entry("folder", "Open Files", "Win+E", true), |_, _| vec![open("files", &[])]),
                (entry("terminal", "Open Terminal", "", true), |_, _| vec![open("terminal", &[])]),
                (separator(), nothing),
                (entry("palette", "Change the background", "", true), |_, _| vec![open("settings", &["look"])]),
                (entry("settings", "Settings", "Win+I", true), |_, _| vec![open("settings", &[])]),
            ],
            MenuFor::Program(i) => {
                let p = self.installed.get(*i as usize);
                let fetched = p.is_some_and(|p| p.entry.ends_with("firefox.desktop") && p.file.starts_with(home().join("Programs")));
                vec![
                    (entry("play", "Open", "", p.is_some()), |d, i| with(d, i, |p| Do::Launch("program".into(), p.args(None)))),
                    (entry("folder-open", "Show where it is", "", p.is_some()), |d, i| {
                        with(d, i, |p| open("files", &[&p.file.parent().unwrap_or(Path::new("/")).to_string_lossy()]))
                    }),
                    (separator(), nothing),
                    if p.is_some_and(|p| p.for_windows()) {
                        (entry("trash-2", "Remove it from this PC…", "", true), |_, _| vec![open("windows", &["--list"])])
                    } else if fetched {
                        (entry("trash-2", "Remove it from this PC…", "", true), |_, _| vec![open("browser", &["--remove"])])
                    } else {
                        (entry("x", "Take it out of this menu", "", p.is_some()), |d, i| with(d, i, |p| Do::Forget(p.entry.clone())))
                    },
                ]
            }
            MenuFor::Window(id) => {
                let run = self.win(*id).map_or(RunState::Running, |w| self.run_state(w));
                let min = self.win(*id).is_some_and(|w| w.minimized);
                let steward = self.win(*id).is_some_and(|w| w.run_id.is_some());
                vec![
                    (entry("app-window", if min { "Show" } else { "Bring to front" }, "", true), |_, id| vec![Do::Focus(id)]),
                    (entry("minus", "Minimise", "", !min), |_, id| vec![Do::Focus(id), Do::Window(id)]),
                    if run == RunState::Running {
                        (entry("pause", "Pause this app", "", steward), |d, id| tell_app(d, id, Act::Pause))
                    } else {
                        (entry("play", "Continue this app", "", steward), |d, id| tell_app(d, id, Act::Resume))
                    },
                    (separator(), nothing),
                    (entry("x", "Close", "Alt+F4", true), |_, id| vec![Do::CloseWindow(id)]),
                ]
            }
        }
    }

    fn menu(&self, ui: &mut Ui, d: &mut Data, out: &mut Vec<Do>) {
        let th = ui.th;
        let Some((_, what)) = &d.menu else { return };
        let id = if let MenuFor::Window(id) | MenuFor::Program(id) = what { *id } else { 0 };
        let r = ui.full();
        ui.cv.round_rect(r, 8, th.card);
        ui.cv.round_border(r, 8, 1.0, th.line);
        let mut list = r.inset(6);
        for (it, act) in self.menu_items(what) {
            if it.label.is_empty() {
                let l = list.cut_top(9);
                ui.line(rect(l.x + 6, l.y + 4, l.w - 12, 1));
                continue;
            }
            let row = list.cut_top(32);
            if it.enabled && ui.item(id_of(it.label), row, false).click {
                out.push(Do::Hide(PanelId::Menu));
                out.extend(act(self, id));
            }
            let c = if it.enabled { th.text } else { scale(th.dim, 140) };
            ui.icon(rect(row.x, row.y, 38, row.h), it.icon, 17, c);
            ui.text(rect(row.x + 38, row.y, row.w - 46, row.h), it.label, Font::Ui, 14.0, c, Align::Left);
            ui.text(rect(row.x + 38, row.y, row.w - 46, row.h), it.keys, Font::Ui, 12.5, th.dim, Align::Right);
        }
    }

    // ---- desktop icons ----

    fn icons(&self, ui: &mut Ui, d: &mut Data, out: &mut Vec<Do>) {
        let rows = ((self.room_of(0).h - 16) / 98).max(1);
        for (i, ic) in d.icons.iter().enumerate() {
            let n = i as i32;
            let c = rect(n / rows * 96, n % rows * 98, 96, 98).inset(3);
            let h = ui.hit(id_of(("icon", i)), c);
            if matches!(ui.ev, Some(Ev::Down { .. })) && h.hover {
                d.icon_chosen = Some(i);
            }
            if h.double {
                let (app, args) = if ic.app.is_empty() { open_file(ic.args[0].as_ref()) } else { (ic.app.clone(), ic.args.clone()) };
                out.push(Do::Launch(app, args));
            }
            if d.icon_chosen == Some(i) {
                ui.cv.round_rect(c, 6, rgba(0xBFD2FF, 70));
            } else if h.hover {
                ui.cv.round_rect(c, 6, rgba(0xBFD2FF, 36));
            }
            let pic = rect(c.x + (c.w - 44) / 2, c.y + 8, 44, 44);
            let file = ic.args.first().filter(|f| ic.app.is_empty() && windows::may_have_picture(f.as_ref()));
            if !file.is_some_and(|f| own_picture(&mut ui.cv, pic, f)) {
                tile(&mut ui.cv, pic, ic.pic.0, ic.pic.1);
            }
            for (dx, dy, color) in [(0, 1, rgba(0, 190)), (1, 1, rgba(0, 90)), (0, 0, rgb(0xffffff))] {
                ui.text(rect(c.x + dx, c.y + 56 + dy, c.w, 22), &ic.label, Font::Ui, 13.0, color, Align::Center);
            }
        }
    }
}

const SHADE: i32 = 24;

/// Do something with one of the programs in the Start menu.
fn with(d: &Desktop, i: u32, f: fn(&Installed) -> Do) -> Vec<Do> {
    d.installed.get(i as usize).map(f).into_iter().collect()
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

fn tell_app(d: &Desktop, id: u32, f: fn(String) -> Act) -> Vec<Do> {
    d.win(id).and_then(|w| w.run_id.clone()).map(|r| Do::Tell(ToSteward::Do(f(r)))).into_iter().collect()
}

/// The height of a question about the microphone.
const QUESTION: i32 = 122;

fn toast_height(e: &Entry) -> i32 {
    let lines = text::wrap(Font::Ui, 13.5, &e.text, 390.0 - 62.0).len() as i32;
    50 + lines * text::line_height(13.5) + if e.fix.is_some() { 38 } else { 0 }
}

fn bar_button(ui: &mut Ui, name: &str, r: Rect, on: bool) -> candor_ui::ui::Hit {
    let h = ui.hit(id_of(("bar", name)), r);
    if on {
        ui.cv.round_rect(r, 6, bar::ACTIVE);
    } else if h.hover {
        ui.cv.round_rect(r, 6, bar::HOVER);
    }
    h
}

/// The mark: something being said plainly.
pub fn logo(ui: &mut Ui, r: Rect, c: u32) {
    let b = rect(r.x + r.w / 24, r.y + r.h / 8, r.w * 22 / 24, r.h * 16 / 24);
    let tail = r.h / 4;
    for i in 0..tail {
        ui.cv.fill(rect(b.x + b.w / 5, b.bottom() - 1 + i, tail - i, 1), c);
    }
    ui.cv.round_rect(b, r.h / 4, c);
    let hole = if c == rgb(0xffffff) { bar::BACK } else { ui.th.back };
    let t = (r.h / 12).max(2);
    ui.cv.round_rect(rect(b.x + b.w / 4, b.y + b.h / 2 - t - t / 2, b.w / 2, t), t / 2, hole);
    ui.cv.round_rect(rect(b.x + b.w / 4, b.y + b.h / 2 + t - t / 2, b.w / 3, t), t / 2, hole);
}

/// Names of files in the home folder, for searching. Bounded, so that a huge
/// folder does not hold up the Start menu.
fn list_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![(home(), 0)];
    while let Some((dir, depth)) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if out.len() >= 4000 {
                return out;
            }
            if depth == 0 && e.file_name() == "Programs" {
                continue; // what programs are made of is nobody's document
            }
            if depth < 4 && e.file_type().is_ok_and(|t| t.is_dir()) {
                todo.push((e.path(), depth + 1));
            }
            out.push(e.path());
        }
    }
    out
}
