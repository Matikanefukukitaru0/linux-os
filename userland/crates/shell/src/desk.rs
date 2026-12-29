//! The desktop: which windows there are, where they are, and who gets the
//! mouse and keyboard.

use crate::cursor::Shapes;
use crate::games::{Hold, View};
use crate::input::Input;
use crate::panels::{Do, Panel, PanelId};
use crate::screens::{Screens, Spot};
use crate::wl::{Clip, Positioner};
use crate::x11::{Float, Servers};
use crate::xwm::ToX;
use candor_core::keys::{Key, Keyboard, Mods};
use candor_core::proto::{Act, FromSteward, Link, RunState, State, ToSteward};
use candor_core::screens::Memory;
use candor_core::sound::Ask;
use candor_core::settings::{home, Settings};
use candor_core::{apps, clock};
use candor_ui::geom::{rect, Rect};
use candor_ui::theme::{theme, Theme};
use candor_ui::ui::{Button, Cursor, Ev};
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::fd::{AsFd, FromRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};
use wayland_protocols::wp::relative_pointer::zv1::server::zwp_relative_pointer_v1::ZwpRelativePointerV1;
use wayland_protocols::xdg::shell::server::{xdg_popup, xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_server::backend::ObjectId;
use wayland_server::protocol::*;
use wayland_server::{DisplayHandle, Resource};

pub const BAR: i32 = 46;
pub const TITLE: i32 = 34;
/// How far a window's shadow reaches.
pub const SHADOW: i32 = 26;
const EDGE: i32 = 6;

#[derive(Clone, Debug, PartialEq)]
pub enum Role {
    None,
    Window,
    Popup,
    /// A menu or the like of an X11 program, which places it itself.
    Float,
    Sub { parent: ObjectId, x: i32, y: i32 },
    Cursor,
}

#[derive(Default)]
pub struct Next {
    pub buffer: Option<Option<wl_buffer::WlBuffer>>,
    pub shift: (i32, i32),
    pub damage: Vec<Rect>,
    pub frames: Vec<wl_callback::WlCallback>,
    pub geo: Option<Rect>,
    pub view: Option<View>,
}

impl Next {
    /// What to wait for, if the graphics chip still works on the picture.
    fn busy(&self) -> Option<RawFd> {
        self.buffer.as_ref()?.as_ref()?.data::<crate::dma::Buffer>()?.busy()
    }
}

pub struct Surf {
    pub res: wl_surface::WlSurface,
    pub role: Role,
    pub next: Next,
    /// Pictures that the graphics chip has not finished, in order.
    pub coming: VecDeque<Next>,
    /// The app's last finished picture, ours to keep.
    pub px: Vec<u32>,
    pub w: i32,
    pub h: i32,
    pub opaque: bool,
    pub geo: Option<Rect>,
    pub view: View,
    /// The picture as it was drawn, if it is shown in another size.
    pub raw: (Vec<u32>, i32, i32),
    pub input: Option<Vec<(bool, Rect)>>,
    pub subs: Vec<ObjectId>,
    pub frames: Vec<wl_callback::WlCallback>,
}

impl Surf {
    pub fn new(res: wl_surface::WlSurface) -> Surf {
        Surf {
            res,
            role: Role::None,
            next: Next::default(),
            coming: VecDeque::new(),
            px: Vec::new(),
            w: 0,
            h: 0,
            opaque: false,
            geo: None,
            view: View::default(),
            raw: Default::default(),
            input: None,
            subs: Vec::new(),
            frames: Vec::new(),
        }
    }

    /// The part of the surface that is the window proper, without any shadow.
    pub fn geometry(&self) -> Rect {
        self.geo.unwrap_or(rect(0, 0, self.w, self.h))
    }

    fn takes_input(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return false;
        }
        match &self.input {
            None => true,
            Some(list) => list.iter().fold(false, |on, (add, r)| if r.contains(x, y) { *add } else { on }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Normal,
    Max,
    Left,
    Right,
    Full,
}

/// How to reach the program about its window.
pub enum Kind {
    Wayland(xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel),
    /// Which X server, and the window's number in it.
    X11(u32, u32),
}

pub struct Win {
    pub id: u32,
    pub kind: Kind,
    pub surf: ObjectId,
    /// The steward's name for this running copy, such as "notepad-3".
    pub run_id: Option<String>,
    pub app_id: String,
    pub title: String,
    /// The app's part of the window, without our frame.
    pub r: Rect,
    pub back_to: Rect,
    pub place: Place,
    /// How it was before it filled the screen.
    before: Place,
    /// The screen it was on before that went, and where it was there.
    pub home: Option<(String, Rect, Place)>,
    /// The screens it was told that it is on.
    pub seen_on: Vec<String>,
    pub framed: bool,
    pub mapped: bool,
    pub minimized: bool,
    pub min: (i32, i32),
    /// 0: no limit
    pub max: (i32, i32),
    /// Its size goes in steps of so much, from so much on.
    pub step: (i32, i32),
    pub base: (i32, i32),
    /// The window that this one belongs to, and stays above.
    pub parent: Option<u32>,
    /// Its parent can do nothing until this one is gone.
    pub modal: bool,
    /// Not in the taskbar, as it only comes with another window.
    pub aside: bool,
    /// It answers when asked whether it is there.
    pub pings: bool,
    pub asked: (i32, i32),
    /// A resize the app has not caught up with yet, and since when.
    waiting: Option<(u32, Instant)>,
    /// While resizing by the left or top edge, the corner that stays put.
    pin: (Option<i32>, Option<i32>),
    pub used: u64,
    pub ping: Option<(u32, Instant)>,
    /// Since when it has not answered.
    pub silent: Option<Instant>,
    born: Instant,
}

impl Win {
    /// A big program from elsewhere that is still loading. Many do not listen
    /// until they are done, and that is not being stuck. The picture that some
    /// show meanwhile, without a title, stays for as long as it takes.
    fn loading(&self) -> bool {
        let opening = matches!(self.kind, Kind::X11(..)) && !self.framed;
        (opening || self.born.elapsed().as_secs() < 60) && self.run_id.as_ref().is_some_and(|r| r.starts_with("program-"))
    }

    pub fn new(kind: Kind, surf: ObjectId, run_id: Option<String>) -> Win {
        Win {
            id: 0,
            kind,
            surf,
            run_id,
            app_id: String::new(),
            title: String::new(),
            r: rect(0, 0, 0, 0),
            back_to: rect(0, 0, 0, 0),
            place: Place::Normal,
            before: Place::Normal,
            home: None,
            seen_on: Vec::new(),
            framed: false,
            mapped: false,
            minimized: false,
            min: (0, 0),
            max: (0, 0),
            step: (0, 0),
            base: (0, 0),
            parent: None,
            modal: false,
            aside: false,
            pings: true,
            asked: (0, 0),
            waiting: None,
            pin: (None, None),
            used: 0,
            ping: None,
            silent: None,
            born: Instant::now(),
        }
    }

    pub fn shown(&self) -> bool {
        self.mapped && !self.minimized
    }

    /// It only comes in one size.
    pub fn fixed(&self) -> bool {
        let same = |min: i32, max: i32| max > 0 && max <= min;
        same(self.min.0, self.max.0) && same(self.min.1, self.max.1)
    }

    /// The nearest size to this one that it can have.
    fn fit(&self, (w, h): (i32, i32)) -> (i32, i32) {
        // too small to be of any use, unless it says otherwise
        let small = if matches!(self.kind, Kind::X11(..)) && self.min != (0, 0) { (60, 30) } else { (200, 80) };
        let one = |v: i32, small: i32, min: i32, max: i32, base: i32, step: i32| {
            let v = if step > 1 { base + (v - base).max(0) / step * step } else { v };
            (if max > 0 { v.min(max) } else { v }).max(min).max(small)
        };
        (one(w, small.0, self.min.0, self.max.0, self.base.0, self.step.0), one(h, small.1, self.min.1, self.max.1, self.base.1, self.step.1))
    }

    pub fn title_height(&self) -> i32 {
        if self.framed && self.place != Place::Full {
            TITLE
        } else {
            0
        }
    }

    /// Everything that belongs to the window, frame included.
    pub fn frame(&self) -> Rect {
        let t = self.title_height();
        rect(self.r.x, self.r.y - t, self.r.w, self.r.h + t)
    }

    /// How many buttons its title has: all three, or only the one that closes it
    /// if there would be no room left for the title itself.
    pub fn buttons(&self) -> i32 {
        if self.r.w < 38 + 3 * 46 + 40 { 1 } else { 3 }
    }

    pub fn name(&self) -> &str {
        match apps::find(&self.app_id) {
            // a program from elsewhere has a name of its own
            Some(a) if a.id != "program" => a.name,
            _ if self.title.is_empty() => "Window",
            _ => &self.title,
        }
    }
}

/// Which app a process belongs to, from the group the steward put it in.
pub fn run_id(pid: i32) -> Option<String> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let path = s.lines().find_map(|l| l.strip_prefix("0::"))?;
    path.strip_prefix("/apps/").map(|p| p.split('/').next().unwrap_or(p).to_string())
}

pub struct Popup {
    pub xdg: xdg_surface::XdgSurface,
    pub popup: xdg_popup::XdgPopup,
    pub surf: ObjectId,
    pub parent: ObjectId,
    pub pos: Positioner,
    /// On screen.
    pub at: Rect,
    pub mapped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Title,
    Min,
    Max,
    Close,
    Edge(i32, i32),
    /// The app's own area while it cannot take part.
    Inert,
}

/// What the pointer is over.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Nothing,
    Panel(PanelId),
    /// A surface, and where its corner is on screen.
    Surface(ObjectId, i32, i32),
    Frame(u32, Part),
}

enum Grab {
    None,
    Move { id: u32, dx: f32, dy: f32, moved: bool, from: Rect },
    Resize { id: u32, edge: (i32, i32), from: Rect, at: (f32, f32) },
    /// The button is down on `on`, which keeps the pointer until it is let go.
    Hold,
}

pub struct Desktop {
    pub dh: DisplayHandle,
    /// All screens together.
    pub w: i32,
    pub h: i32,
    /// Those with a picture of their own, the one with the taskbar first.
    pub screens: Vec<Spot>,
    pub scr: Screens,
    pub outputs: Vec<crate::wl::Shown>,
    pub th: &'static Theme,
    pub settings: Settings,
    pub surfs: HashMap<ObjectId, Surf>,
    /// Bottom to top.
    pub wins: Vec<Win>,
    pub popups: Vec<Popup>,
    /// The menus of X11 programs, bottom to top.
    pub floats: Vec<Float>,
    pub xs: Servers,
    pub pointers: Vec<wl_pointer::WlPointer>,
    pub keyboards: Vec<wl_keyboard::WlKeyboard>,
    pub relatives: Vec<ZwpRelativePointerV1>,
    pub holds: Vec<Hold>,
    /// Where a mouse that knows its place was last.
    last_at: Option<(f32, f32)>,
    pub data_devices: Vec<wl_data_device::WlDataDevice>,
    pub bases: Vec<xdg_wm_base::XdgWmBase>,
    pub clip: Option<Clip>,
    pub damage: Vec<Rect>,
    pub px: f32,
    pub py: f32,
    pub shapes: Shapes,
    pub cursor: Cursor,
    pub guest_cursor: Option<(ObjectId, i32, i32)>,
    pub cursor_hidden: bool,
    on: Target,
    grab: Grab,
    pub front: Option<u32>,
    pub kb: Keyboard,
    keymap: (OwnedFd, u32),
    layout: usize,
    eaten: HashSet<u16>,
    super_alone: bool,
    serial: u32,
    uses: u64,
    start: Instant,
    last_down: (Instant, (i32, i32), u32),
    next_id: u32,
    pub steward: Option<Link>,
    /// When there was last an attempt to reach the steward.
    tried: Instant,
    pub state: State,
    pub panels: HashMap<PanelId, Panel>,
    pub data: crate::panels::Data,
    /// Programs from elsewhere that are in the Start menu.
    pub installed: Vec<candor_core::installed::Installed>,
    /// The one of them that shows web pages.
    pub web: Option<candor_core::installed::Installed>,
    /// Where a dragged window would snap to, and on which screen.
    pub snap: Option<(Place, usize)>,
    /// Alt+Tab: the windows on offer and the chosen one.
    pub switch: Option<(Vec<u32>, usize)>,
    told: Option<(Option<String>, Vec<String>, Vec<String>)>,
    pub quit: bool,
    pub shots: Vec<String>,
}

fn keymap_file(kb: &Keyboard) -> (OwnedFd, u32) {
    use std::io::Write;
    let mut text = kb.layout.to_xkb().into_bytes();
    text.push(0);
    unsafe {
        let fd = OwnedFd::from_raw_fd(libc::memfd_create(c"keymap".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING));
        let mut f = std::fs::File::from(fd);
        f.write_all(&text).expect("keymap");
        libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&f), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE);
        (f.into(), text.len() as u32)
    }
}

impl Desktop {
    pub fn new(dh: DisplayHandle, w: i32, h: i32) -> Desktop {
        let settings = Settings::load();
        let kb = Keyboard::new(settings.layouts.first().map_or("us", |l| l));
        let keymap = keymap_file(&kb);
        let mut d = Desktop {
            dh,
            w,
            h,
            screens: vec![Spot { id: String::new(), r: rect(0, 0, w, h), mhz: 60_000 }],
            scr: Screens { memory: Memory::load(), ..Default::default() },
            outputs: Vec::new(),
            th: theme(settings.dark),
            surfs: HashMap::new(),
            wins: Vec::new(),
            popups: Vec::new(),
            floats: Vec::new(),
            xs: Servers::new(),
            pointers: Vec::new(),
            keyboards: Vec::new(),
            relatives: Vec::new(),
            holds: Vec::new(),
            last_at: None,
            data_devices: Vec::new(),
            bases: Vec::new(),
            clip: None,
            damage: vec![rect(0, 0, w, h)],
            px: w as f32 / 2.0,
            py: h as f32 / 2.0,
            shapes: Shapes::new(),
            cursor: Cursor::Arrow,
            guest_cursor: None,
            cursor_hidden: false,
            on: Target::Nothing,
            grab: Grab::None,
            front: None,
            kb,
            keymap,
            layout: 0,
            eaten: HashSet::new(),
            super_alone: false,
            serial: 1,
            uses: 0,
            start: Instant::now(),
            last_down: (Instant::now(), (-99, -99), 0),
            next_id: 1,
            steward: None,
            tried: Instant::now() - Duration::from_secs(60),
            state: State::default(),
            panels: HashMap::new(),
            data: Default::default(),
            installed: Vec::new(),
            web: None,
            snap: None,
            switch: None,
            told: None,
            quit: false,
            shots: Vec::new(),
            settings,
        };
        d.make_panels();
        d
    }

    pub fn serial(&mut self) -> u32 {
        self.serial += 1;
        self.serial
    }

    pub fn now_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    pub fn now_ms(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    pub fn hurt(&mut self, r: Rect) {
        let r = r.intersect(&rect(0, 0, self.w, self.h));
        if r.is_empty() || self.damage.iter().any(|d| d.covers(&r)) {
            return;
        }
        self.damage.retain(|d| !r.covers(d));
        self.damage.push(r);
        // many little pieces cost more than one big one
        if self.damage.len() > 12 {
            let all = self.damage.iter().fold(rect(0, 0, 0, 0), |a, b| a.union(b));
            self.damage = vec![all];
        }
    }

    pub fn hurt_all(&mut self) {
        self.damage = vec![rect(0, 0, self.w, self.h)];
    }

    /// A screen without the taskbar.
    pub fn room_of(&self, screen: usize) -> Rect {
        let r = self.screens[screen].r;
        rect(r.x, r.y, r.w, if screen == 0 { r.h - BAR } else { r.h })
    }

    // ---- windows ----

    pub fn window_of(&self, surf: &ObjectId) -> Option<u32> {
        self.wins.iter().find(|w| w.surf == *surf).map(|w| w.id)
    }

    pub fn win(&self, id: u32) -> Option<&Win> {
        self.wins.iter().find(|w| w.id == id)
    }

    pub fn win_mut(&mut self, id: u32) -> &mut Win {
        self.wins.iter_mut().find(|w| w.id == id).expect("window")
    }

    pub fn front_surface(&self) -> Option<ObjectId> {
        self.front.and_then(|f| self.win(f)).map(|w| w.surf.clone())
    }

    /// How the steward says an app is doing.
    pub fn run_state(&self, w: &Win) -> RunState {
        let id = w.run_id.as_deref();
        self.state.apps.iter().find(|a| Some(a.id.as_str()) == id).map_or(RunState::Running, |a| a.run)
    }

    /// What to draw for a window: the name of one of our apps, or the picture
    /// that a program from elsewhere brought.
    pub fn sign<'a>(&'a self, w: &'a Win) -> &'a str {
        match &w.run_id {
            Some(id) if w.app_id == "program" => self.state.apps.iter().find(|a| a.id == *id).map_or("program", |a| a.sign()),
            _ => &w.app_id,
        }
    }

    /// Can this window take part in anything right now?
    fn awake(&self, w: &Win) -> bool {
        self.run_state(w) == RunState::Running && w.silent.is_none()
    }

    pub fn hurt_window(&mut self, id: u32) {
        if let Some(w) = self.win(id) {
            let r = w.frame().inset(-SHADOW - 8);
            if w.mapped {
                self.hurt(r);
            }
        }
        self.panel_changed(PanelId::Bar);
    }

    pub fn add_window(&mut self, mut w: Win) -> u32 {
        let id = self.next_id;
        w.id = id;
        self.next_id += 1;
        if let Some(s) = self.surfs.get_mut(&w.surf) {
            s.role = Role::Window;
        }
        self.wins.push(w);
        id
    }

    pub fn remove_window(&mut self, id: u32) {
        self.hurt_window(id);
        if self.win(id).is_some_and(|w| w.silent.is_some()) {
            // what is not there any more need not answer
            self.answered(id);
        }
        self.wins.retain(|w| w.id != id);
        match self.grab {
            Grab::Move { id: g, .. } | Grab::Resize { id: g, .. } if g == id => self.grab = Grab::None,
            _ => {}
        }
        if let Some((list, at)) = &mut self.switch {
            list.retain(|w| *w != id);
            *at = (*at).min(list.len().saturating_sub(1));
        }
        if self.front == Some(id) {
            self.front = None;
            self.focus_next();
        }
        self.repoint();
        self.panel_changed(PanelId::Bar);
    }

    fn focus_next(&mut self) {
        let next = self.wins.iter().rev().find(|w| w.shown()).map(|w| w.id);
        match next {
            Some(id) => self.focus(id),
            None => {
                self.set_front(None);
            }
        }
    }

    pub fn surface_gone(&mut self, id: &ObjectId) {
        self.damage_surface(id);
        if let Some(w) = self.window_of(id) {
            self.remove_window(w);
        }
        self.popups.retain(|p| p.surf != *id);
        self.forget_shown(id);
        if self.guest_cursor.as_ref().is_some_and(|c| c.0 == *id) {
            self.guest_cursor = None;
        }
        self.surfs.remove(id);
        self.repoint();
    }

    pub fn set_title(&mut self, id: u32, title: String) {
        self.win_mut(id).title = title;
        self.hurt_window(id);
    }

    /// Tell the program how its window is to be.
    pub fn configure(&mut self, id: u32) {
        let serial = self.serial();
        let active = self.front == Some(id);
        let resizing = matches!(self.grab, Grab::Resize { id: g, .. } if g == id);
        let w = self.win_mut(id);
        let (aw, ah) = w.asked;
        let (server, window) = match &w.kind {
            Kind::X11(s, w) => (*s, *w),
            Kind::Wayland(xdg, top) => {
                let mut st: Vec<u32> = Vec::new();
                match w.place {
                    Place::Max => st.push(1),
                    Place::Full => st.push(2),
                    Place::Left | Place::Right if top.version() >= 2 => st.extend([5, 6, 7, 8]),
                    _ => {}
                }
                if active {
                    st.push(4);
                }
                if resizing {
                    st.push(3);
                }
                let bytes = st.iter().flat_map(|s| s.to_ne_bytes()).collect();
                top.configure(aw, ah, bytes);
                xdg.configure(serial);
                w.waiting = Some((serial, Instant::now()));
                return;
            }
        };
        // where it will be once it has that size
        let mut r = w.r;
        if aw > 0 && (aw, ah) != (r.w, r.h) {
            r = rect(w.pin.0.map_or(r.x, |x| x - aw), w.pin.1.map_or(r.y, |y| y - ah), aw, ah);
            w.waiting = Some((serial, Instant::now()));
        }
        let shown = crate::xwm::Shown { max: w.place == Place::Max, full: w.place == Place::Full, minimized: w.minimized, active };
        self.xs.tell(server, ToX::Place(window, r));
        self.xs.tell(server, ToX::Shown(window, shown));
    }

    /// X11 programs always know where on the screen their windows are.
    fn tell_where(&self, id: u32) {
        if let Some(Win { kind: Kind::X11(s, w), r, asked, .. }) = self.win(id) {
            self.xs.tell(*s, ToX::Place(*w, rect(r.x, r.y, asked.0, asked.1)));
        }
    }

    pub fn acked(&mut self, surf: &ObjectId, serial: u32) {
        if let Some(id) = self.window_of(surf) {
            let w = self.win_mut(id);
            if w.waiting.is_some_and(|w| w.0 == serial) {
                w.waiting = None;
            }
        }
    }

    pub fn place(&mut self, id: u32, p: Place) {
        let w = self.win_mut(id);
        w.home = None;
        let r = w.frame();
        self.place_on(id, p, if r.is_empty() { self.here() } else { self.screen_of(&r) });
    }

    pub fn place_on(&mut self, id: u32, p: Place, screen: usize) {
        let (room, full) = (self.room_of(screen), self.screens[screen].r);
        if matches!(p, Place::Max | Place::Left | Place::Right) && self.win(id).unwrap().fixed() {
            return;
        }
        self.hurt_window(id);
        let w = self.win_mut(id);
        w.pin = (None, None);
        if w.place == Place::Normal && p != Place::Normal {
            w.back_to = w.r;
        }
        if w.place != Place::Full {
            w.before = w.place;
        }
        w.place = p;
        let t = w.title_height();
        w.r = match p {
            Place::Normal => w.back_to,
            Place::Max => rect(room.x, room.y + t, room.w, room.h - t),
            Place::Left => rect(room.x, room.y + t, room.w / 2, room.h - t),
            Place::Right => rect(room.x + room.w / 2, room.y + t, room.w - room.w / 2, room.h - t),
            Place::Full => full,
        };
        w.asked = (w.r.w, w.r.h);
        self.configure(id);
        self.hurt_window(id);
        self.repoint();
    }

    /// Put a window on this screen, with `r` as its own place there.
    pub fn put_on(&mut self, id: u32, screen: usize, r: Rect, place: Place) {
        let (room, s) = (self.room_of(screen), self.screens[screen].r);
        let w = self.win(id).unwrap();
        let t = if w.framed { TITLE } else { 0 };
        let r = r.translate(s.x, s.y);
        let (mw, mh) = if w.fixed() { (r.w, r.h) } else { (r.w.min(room.w), r.h.min(room.h - t)) };
        // all of it, if it fits, and else its title
        let at = rect(r.x.min(room.right() - mw).max(room.x), r.y.min(room.bottom() - mh).max(room.y + t), mw, mh);
        let w = self.win_mut(id);
        w.pin = (None, None);
        w.back_to = at;
        if place != Place::Normal {
            w.place = place;
            return self.place_on(id, place, screen);
        }
        (w.place, w.r) = (Place::Normal, rect(at.x, at.y, w.r.w, w.r.h));
        if (mw, mh) != w.asked && w.asked != (0, 0) || (mw, mh) != (w.r.w, w.r.h) {
            w.asked = (mw, mh);
            if w.mapped {
                self.configure(id);
            }
        }
        self.tell_where(id);
    }

    /// To the next screen, and the same there.
    pub fn send_over(&mut self, id: u32, by: i32) {
        let n = self.screens.len();
        let w = self.win(id).unwrap();
        let (r, place) = (if w.place == Place::Normal { w.r } else { w.back_to }, w.place);
        let from = self.screen_of(&w.frame());
        // from left to right, as they stand
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|i| (self.screens[*i].r.x, self.screens[*i].r.y));
        let at = order.iter().position(|i| *i == from).unwrap() as i32;
        let to = order[(at + by).rem_euclid(n as i32) as usize];
        if to == from {
            return;
        }
        self.hurt_window(id);
        self.win_mut(id).home = None;
        let (a, b) = (self.room_of(from), self.room_of(to));
        // as far along as it was
        let along = |v: i32, len: i32, from: i32, to: i32| if from > len { v.max(0) * (to - len).max(0) / (from - len) } else { 0 };
        let (x, y) = (along(r.x - a.x, r.w, a.w, b.w), along(r.y - a.y, r.h, a.h, b.h));
        self.put_on(id, to, rect(x, y, r.w, r.h), place);
        self.hurt_window(id);
        self.repoint();
        self.tell_focus();
    }

    /// Whatever is being dragged stays where it is.
    pub fn let_go(&mut self) {
        self.grab = Grab::None;
        self.snap = None;
    }

    /// Nothing is held or dragged.
    pub fn idle(&self) -> bool {
        matches!(self.grab, Grab::None)
    }

    pub fn dismiss_popups(&mut self) {
        for p in self.popups.iter().rev() {
            p.popup.popup_done();
        }
        for f in &self.floats {
            self.xs.tell(f.server, ToX::Dismiss);
        }
    }

    /// The pointer is somewhere else at once.
    pub fn jump(&mut self, x: f32, y: f32) {
        self.damage_cursor();
        (self.px, self.py) = (x, y);
        self.damage_cursor();
    }

    /// It no longer wants to fill the screen, or the room above the taskbar.
    pub fn unplace(&mut self, id: u32) {
        let w = self.win(id).unwrap();
        let to = if w.place == Place::Full { w.before } else { Place::Normal };
        self.place(id, to);
    }

    pub fn minimize(&mut self, id: u32) {
        if self.win(id).unwrap().aside {
            return; // there would be no way to get it back
        }
        self.hurt_window(id);
        self.win_mut(id).minimized = true;
        if self.front == Some(id) {
            self.front = None;
            self.focus_next();
        }
        if matches!(self.win(id).unwrap().kind, Kind::X11(..)) {
            self.configure(id);
        }
        self.repoint();
        self.tell_focus();
    }

    /// Does this window belong to that one, if only by way of others?
    fn belongs(&self, id: u32, to: u32) -> bool {
        let mut w = self.win(id);
        for _ in 0..self.wins.len() {
            let Some(p) = w.and_then(|w| w.parent) else { return false };
            if p == to {
                return true;
            }
            w = self.win(p);
        }
        false
    }

    /// Bring to the front and give it the keyboard.
    pub fn focus(&mut self, id: u32) {
        if self.win(id).is_none() {
            return;
        }
        // a question that has to be answered first comes first
        let before = |w: &&Win| w.modal && w.mapped && self.belongs(w.id, id);
        let id = self.wins.iter().rev().find(before).map_or(id, |w| w.id);
        self.uses += 1;
        let used = self.uses;
        let w = self.win_mut(id);
        w.minimized = false;
        w.used = used;
        // those that belong to it stay above it
        let own: Vec<u32> = self.wins.iter().map(|w| w.id).filter(|w| self.belongs(*w, id)).collect();
        self.wins.sort_by_key(|w| if own.contains(&w.id) { 2 } else { (w.id == id) as u8 });
        self.set_front(Some(id));
        self.tell_order(id);
        self.hurt_window(id);
        self.repoint();
    }

    /// An X server finds out by itself what is under the mouse.
    pub fn tell_order(&self, id: u32) {
        let Some(Kind::X11(s, _)) = self.win(id).map(|w| &w.kind) else { return };
        let of = |w: &Win| if let Kind::X11(t, x) = w.kind { (t == *s).then_some(x) } else { None };
        self.xs.tell(*s, ToX::Order(self.wins.iter().filter_map(of).collect()));
    }

    /// Which X server a window is from, if any.
    fn server_of(&self, id: Option<u32>) -> Option<u32> {
        match self.win(id?)?.kind {
            Kind::X11(s, _) => Some(s),
            _ => None,
        }
    }

    fn set_front(&mut self, id: Option<u32>) {
        if self.front == id {
            return;
        }
        let old = std::mem::replace(&mut self.front, id);
        let serial = self.serial();
        let (from, to) = (self.server_of(old), self.server_of(id));
        if let Some(s) = from.filter(|_| from != to) {
            self.xs.tell(s, ToX::Dismiss);
            self.xs.tell(s, ToX::Focus(None));
        }
        if let Some(o) = old.filter(|o| self.win(*o).is_some()) {
            self.hurt_window(o);
            let surf = self.win(o).unwrap().surf.clone();
            if let Some(s) = self.surfs.get(&surf).map(|s| s.res.clone()) {
                for k in self.keyboards.iter().filter(|k| k.id().same_client_as(&surf)) {
                    k.leave(serial, &s);
                }
            }
            if self.win(o).unwrap().mapped {
                self.configure(o);
            }
        }
        if let Some(n) = id {
            let surf = self.win(n).unwrap().surf.clone();
            for k in self.keyboards.clone().iter().filter(|k| k.id().same_client_as(&surf)) {
                self.enter_keyboard(k, &surf);
            }
            if self.win(n).unwrap().mapped {
                self.configure(n);
            }
            if let Kind::X11(s, x) = self.win(n).unwrap().kind {
                self.xs.tell(s, ToX::Focus(Some(x)));
            }
            self.offer_clip();
        }
        self.tell_focus();
        self.panel_changed(PanelId::Bar);
    }

    fn enter_keyboard(&mut self, k: &wl_keyboard::WlKeyboard, surf: &ObjectId) {
        let serial = self.serial();
        let Some(s) = self.surfs.get(surf) else { return };
        k.enter(serial, &s.res, Vec::new());
        let (held, locked) = self.kb.mods.to_mask();
        k.modifiers(serial, held, 0, locked, 0);
    }

    /// A program asked for the keyboard: tell it how ours works.
    pub fn greet_keyboard(&mut self, k: &wl_keyboard::WlKeyboard) {
        k.keymap(wl_keyboard::KeymapFormat::XkbV1, self.keymap.0.as_fd(), self.keymap.1);
        if k.version() >= 4 {
            k.repeat_info(30, 400);
        }
        if let Some(f) = self.front_surface().filter(|f| k.id().same_client_as(f)) {
            self.enter_keyboard(k, &f);
        }
    }

    /// The front app, and the apps with something on screen.
    pub fn tell_focus(&mut self) {
        let front = self.front.and_then(|f| self.win(f)).and_then(|w| w.run_id.clone());
        let shown: Vec<&Win> = self.wins.iter().filter(|w| w.shown()).collect();
        let frames: Vec<Rect> = shown.iter().map(|w| w.frame()).collect();
        let mut visible: Vec<String> =
            shown.iter().enumerate().filter(|(i, _)| !covered(&frames[*i], &frames[i + 1..])).filter_map(|(_, w)| w.run_id.clone()).collect();
        visible.sort();
        visible.dedup();
        let mut open: Vec<String> = self.wins.iter().filter_map(|w| w.run_id.clone()).collect();
        open.sort();
        open.dedup();
        let now = (front, visible, open);
        if self.told.as_ref() != Some(&now) {
            self.tell(ToSteward::Focus { front: now.0.clone(), visible: now.1.clone(), open: now.2.clone() });
            self.told = Some(now);
        }
    }

    pub fn tell(&mut self, m: ToSteward) {
        if let Some(l) = &mut self.steward {
            l.send(&m);
        }
    }

    // ---- what apps draw ----

    pub fn commit(&mut self, id: &ObjectId) {
        let Some(s) = self.surfs.get_mut(id) else { return };
        let next = std::mem::take(&mut s.next);
        if !s.coming.is_empty() || next.busy().is_some() {
            return s.coming.push_back(next);
        }
        self.show(id, next);
    }

    /// What the pictures at the front of each line wait for.
    pub fn coming(&self) -> Vec<RawFd> {
        self.surfs.values().filter_map(|s| s.coming.front()?.busy()).collect()
    }

    /// Show those that have been finished meanwhile.
    pub fn arrived(&mut self) {
        let list: Vec<ObjectId> = self.surfs.iter().filter(|(_, s)| !s.coming.is_empty()).map(|(id, _)| id.clone()).collect();
        for id in list {
            while let Some(next) = self.surfs.get_mut(&id).and_then(|s| s.coming.pop_front_if(|n| n.busy().is_none())) {
                self.show(&id, next);
            }
        }
    }

    fn show(&mut self, id: &ObjectId, next: Next) {
        // a smaller picture, or one that sits elsewhere, uncovers what was under the last
        let before = self.covers(id);
        self.take_picture(id, next);
        let after = self.covers(id);
        if before != after {
            before.into_iter().chain(after).for_each(|r| self.hurt(r));
        }
    }

    /// The parts of the screen that a surface and those on it cover.
    fn covers(&self, id: &ObjectId) -> Vec<Rect> {
        let (Some((x, y)), Some(s)) = (self.origin(id), self.surfs.get(id)) else { return vec![] };
        let mut v = vec![rect(x, y, s.w, s.h)];
        for c in &s.subs {
            v.extend(self.covers(c));
        }
        v
    }

    fn take_picture(&mut self, id: &ObjectId, next: Next) {
        let Some(s) = self.surfs.get_mut(id) else { return };
        s.frames.extend(next.frames);
        if next.geo.is_some() {
            s.geo = next.geo;
        }
        if let Some(v) = next.view.filter(|v| *v != s.view) {
            if s.view.plain() {
                s.raw = (std::mem::take(&mut s.px), s.w, s.h);
            } else if v.plain() {
                (s.px, s.w, s.h) = std::mem::take(&mut s.raw);
            }
            s.view = v;
        }
        // what is shown otherwise than drawn is kept both ways
        let as_drawn = s.view.plain();
        let shown_before = (s.w, s.h);
        if !as_drawn {
            std::mem::swap(&mut s.raw.0, &mut s.px);
            (s.w, s.h) = (s.raw.1, s.raw.2);
        }
        let mut changed = Vec::new();
        let old = (s.w, s.h);
        let had = !s.px.is_empty();
        let attached = next.buffer.is_some();
        match next.buffer {
            Some(Some(b)) => {
                let (shm, chip) = (b.data::<crate::shm::Buffer>(), b.data::<crate::dma::Buffer>());
                if let Some(d) = shm.map(|d| &d.plan).or(chip.map(|d| d.plan())) {
                    let whole = rect(0, 0, d.w, d.h);
                    if (d.w, d.h) != old || !had {
                        s.px = vec![0; (d.w * d.h) as usize];
                        (s.w, s.h) = (d.w, d.h);
                        changed = vec![whole];
                    } else {
                        changed = next.damage.iter().map(|r| r.intersect(&whole)).collect();
                    }
                    s.opaque = d.opaque;
                    if let Some(d) = shm {
                        d.read(&mut s.px, &changed);
                    } else if let Some(d) = chip {
                        d.read(&mut s.px, &changed);
                    }
                }
                b.release();
            }
            Some(None) => {
                s.px = Vec::new();
                (s.w, s.h) = (0, 0);
            }
            None => {}
        }
        let mut resized = old != (s.w, s.h);
        if !as_drawn {
            let (px, w, h) = s.view.apply(&s.px, s.w, s.h);
            s.raw = (std::mem::replace(&mut s.px, px), s.w, s.h);
            (s.w, s.h) = (w, h);
            resized = shown_before != (w, h);
            changed = vec![rect(0, 0, w, h)];
        }
        let (has, role) = (!s.px.is_empty(), s.role.clone());
        match role {
            Role::Window => {
                let Some(w) = self.window_of(id) else { return };
                let win = self.win_mut(w);
                if attached && win.loading() && win.silent.is_none() {
                    // it shows how far it is: a sign of life
                    if let Some(p) = &mut win.ping {
                        p.1 = Instant::now();
                    }
                }
                if !self.win(w).unwrap().mapped {
                    if has {
                        self.map_window(w);
                    } else if !attached {
                        // the first, empty commit asks what size to be
                        self.configure(w);
                    }
                } else if !has {
                    self.hurt_window(w);
                    self.win_mut(w).mapped = false;
                    if self.front == Some(w) {
                        self.front = None;
                        self.focus_next();
                    }
                } else {
                    self.settle(w);
                }
            }
            Role::Popup => {
                let Some(i) = self.popups.iter().position(|p| p.surf == *id) else { return };
                if !has {
                    let (px, py) = self.origin(&self.popups[i].parent.clone()).unwrap_or((0, 0));
                    let g = self.surfs.get(&self.popups[i].parent).map_or(rect(0, 0, 0, 0), |s| s.geometry());
                    let (ox, oy) = (px + g.x, py + g.y);
                    let from = self.popups[i].pos.anchor().translate(ox, oy);
                    let room = self.screens[self.screen_of(&from)].r;
                    let at = self.popups[i].pos.place(room.translate(-ox, -oy));
                    let serial = self.serial();
                    let p = &mut self.popups[i];
                    p.at = at.translate(ox, oy);
                    p.popup.configure(at.x, at.y, at.w, at.h);
                    p.xdg.configure(serial);
                } else if !self.popups[i].mapped {
                    self.popups[i].mapped = true;
                    self.damage_surface(id);
                    self.repoint();
                }
            }
            Role::Cursor => self.damage_cursor(),
            Role::Float if resized => self.repoint(),
            _ => {}
        }
        if let Some((ox, oy)) = self.origin(id) {
            for r in changed {
                self.hurt(r.translate(ox, oy));
            }
        }
    }

    /// Where a surface's corner is on screen.
    pub fn origin(&self, id: &ObjectId) -> Option<(i32, i32)> {
        let s = self.surfs.get(id)?;
        match &s.role {
            Role::Window => {
                let w = self.wins.iter().find(|w| w.surf == *id).filter(|w| w.shown())?;
                let g = s.geometry();
                Some((w.r.x - g.x, w.r.y - g.y))
            }
            Role::Popup => {
                let p = self.popups.iter().find(|p| p.surf == *id)?;
                let g = s.geometry();
                Some((p.at.x - g.x, p.at.y - g.y))
            }
            Role::Float => self.floats.iter().find(|f| f.surf == *id).map(|f| (f.at.x, f.at.y)),
            Role::Sub { parent, x, y } => self.origin(parent).map(|(a, b)| (a + x, b + y)),
            _ => None,
        }
    }

    pub fn damage_surface(&mut self, id: &ObjectId) {
        self.covers(id).into_iter().for_each(|r| self.hurt(r));
    }

    pub fn map_window(&mut self, id: u32) {
        let g = self.surfs[&self.win(id).unwrap().surf].geometry();
        let parent = self.win(id).unwrap().parent.and_then(|p| self.win(p)).filter(|p| p.shown()).map(|p| p.frame());
        let room = self.room_of(parent.map_or(self.here(), |p| self.screen_of(&p)));
        let w = self.win_mut(id);
        if matches!(w.kind, Kind::X11(..)) {
            // that has been settled when it asked to be shown
        } else if let (Place::Normal, Some(p)) = (w.place, parent) {
            let t = w.title_height();
            w.r = above(p, room, (g.w, g.h + t));
            (w.r.y, w.r.h) = (w.r.y + t, w.r.h - t);
            if (w.r.w, w.r.h) != (g.w, g.h) {
                w.asked = (w.r.w, w.r.h);
            }
        } else if w.place == Place::Normal {
            let t = w.title_height();
            let (gw, gh) = (g.w.min(room.w), g.h.min(room.h - t));
            let f = self.next_spot(room, gw, gh + t);
            let w = self.win_mut(id);
            w.r = rect(f.x, f.y + t, gw, gh);
            if (gw, gh) != (g.w, g.h) {
                w.asked = (gw, gh);
            }
        }
        // not before this, or it would count itself when looking for a spot
        self.win_mut(id).mapped = true;
        let small = self.win(id).unwrap().minimized;
        self.focus(id);
        self.configure(id);
        if small {
            self.minimize(id);
        }
        self.tell_focus();
    }

    /// Where the next window goes that has no idea of its own. Each a little
    /// further along, so none hides another.
    pub fn next_spot(&self, room: Rect, w: i32, h: i32) -> Rect {
        let n = self.wins.iter().filter(|w| w.shown() && !w.frame().intersect(&room).is_empty()).count() as i32;
        let (c, step) = (room.centered(w, h), n % 6 * 28 - 56);
        let within = |v: i32, from: i32, free: i32| v.clamp(from, from + free.max(0));
        rect(within(c.x + step, room.x, room.w - w), within(c.y + step, room.y, room.h - h), w, h)
    }

    /// The app drew at a new size: adopt it.
    fn settle(&mut self, id: u32) {
        let w = self.win_mut(id);
        let (asked, x11) = (w.asked, matches!(w.kind, Kind::X11(..)));
        let g = self.surfs[&self.win(id).unwrap().surf].geometry();
        if x11 {
            if (g.w, g.h) != asked {
                return; // from before that was asked for
            }
            self.win_mut(id).waiting = None;
        }
        let w = self.win(id).unwrap();
        if (g.w, g.h) == (w.r.w, w.r.h) || w.place != Place::Normal {
            return;
        }
        self.hurt_window(id);
        let w = self.win_mut(id);
        if let Some(x) = w.pin.0 {
            w.r.x = x - g.w;
        }
        if let Some(y) = w.pin.1 {
            w.r.y = y - g.h;
        }
        (w.r.w, w.r.h) = (g.w, g.h);
        self.hurt_window(id);
        // the pointer may have moved on while the app was drawing
        if let Grab::Resize { id: g, .. } = self.grab {
            if g == id {
                self.drag();
            }
        }
    }

    // ---- is anybody there ----

    fn ping(&mut self, id: u32) {
        let Some(w) = self.win(id) else { return };
        if w.ping.is_some() || self.run_state(w) != RunState::Running {
            return;
        }
        let serial = self.serial + 1;
        match w.kind {
            Kind::X11(..) if !w.pings => return, // older than the question
            Kind::X11(s, x) => self.xs.tell(s, ToX::Ping(x, serial)),
            _ => {
                let Some(b) = self.bases.iter().find(|b| b.id().same_client_as(&w.surf)) else { return };
                b.ping(serial);
            }
        }
        self.serial = serial;
        self.win_mut(id).ping = Some((serial, Instant::now()));
    }

    pub fn pong(&mut self, serial: u32) {
        let Some(w) = self.wins.iter_mut().find(|w| w.ping.is_some_and(|p| p.0 == serial)) else { return };
        w.ping = None;
        if w.silent.is_some() {
            let id = w.id;
            self.answered(id);
            self.hurt_window(id);
        }
    }

    /// This window need not be waited for any longer. If it was the only one of
    /// its app, take back that the app does not answer.
    fn answered(&mut self, id: u32) {
        let w = self.win_mut(id);
        w.silent = None;
        let Some(app) = w.run_id.clone() else { return };
        if !self.wins.iter().any(|w| w.silent.is_some() && w.run_id.as_ref() == Some(&app)) {
            self.tell(ToSteward::NotAnswering { app, seconds: 0.0 });
        }
    }

    /// Once a second.
    pub fn check_answers(&mut self) {
        if let Some(f) = self.front {
            self.ping(f);
        }
        let ids: Vec<u32> = self.wins.iter().map(|w| w.id).collect();
        for id in ids {
            let w = self.win(id).unwrap();
            let asleep = self.run_state(w) != RunState::Running;
            let w = self.win_mut(id);
            if asleep {
                // paused by us: silence means nothing
                if let Some(p) = &mut w.ping {
                    p.1 = Instant::now();
                }
                continue;
            }
            let Some((_, at)) = w.ping else { continue };
            let secs = at.elapsed().as_secs_f32();
            if secs >= if w.loading() { 20.0 } else { 3.0 } {
                let first = w.silent.is_none();
                w.silent = Some(at);
                if let Some(app) = w.run_id.clone() {
                    self.tell(ToSteward::NotAnswering { app, seconds: secs });
                }
                if first {
                    self.hurt_window(id);
                }
            }
        }
    }

    // ---- pointer ----

    pub fn damage_cursor(&mut self) {
        let (x, y) = (self.px as i32, self.py as i32);
        let r = match &self.guest_cursor {
            Some((id, hx, hy)) => self.surfs.get(id).map(|s| rect(x - hx, y - hy, s.w, s.h)),
            None => None,
        };
        let r = r.unwrap_or_else(|| {
            let h = self.shapes.hotspot(self.cursor);
            rect(x - h.0, y - h.1, crate::cursor::SIZE, crate::cursor::SIZE)
        });
        self.hurt(r);
    }

    pub fn set_cursor(&mut self, c: Cursor) {
        if self.cursor != c {
            self.damage_cursor();
            self.cursor = c;
            self.damage_cursor();
        }
    }

    /// Is the pointer over something of this pointer object's program?
    pub fn pointer_is_on(&self, pointer: &ObjectId) -> bool {
        matches!(&self.on, Target::Surface(s, ..) if s.same_client_as(pointer))
    }

    fn hit_surface(&self, id: &ObjectId, ox: i32, oy: i32, x: i32, y: i32) -> Option<Target> {
        let s = self.surfs.get(id)?;
        for c in s.subs.iter().rev() {
            if let Some(Role::Sub { x: sx, y: sy, .. }) = self.surfs.get(c).map(|c| &c.role) {
                if let Some(t) = self.hit_surface(c, ox + sx, oy + sy, x, y) {
                    return Some(t);
                }
            }
        }
        s.takes_input(x - ox, y - oy).then(|| Target::Surface(id.clone(), ox, oy))
    }

    fn target_at(&self, x: i32, y: i32) -> Target {
        let on = |id: PanelId| self.panels[&id].open && self.panels[&id].r.contains(x, y);
        if let Some(id) = PanelId::TOP_DOWN.into_iter().find(|id| !matches!(id, PanelId::Icons | PanelId::Bar) && on(*id)) {
            return Target::Panel(id);
        }
        for p in self.popups.iter().rev().filter(|p| p.mapped) {
            if let Some((ox, oy)) = self.origin(&p.surf) {
                if let Some(t) = self.hit_surface(&p.surf, ox, oy, x, y) {
                    return t;
                }
            }
        }
        for f in self.floats.iter().rev() {
            if let Some(t) = self.hit_surface(&f.surf, f.at.x, f.at.y, x, y) {
                return t;
            }
        }
        if on(PanelId::Bar) {
            return Target::Panel(PanelId::Bar);
        }
        for w in self.wins.iter().rev().filter(|w| w.shown()) {
            let f = w.frame();
            if w.framed && w.place == Place::Normal && !w.fixed() && f.inset(-EDGE).contains(x, y) && !f.inset(1).contains(x, y) {
                let near = 16;
                let ex = if x < f.x + near && (x < f.x + 1 || y < f.y + 1 || y >= f.bottom() - 1) && x < f.x + near {
                    -1
                } else if x >= f.right() - near && (x >= f.right() - 1 || y < f.y + 1 || y >= f.bottom() - 1) {
                    1
                } else {
                    0
                };
                let ey = if y < f.y + near && (y < f.y + 1 || ex != 0 && y < f.y + near) {
                    -1
                } else if y >= f.bottom() - near && (y >= f.bottom() - 1 || ex != 0) {
                    1
                } else {
                    0
                };
                return Target::Frame(w.id, Part::Edge(ex, ey));
            }
            if w.framed && f.contains(x, y) && y < w.r.y {
                let b = (f.right() - x) / 46;
                return Target::Frame(w.id, match b {
                    0 => Part::Close,
                    1 if w.buttons() > 1 => Part::Max,
                    2 if w.buttons() > 1 => Part::Min,
                    _ => Part::Title,
                });
            }
            let inside = w.r.contains(x, y);
            if inside && !self.awake(w) {
                return Target::Frame(w.id, Part::Inert);
            }
            if let Some((ox, oy)) = self.origin(&w.surf) {
                if let Some(t) = self.hit_surface(&w.surf, ox, oy, x, y) {
                    // keep apps from drawing over their own frame
                    if !w.framed || inside {
                        return t;
                    }
                }
            }
            if inside {
                return Target::Frame(w.id, Part::Inert);
            }
        }
        if self.panels[&PanelId::Icons].r.contains(x, y) {
            return Target::Panel(PanelId::Icons);
        }
        Target::Nothing
    }

    pub fn target(&self) -> &Target {
        &self.on
    }

    fn time(&self) -> u32 {
        self.now_ms()
    }

    fn client_pointers(&self, surf: &ObjectId) -> Vec<wl_pointer::WlPointer> {
        self.pointers.iter().filter(|p| p.id().same_client_as(surf)).cloned().collect()
    }

    /// The pointer may already be on a window of whoever asks for it only now.
    pub fn greet_pointer(&mut self, p: &wl_pointer::WlPointer) {
        let Target::Surface(s, ox, oy) = &self.on else { return };
        let Some(sf) = self.surfs.get(s).filter(|_| p.id().same_client_as(s)).map(|s| s.res.clone()) else { return };
        let (x, y) = ((self.px - *ox as f32) as f64, (self.py - *oy as f32) as f64);
        p.enter(self.serial(), &sf, x, y);
        if p.version() >= 5 {
            p.frame();
        }
    }

    /// May we send this surface's program anything? One that is not reading
    /// would only have it pile up.
    fn listening(&self, surf: &ObjectId) -> bool {
        self.wins.iter().filter(|w| w.surf.same_client_as(surf)).all(|w| self.awake(w))
    }

    fn enter(&mut self, t: Target) {
        if self.on == t {
            return;
        }
        let old = std::mem::replace(&mut self.on, t.clone());
        let changed = match (&old, &t) {
            (Target::Surface(a, ..), Target::Surface(b, ..)) => a != b,
            _ => true,
        };
        let serial = self.serial();
        if let Target::Surface(s, ..) = &old {
            // also when it is not listening: it is told once, and must know when it is again
            if changed {
                if let Some(sf) = self.surfs.get(s).map(|s| s.res.clone()) {
                    for p in self.client_pointers(s) {
                        p.leave(serial, &sf);
                        if p.version() >= 5 {
                            p.frame();
                        }
                    }
                }
            }
        }
        if let Target::Panel(id) = &old {
            if old != t {
                self.panel_event(*id, Ev::Leave);
            }
        }
        for x in [&old, &t] {
            if let Target::Frame(id, _) = x {
                self.hurt_window(*id);
            }
        }
        if changed {
            self.damage_cursor();
            self.guest_cursor = None;
            self.cursor_hidden = false;
        }
        match &t {
            Target::Surface(s, ox, oy) if changed => {
                self.set_cursor(Cursor::Arrow);
                let (x, y) = ((self.px - *ox as f32) as f64, (self.py - *oy as f32) as f64);
                if let Some(sf) = self.surfs.get(s).map(|s| s.res.clone()) {
                    for p in self.client_pointers(s) {
                        p.enter(serial, &sf, x, y);
                        if p.version() >= 5 {
                            p.frame();
                        }
                    }
                }
            }
            Target::Frame(_, Part::Edge(ex, ey)) => {
                let c = match (ex, ey) {
                    (0, _) => Cursor::ResizeV,
                    (_, 0) => Cursor::ResizeH,
                    (a, b) if a == b => Cursor::ResizeNwSe,
                    _ => Cursor::ResizeNeSw,
                };
                self.set_cursor(c);
            }
            Target::Surface(..) => {}
            _ => self.set_cursor(Cursor::Arrow),
        }
    }

    /// Something under the pointer may have changed without it moving.
    pub fn repoint(&mut self) {
        if matches!(self.grab, Grab::None) {
            let t = self.target_at(self.px as i32, self.py as i32);
            self.enter(t);
        }
    }

    /// The mouse was moved by so much, which should bring the pointer to `to`.
    fn pushed(&mut self, by: (f32, f32), raw: (f32, f32), to: (f32, f32)) {
        self.check_holds();
        if let Target::Surface(s, ..) = &self.on {
            if !self.relatives.is_empty() && self.listening(s) {
                let ps = self.client_pointers(s);
                self.tell_relative(&ps, by, raw);
                if self.pointer_locked() {
                    ps.iter().filter(|p| p.version() >= 5).for_each(|p| p.frame());
                }
            }
        }
        if self.pointer_locked() {
            return;
        }
        match self.pointer_room() {
            Some(r) => self.moved(to.0.clamp(r.x as f32, r.right() as f32 - 1.0), to.1.clamp(r.y as f32, r.bottom() as f32 - 1.0)),
            None => {
                if self.shove(to) {
                    return; // it goes on from there once the screens lie as they stand
                }
                let to = self.land(to);
                self.moved(to.0, to.1);
            }
        }
    }

    /// A game lets go of the pointer, and says where it should be now.
    pub fn put_pointer(&mut self, x: f32, y: f32) {
        self.moved(x, y);
    }

    /// The surface under the pointer.
    pub fn pointed_at(&self) -> Option<&ObjectId> {
        match &self.on {
            Target::Surface(s, ..) => Some(s),
            _ => None,
        }
    }

    fn moved(&mut self, x: f32, y: f32) {
        let (x, y) = (x.clamp(0.0, self.w as f32 - 1.0), y.clamp(0.0, self.h as f32 - 1.0));
        if (x, y) == (self.px, self.py) {
            return;
        }
        self.damage_cursor();
        (self.px, self.py) = (x, y);
        self.damage_cursor();
        match &self.grab {
            Grab::Move { .. } | Grab::Resize { .. } => return self.drag(),
            Grab::Hold => {}
            Grab::None => {
                let t = self.target_at(x as i32, y as i32);
                self.enter(t);
            }
        }
        match self.on.clone() {
            Target::Panel(id) => self.panel_event(id, Ev::Move),
            Target::Surface(s, ox, oy) if self.listening(&s) => {
                let t = self.time();
                for p in self.client_pointers(&s) {
                    p.motion(t, (x - ox as f32) as f64, (y - oy as f32) as f64);
                    if p.version() >= 5 {
                        p.frame();
                    }
                }
            }
            _ => {}
        }
    }

    fn drag(&mut self) {
        let (x, y) = (self.px, self.py);
        match self.grab {
            Grab::Move { id, dx, dy, moved, from } => {
                let w = self.win(id).unwrap();
                let far = moved || (w.r.x as f32 - (x - dx)).abs() + (w.r.y as f32 - (y - dy)).abs() > 6.0;
                if !far {
                    return;
                }
                if w.place != Place::Normal {
                    // pulled loose: back to its own size, still under the pointer
                    let from = w.back_to;
                    let share = (x - w.r.x as f32) / w.r.w as f32;
                    let bw = w.back_to.w;
                    self.place(id, Place::Normal);
                    let dx = share * bw as f32;
                    self.grab = Grab::Move { id, dx, dy, moved: true, from };
                    return self.drag();
                }
                self.hurt_window(id);
                let screen = self.here();
                let (room, s) = (self.room_of(screen), self.screens[screen].r);
                let w = self.win_mut(id);
                w.home = None;
                w.r.x = (x - dx) as i32;
                w.r.y = ((y - dy) as i32).clamp(room.y + TITLE, room.bottom() - 4);
                self.hurt_window(id);
                self.tell_where(id);
                self.grab = Grab::Move { id, dx, dy, moved: true, from };
                // where another screen follows, there is no edge to push against
                let end = |x: f32, y: f32| !self.screens.iter().any(|o| o.r.contains(x as i32, y as i32));
                let snap = if y < s.y as f32 + 3.0 && end(x, s.y as f32 - 1.0) {
                    Some(Place::Max)
                } else if x < s.x as f32 + 3.0 && end(s.x as f32 - 1.0, y) {
                    Some(Place::Left)
                } else if x > s.right() as f32 - 4.0 && end(s.right() as f32, y) {
                    Some(Place::Right)
                } else {
                    None
                };
                let snap = snap.map(|p| (p, screen));
                if snap != self.snap {
                    self.snap = snap;
                    self.hurt_all();
                }
            }
            Grab::Resize { id, edge, from, at } => {
                let w = self.win_mut(id);
                let (nw, nh) = w.fit(((from.w as f32 + (x - at.0) * edge.0 as f32) as i32, (from.h as f32 + (y - at.1) * edge.1 as f32) as i32));
                let want = (if edge.0 == 0 { from.w } else { nw }, if edge.1 == 0 { from.h } else { nh });
                // one request at a time; `settle` asks for the next
                let x11 = matches!(w.kind, Kind::X11(..));
                // an X11 program may have nothing new to draw, and never says so
                if w.asked != want && w.waiting.is_none_or(|w| x11 && w.1.elapsed() > Duration::from_millis(150)) {
                    w.asked = want;
                    w.pin = ((edge.0 < 0).then_some(from.right()), (edge.1 < 0).then_some(from.bottom()));
                    self.configure(id);
                }
            }
            _ => {}
        }
    }

    pub fn start_move(&mut self, id: u32) {
        let Some(w) = self.win(id) else { return };
        // it is too late if the button has been let go of
        if w.place == Place::Full || !matches!(self.grab, Grab::Hold) {
            return;
        }
        self.grab = Grab::Move { id, dx: self.px - w.r.x as f32, dy: self.py - w.r.y as f32, moved: false, from: w.r };
    }

    pub fn start_resize(&mut self, id: u32, edge: (i32, i32)) {
        if let Some(w) = self.win(id).filter(|w| w.place == Place::Normal && !w.fixed() && matches!(self.grab, Grab::Hold)) {
            self.grab = Grab::Resize { id, edge, from: w.r, at: (self.px, self.py) };
        }
    }

    fn button(&mut self, code: u16, down: bool) {
        self.super_alone = false;
        let b = match code {
            0x110 => Button::Left,
            0x111 => Button::Right,
            _ => Button::Middle,
        };
        if !down {
            match std::mem::replace(&mut self.grab, Grab::None) {
                Grab::Move { id, from, .. } => {
                    if let Some((p, screen)) = self.snap.take() {
                        // afterwards it goes back to where it came from, not to the edge
                        self.hurt_window(id);
                        let was = self.screen_of(&from);
                        let (a, b) = (self.screens[was].r, self.screens[screen].r);
                        self.win_mut(id).r = from.translate(b.x - a.x, b.y - a.y);
                        self.place_on(id, p, screen);
                        self.hurt_all();
                    }
                }
                Grab::Resize { id, .. } => {
                    if self.win(id).is_some() {
                        self.configure(id);
                    }
                }
                _ => {}
            }
            match self.on.clone() {
                Target::Panel(id) => self.panel_event(id, Ev::Up { button: b }),
                Target::Surface(s, ..) => self.send_button(&s, code, false),
                Target::Frame(id, part) if b == Button::Left => self.frame_click(id, part),
                _ => {}
            }
            return self.repoint();
        }

        let here = (self.px as i32, self.py as i32);
        let (at, pos, n) = self.last_down;
        let near = (pos.0 - here.0).abs() < 5 && (pos.1 - here.1).abs() < 5;
        let count = if near && at.elapsed() < Duration::from_millis(400) { n + 1 } else { 1 };
        self.last_down = (Instant::now(), here, count);

        let on = self.on.clone();
        // clicking elsewhere closes what had popped up
        for id in [PanelId::Start, PanelId::Why, PanelId::Net, PanelId::Devices, PanelId::Sound, PanelId::Screens, PanelId::Menu] {
            let keep = on == Target::Panel(id) || (on == Target::Panel(PanelId::Bar) && id != PanelId::Menu);
            if self.panels[&id].open && !keep {
                self.open_panel(id, false);
            }
        }
        let on_popup = matches!(&on, Target::Surface(s, ..) if self.popups.iter().any(|p| p.surf == *s));
        if !on_popup {
            for p in self.popups.iter().rev() {
                p.popup.popup_done();
            }
        }
        // so do the menus of X11 programs, but they have to be told
        let mut told = vec![];
        for f in &self.floats {
            let own = matches!(&on, Target::Surface(s, ..) if s.same_client_as(&f.surf));
            if !own && !told.contains(&f.server) {
                self.xs.tell(f.server, ToX::Dismiss);
                told.push(f.server);
            }
        }
        self.grab = Grab::Hold;
        match on {
            Target::Panel(id) => self.panel_event(id, Ev::Down { button: b, count }),
            Target::Surface(s, ..) => {
                let root = self.root(&s);
                if let Some(w) = self.window_of(&root) {
                    if self.front != Some(w) {
                        self.focus(w);
                    }
                    self.ping(w);
                }
                self.send_button(&s, code, true);
            }
            Target::Frame(id, part) => {
                self.focus(id);
                match part {
                    Part::Title if b == Button::Left && count == 2 => {
                        let max = self.win(id).unwrap().place == Place::Max;
                        self.place(id, if max { Place::Normal } else { Place::Max });
                    }
                    Part::Title if b == Button::Left => self.start_move(id),
                    Part::Edge(x, y) if b == Button::Left => self.start_resize(id, (x, y)),
                    _ => {}
                }
            }
            Target::Nothing if b == Button::Right => {
                self.act(Do::Menu(here, crate::panels::MenuFor::Desktop));
            }
            Target::Nothing => {}
        }
    }

    fn frame_click(&mut self, id: u32, part: Part) {
        let still = self.target_at(self.px as i32, self.py as i32) == Target::Frame(id, part);
        let Some(w) = self.win(id).filter(|_| still) else { return };
        match part {
            Part::Close => self.close(id),
            Part::Max => {
                let p = if w.place == Place::Max { Place::Normal } else { Place::Max };
                self.place(id, p);
            }
            Part::Min => self.minimize(id),
            Part::Inert => {
                // whatever keeps it from answering is explained there
                let paused = self.run_state(w) == RunState::Paused;
                let run = w.run_id.clone();
                match run {
                    Some(r) if paused => self.tell(ToSteward::Do(Act::Resume(r))),
                    _ if w.silent.is_some() || self.run_state(w) == RunState::Held => self.open_panel(PanelId::Why, true),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Ask the program to close it.
    fn ask_to_close(&self, w: &Win) {
        match &w.kind {
            Kind::Wayland(_, top) => top.close(),
            Kind::X11(s, x) => self.xs.tell(*s, ToX::Close(*x)),
        }
    }

    pub fn close(&mut self, id: u32) {
        let Some(w) = self.win(id) else { return };
        if self.awake(w) {
            self.ask_to_close(w);
            self.ping(id);
        } else if self.run_state(w) == RunState::Running {
            self.open_panel(PanelId::Why, true);
        } else if let Some(run) = w.run_id.clone() {
            // it cannot hear us while paused, so wake it first
            self.ask_to_close(w);
            self.tell(ToSteward::Do(Act::Resume(run)));
        }
    }

    fn root(&self, s: &ObjectId) -> ObjectId {
        match self.surfs.get(s).map(|s| &s.role) {
            Some(Role::Sub { parent, .. }) => self.root(parent),
            Some(Role::Popup) => match self.popups.iter().find(|p| p.surf == *s) {
                Some(p) => self.root(&p.parent),
                None => s.clone(),
            },
            _ => s.clone(),
        }
    }

    fn send_button(&mut self, s: &ObjectId, code: u16, down: bool) {
        if !self.listening(s) {
            return;
        }
        let (serial, t) = (self.serial(), self.time());
        let st = if down { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
        for p in self.client_pointers(s) {
            p.button(serial, t, code as u32, st);
            if p.version() >= 5 {
                p.frame();
            }
        }
    }

    fn wheel(&mut self, lines: f32) {
        match self.on.clone() {
            Target::Panel(id) => self.panel_event(id, Ev::Scroll(lines)),
            Target::Surface(s, ..) if self.listening(&s) => {
                let t = self.time();
                for p in self.client_pointers(&s) {
                    if p.version() >= 5 {
                        p.axis_source(wl_pointer::AxisSource::Wheel);
                        if lines.abs() >= 1.0 {
                            p.axis_discrete(wl_pointer::Axis::VerticalScroll, (lines / 3.0).round() as i32);
                        }
                    }
                    p.axis(t, wl_pointer::Axis::VerticalScroll, lines as f64 * 10.0);
                    if p.version() >= 5 {
                        p.frame();
                    }
                }
            }
            _ => {}
        }
    }

    // ---- keyboard ----

    pub fn next_layout(&mut self) {
        let n = self.settings.layouts.len();
        if n < 2 {
            return;
        }
        self.layout = (self.layout + 1) % n;
        self.use_layout();
    }

    pub fn layout_name(&self) -> &str {
        self.settings.layouts.get(self.layout).map_or("us", |l| l)
    }

    fn use_layout(&mut self) {
        let name = self.layout_name().to_string();
        self.kb.set_layout(&name);
        self.keymap = keymap_file(&self.kb);
        for k in &self.keyboards {
            k.keymap(wl_keyboard::KeymapFormat::XkbV1, self.keymap.0.as_fd(), self.keymap.1);
        }
        self.panel_changed(PanelId::Bar);
    }

    fn front_keyboards(&self) -> Vec<wl_keyboard::WlKeyboard> {
        let Some(f) = self.front_surface().filter(|f| self.listening(f)) else { return Vec::new() };
        self.keyboards.iter().filter(|k| k.id().same_client_as(&f)).cloned().collect()
    }

    fn key(&mut self, code: u16, value: i32) {
        let down = value != 0;
        if value != 2 && self.kb.track(code, down) {
            let serial = self.serial();
            let (held, locked) = self.kb.mods.to_mask();
            for k in self.front_keyboards() {
                k.modifiers(serial, held, 0, locked, 0);
            }
        }
        let key = self.kb.layout.key(code);
        if value == 1 {
            self.super_alone = key == Key::Super;
        }
        if value == 0 {
            if key == Key::Super && std::mem::take(&mut self.super_alone) {
                let open = self.panels[&PanelId::Start].open;
                self.open_panel(PanelId::Start, !open);
            }
            if key == Key::Alt {
                self.end_switch(true);
            }
            if self.eaten.remove(&code) {
                return;
            }
        }
        if down && self.shortcut(key, value == 2) {
            self.eaten.insert(code);
            return;
        }
        // panels that are being typed into
        for id in [PanelId::Menu, PanelId::Start, PanelId::Net, PanelId::Devices, PanelId::Sound, PanelId::Screens, PanelId::Why] {
            // one that came by itself takes nothing away from whoever is typing
            let asked = id != PanelId::Screens || self.data.arrange.asked;
            if self.panels[&id].open && asked {
                if down {
                    if key == Key::Escape {
                        self.open_panel(id, false);
                    } else {
                        let k = self.kb.press(code, value == 2);
                        self.panel_event(id, Ev::Key(k));
                    }
                    self.eaten.insert(code);
                    return;
                }
                if id != PanelId::Why {
                    return;
                }
            }
        }
        if value == 2 {
            return; // programs repeat keys themselves
        }
        let (serial, t) = (self.serial(), self.time());
        let st = if down { wl_keyboard::KeyState::Pressed } else { wl_keyboard::KeyState::Released };
        for k in self.front_keyboards() {
            k.key(serial, t, code as u32, st);
        }
        if let (true, Some(f)) = (down, self.front) {
            self.ping(f);
        }
    }

    /// The desktop's own shortcuts. True if this was one.
    fn shortcut(&mut self, key: Key, repeat: bool) -> bool {
        let m = self.kb.mods;
        let plain = Mods { caps: m.caps, ..Default::default() };
        let only = |f: fn(&mut Mods)| {
            let mut x = plain;
            f(&mut x);
            m == x
        };
        if only(|m| m.logo = true) {
            match key {
                Key::Char(' ') => self.next_layout(),
                Key::Char('w') => self.toggle(PanelId::Why),
                Key::Char('n') => self.toggle(PanelId::Net),
                Key::Char('k') => self.toggle(PanelId::Devices),
                Key::Char('p') => self.next_way(),
                Key::Char('e') => self.launch("files", &[]),
                Key::Char('i') => self.launch("settings", &[]),
                Key::Char('r') | Key::Char('s') => self.open_panel(PanelId::Start, true),
                Key::Char('d') => self.show_desktop(),
                Key::Left | Key::Right | Key::Up | Key::Down => {
                    if let Some(f) = self.front {
                        let now = self.win(f).unwrap().place;
                        match (key, now) {
                            (Key::Left, _) => self.place(f, Place::Left),
                            (Key::Right, _) => self.place(f, Place::Right),
                            (Key::Up, _) => self.place(f, Place::Max),
                            (_, Place::Normal) => self.minimize(f),
                            _ => self.place(f, Place::Normal),
                        }
                    }
                }
                _ => return false,
            }
            return true;
        }
        if only(|m| (m.logo, m.shift) = (true, true)) && matches!(key, Key::Left | Key::Right) {
            if let Some(f) = self.front {
                self.send_over(f, if key == Key::Left { -1 } else { 1 });
            }
            return true;
        }
        if key == Key::Tab && (only(|m| m.alt = true) || (m.alt && m.shift && !m.ctrl)) {
            self.step_switch(if m.shift { -1 } else { 1 });
            return true;
        }
        if self.switch.is_some() && key == Key::Escape {
            self.end_switch(false);
            return true;
        }
        if only(|m| m.alt = true) && key == Key::F(4) && !repeat {
            if let Some(f) = self.front {
                self.close(f);
            }
            return true;
        }
        if m.ctrl && m.shift && !m.alt && key == Key::Escape {
            self.launch("taskmanager", &[]);
            return true;
        }
        if m.ctrl && m.alt && key == Key::Delete {
            self.toggle(PanelId::Why);
            return true;
        }
        match key {
            Key::Print if !repeat => {
                let l = clock::local(&self.settings.zone, clock::now());
                let name = format!("Screenshot {}-{:02}-{:02} {:02}.{:02}.{:02}.png", l.year, l.month, l.day, l.hour, l.minute, l.second);
                self.shots.push(home().join("Pictures").join(name).to_string_lossy().into_owned());
                true
            }
            Key::Other(224) | Key::Other(225) => {
                if let Some(b) = self.state.brightness {
                    let b = (b + if key == Key::Other(225) { 0.1 } else { -0.1 }).clamp(0.05, 1.0);
                    self.state.brightness = Some(b);
                    self.tell(ToSteward::Brightness(b));
                }
                true
            }
            // the key with the aerial on laptops
            Key::Other(238) | Key::Other(247) if !repeat => {
                let on = self.state.wifi.radio == candor_core::net::Radio::Off;
                self.tell(ToSteward::Wifi(candor_core::net::WifiAsk::Switch(on)));
                self.open_panel(PanelId::Net, true);
                true
            }
            Key::Other(237) if !repeat => {
                let on = self.state.bluetooth.radio == candor_core::bluetooth::Radio::Off;
                self.tell(ToSteward::Bluetooth(candor_core::bluetooth::Ask::Switch(on)));
                self.open_panel(PanelId::Devices, true);
                true
            }
            Key::Other(113) if !repeat => self.loud(Ask::ToggleMute),
            Key::Other(114) => self.loud(Ask::Nudge(-5)),
            Key::Other(115) => self.loud(Ask::Nudge(5)),
            Key::Other(c @ 163..=166) if !repeat => {
                use candor_core::sound::Key as Music;
                self.tell(ToSteward::Music([Music::Next, Music::PlayPause, Music::Previous, Music::Stop][c as usize - 163]));
                false // programs may know what to do with it, too
            }
            // Headphones say which of the two they mean, and some pause by
            // themselves when they are taken off.
            Key::Other(c @ (200 | 201 | 207)) if !repeat => {
                use candor_core::sound::Key as Music;
                self.tell(ToSteward::Music(if c == 201 { Music::Pause } else { Music::Play }));
                false
            }
            // the crossed-out microphone on laptops
            Key::Other(248) | Key::Other(190) if !repeat => self.loud(Ask::ToggleMicMute),
            Key::Other(116) if !repeat => {
                self.data.power = true;
                self.open_panel(PanelId::Start, true);
                true
            }
            _ => false,
        }
    }

    /// Change the volume, and show it for a moment. Always true, so that a
    /// key that did it goes no further.
    pub fn loud(&mut self, a: Ask) -> bool {
        self.data.flash = Some((Instant::now(), a == Ask::ToggleMicMute));
        self.ask_sound(a);
        // the panel shows it as well
        self.open_panel(PanelId::Flash, !self.panels[&PanelId::Sound].open);
        true
    }

    fn ask_sound(&mut self, a: Ask) {
        self.state.sound.expect(&a);
        self.tell(ToSteward::Sound(a));
        self.sound_changed();
    }

    fn sound_changed(&mut self) {
        for id in [PanelId::Bar, PanelId::Sound, PanelId::Flash] {
            self.panel_changed(id);
        }
    }

    /// The volume is only shown for a moment.
    pub fn age_flash(&mut self) {
        if self.data.flash.is_some_and(|f| f.0.elapsed() > Duration::from_millis(1400)) {
            self.data.flash = None;
            self.open_panel(PanelId::Flash, false);
        }
    }

    fn show_desktop(&mut self) {
        let shown: Vec<u32> = self.wins.iter().filter(|w| w.shown()).map(|w| w.id).collect();
        if shown.is_empty() {
            for id in std::mem::take(&mut self.data.hidden) {
                if self.win(id).is_some() {
                    self.focus(id);
                }
            }
        } else {
            for id in &shown {
                self.win_mut(*id).minimized = true;
            }
            self.data.hidden = shown;
            self.set_front(None);
            self.hurt_all();
            self.panel_changed(PanelId::Bar);
            self.repoint();
            self.tell_focus();
        }
    }

    fn step_switch(&mut self, by: i32) {
        let (list, at) = self.switch.take().unwrap_or_else(|| {
            let mut v: Vec<&Win> = self.wins.iter().filter(|w| w.mapped).collect();
            v.sort_by_key(|w| std::cmp::Reverse(w.used));
            (v.iter().map(|w| w.id).collect(), 0)
        });
        if list.is_empty() {
            return;
        }
        let n = list.len() as i32;
        self.switch = Some((list, (at as i32 + by).rem_euclid(n) as usize));
        self.hurt_all();
    }

    fn end_switch(&mut self, take: bool) {
        if let Some((list, at)) = self.switch.take() {
            self.hurt_all();
            if let Some(id) = list.get(at).filter(|_| take) {
                self.focus(*id);
            }
        }
    }

    pub fn input(&mut self, i: Input) {
        match i {
            Input::Move(by, raw) => self.pushed(by, raw, (self.px + by.0, self.py + by.1)),
            Input::MoveTo(x, y) => {
                let to = ((x * self.w as f32).round(), (y * self.h as f32).round());
                let from = self.last_at.replace(to).unwrap_or(to);
                let by = (to.0 - from.0, to.1 - from.1);
                self.pushed(by, by, to);
            }
            Input::Button(b, d) => self.button(b, d),
            Input::Scroll(l) => self.wheel(l),
            Input::Key(c, v) => self.key(c, v),
            Input::Lid(shut) => {
                if self.lid(shut) {
                    self.sleep();
                }
            }
        }
    }

    // ---- the rest of the system ----

    /// If this PC can.
    pub fn sleep(&mut self) {
        if can_sleep() {
            self.tell(ToSteward::Sleep);
        }
    }

    pub fn launch(&mut self, app: &str, args: &[String]) {
        // some apps are one of a kind: show the one there is
        if ["settings", "taskmanager", "install", "browser"].contains(&app) && args.is_empty() {
            if let Some(w) = self.wins.iter().find(|w| w.app_id == app && w.mapped) {
                return self.focus(w.id);
            }
        }
        if self.steward.is_some() {
            self.tell(ToSteward::Do(Act::Open { app: app.into(), args: args.to_vec() }));
        } else if let Ok(exe) = std::env::current_exe() {
            // no steward: a plain child will do
            let _ = std::process::Command::new(exe).arg(app).args(args).spawn();
        }
    }

    pub fn reach_steward(&mut self) {
        if self.steward.as_ref().is_some_and(|s| !s.closed) || self.tried.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.tried = Instant::now();
        self.steward = Link::connect().ok();
        self.tell(ToSteward::IAmTheDesktop);
        if !self.scr.now.is_empty() {
            self.tell(ToSteward::Screens(self.scr.now.clone()));
        }
        self.told = None;
        self.tell_focus();
    }

    pub fn hear(&mut self, m: FromSteward) {
        match m {
            FromSteward::State(s) => {
                let runs = |s: &State| s.apps.iter().map(|a| (a.id.clone(), a.run)).collect::<Vec<_>>();
                if runs(&self.state) != runs(&s) {
                    let ids: Vec<u32> = self.wins.iter().map(|w| w.id).collect();
                    for id in ids {
                        self.hurt_window(id);
                    }
                }
                let asking = |s: &State| crate::sounds::waiting(&s.sound).map(|l| l.key.clone()).collect::<Vec<_>>();
                let question = asking(&self.state) != asking(&s);
                let trying = self.state.trying != s.trying;
                let others = self.state.apps.len() != s.apps.len();
                self.data.net.news(&self.state.wifi, &s.wifi);
                let asked = self.data.devices.news(&self.state.bluetooth, &s.bluetooth);
                self.state = *s;
                self.panel_changed(PanelId::Bar);
                self.panel_changed(PanelId::Net);
                self.panel_changed(PanelId::Devices);
                if asked && !self.panels[&PanelId::Devices].open {
                    self.open_panel(PanelId::Devices, true);
                }
                self.panel_changed(PanelId::Why);
                self.sound_changed();
                if question {
                    self.show_toasts();
                }
                if trying {
                    self.read_desktop_folder(); // "Install Candor" comes or goes
                }
                if others && candor_core::windows::here() {
                    self.read_installed(); // it may have been an installer
                }
                self.repoint();
            }
            FromSteward::Note(n) => self.toast(n),
            FromSteward::ShowWindow(app) => {
                let its = |w: &&Win| w.mapped && w.run_id.as_deref() == Some(app.as_str());
                if let Some(id) = self.wins.iter().rev().find(its).map(|w| w.id) {
                    self.focus(id);
                }
            }
            FromSteward::ShowScreens => self.open_panel(PanelId::Screens, true),
            FromSteward::ShowNetworks => {
                self.open_panel(PanelId::Why, false);
                self.open_panel(PanelId::Net, true);
            }
            FromSteward::ShowBluetooth => {
                self.open_panel(PanelId::Why, false);
                self.open_panel(PanelId::Devices, true);
            }
            FromSteward::ShowSound => {
                self.open_panel(PanelId::Why, false);
                self.open_panel(PanelId::Sound, true);
            }
            FromSteward::Meters(m) => {
                if m != self.data.sound.meters {
                    self.data.sound.meters = m;
                    self.panel_changed(PanelId::Sound);
                }
            }
            FromSteward::History(h) => {
                self.data.history = h;
                self.panel_changed(PanelId::Why);
            }
            FromSteward::CloseWindows(app) => {
                for w in self.wins.iter().filter(|w| w.run_id.as_deref() == Some(&app)) {
                    self.ask_to_close(w);
                }
            }
            _ => {}
        }
    }

    pub fn new_settings(&mut self) {
        let s = Settings::load();
        if s == self.settings {
            return;
        }
        let layouts = s.layouts != self.settings.layouts;
        let paper = s.wallpaper != self.settings.wallpaper;
        self.settings = s;
        self.th = theme(self.settings.dark);
        if layouts {
            self.layout = 0;
            self.use_layout();
        }
        if paper {
            self.data.new_wallpaper = true;
        }
        for p in self.panels.values_mut() {
            p.dirty = true;
        }
        self.hurt_all();
    }

    pub fn act(&mut self, d: Do) {
        match d {
            Do::Toggle(id) => self.toggle(id),
            Do::Hide(id) => self.open_panel(id, false),
            Do::Launch(app, args) => {
                self.open_panel(PanelId::Start, false);
                self.launch(&app, &args);
            }
            Do::Window(id) => {
                if self.front == Some(id) {
                    self.minimize(id);
                } else {
                    self.focus(id);
                }
            }
            Do::Focus(id) => self.focus(id),
            Do::CloseWindow(id) => self.close(id),
            Do::Tell(ToSteward::Sound(a) | ToSteward::Do(Act::Sound(a))) => self.ask_sound(a),
            Do::Tell(m) => self.tell(m),
            Do::Loud(a) => drop(self.loud(a)),
            Do::NextLayout => self.next_layout(),
            Do::Dismiss(i) => self.dismiss(i),
            Do::Menu(at, what) => {
                self.data.menu = Some((at, what));
                self.open_panel(PanelId::Menu, true);
            }
            Do::Screens(w) => self.wish(w),
            Do::Forget(entry) => {
                if let Err(e) = std::fs::remove_file(&entry) {
                    eprintln!("desktop: {} stays: {e}", entry.display());
                }
            }
        }
    }

    pub fn toggle(&mut self, id: PanelId) {
        let open = self.panels[&id].open;
        self.open_panel(id, !open);
    }
}

/// Sleep is only offered where the picture comes back afterwards. That takes a
/// real driver for the graphics; the firmware's own screen is lost for good.
pub fn can_sleep() -> bool {
    static ABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ABLE.get_or_init(|| {
        let driver = std::fs::read_link("/sys/class/drm/card0/device/driver").unwrap_or_default();
        std::fs::read_to_string("/sys/power/state").is_ok_and(|s| s.split_whitespace().any(|w| w == "mem"))
            && !driver.as_os_str().is_empty()
            && !driver.ends_with("simple-framebuffer")
    })
}

/// Where to put a window of this size that belongs to the one at `p`.
pub fn above(p: Rect, room: Rect, (w, h): (i32, i32)) -> Rect {
    let (w, h) = (w.min(room.w), h.min(room.h));
    let c = p.centered(w, h);
    rect(c.x.clamp(room.x, room.right() - w), c.y.clamp(room.y, room.bottom() - h), w, h)
}

/// Is (as good as) nothing of this window to be seen behind the others?
/// Looking at a grid of points is close enough, and works for any overlap.
fn covered(r: &Rect, above: &[Rect]) -> bool {
    !above.is_empty()
        && (0..=12).all(|i| {
            (0..=8).all(|j| {
                let (x, y) = (r.x + 4 + (r.w - 9) * i / 12, r.y + 4 + (r.h - 9) * j / 8);
                above.iter().any(|a| a.contains(x, y))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_windows_are_told_from_visible_ones() {
        let w = rect(100, 100, 400, 300);
        assert!(!covered(&w, &[]));
        assert!(covered(&w, &[rect(0, 0, 1366, 720)]));
        assert!(covered(&w, &[rect(0, 0, 300, 720), rect(300, 0, 400, 720)]));
        assert!(!covered(&w, &[rect(0, 0, 300, 720), rect(340, 0, 400, 720)]));
        assert!(!covered(&w, &[rect(140, 100, 400, 300)]));
    }
}
