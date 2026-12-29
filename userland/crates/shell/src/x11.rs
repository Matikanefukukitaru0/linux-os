//! Programs that speak X11, on the desktop.
//!
//! Their windows are like all others here. What is different is who to talk to
//! about them: the manager of the program's own X server (`xwm`). What it
//! learns arrives here, and is settled together with everything else.

use crate::desk::{above, Desktop, Kind, Place, Role, Win, TITLE};
use crate::wl::Source;
use crate::xwm::{self, About, Bell, FromX, Line, Out, ToX, Turn};
use candor_core::x11;
use candor_ui::geom::{rect, Rect};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::RawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;
use wayland_protocols::xwayland::shell::v1::server::{xwayland_shell_v1 as shell, xwayland_surface_v1 as surface};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason, ObjectId};
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};

/// A window that its program places itself, and that never has the keyboard.
pub struct Float {
    pub server: u32,
    pub surf: ObjectId,
    pub at: Rect,
}

/// A window in an X server that is to be seen here.
struct Guest {
    about: About,
    /// Where it is if it places itself.
    float: Option<Rect>,
    r: Rect,
    back_to: Rect,
    place: Place,
    /// It never said that it wants the whole screen, but took it.
    just_large: bool,
    win: Option<u32>,
}

struct Server {
    line: Line<ToX>,
    client: ClientId,
    run_id: Option<String>,
    guests: HashMap<u32, Guest>,
    /// Which surface shows which window. Both ends tell us, by a number.
    pairs: HashMap<u64, (Option<u32>, Option<ObjectId>)>,
    shows: HashMap<u32, ObjectId>,
}

pub struct Servers {
    list: HashMap<u32, Server>,
    next: u32,
    news: Receiver<(u32, FromX)>,
    line: Line<(u32, FromX)>,
    room: (i32, i32, Rect),
}

impl Servers {
    pub fn new() -> Servers {
        let (tx, news) = channel();
        Servers { list: HashMap::new(), next: 1, news, line: Line(tx, Bell::new()), room: (0, 0, rect(0, 0, 0, 0)) }
    }

    pub fn fd(&self) -> RawFd {
        self.line.1.fd()
    }

    pub fn tell(&self, server: u32, m: ToX) {
        if let Some(s) = self.list.get(&server) {
            s.line.send(m);
        }
    }

    /// The screens have changed: `r` is what windows can have of the main one.
    pub fn room(&mut self, w: i32, h: i32, r: Rect) {
        self.room = (w, h, r);
        self.list.values().for_each(|s| s.line.send(ToX::Room(w, h, r)));
    }

    pub fn has(&self, server: u32) -> bool {
        self.list.contains_key(&server)
    }

    /// Let X servers in from now on. `chip`: whether they may use the graphics chip.
    pub fn open_door(&self, chip: bool) {
        let door = x11::door();
        let _ = std::fs::remove_file(&door);
        let l = match UnixListener::bind(&door) {
            Ok(l) => l,
            Err(e) => return eprintln!("desktop: no X11 programs, as {} cannot be: {e}", door.display()),
        };
        let line = self.line.clone();
        let _ = std::thread::Builder::new().name("door".into()).stack_size(64 << 10).spawn(move || {
            let mut half: HashMap<i32, UnixStream> = HashMap::new();
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                let mut what = [0];
                if s.read_exact(&mut what).is_err() {
                    continue;
                }
                let _ = s.set_read_timeout(None);
                let pid = peer(&s);
                if what[0] == x11::WINDOWS {
                    half.clear(); // the other half follows at once, or never
                    half.insert(pid, s);
                } else if let Some(mut windows) = half.remove(&pid).filter(|_| what[0] == x11::PICTURES) {
                    let _ = windows.write_all(&[chip as u8]);
                    line.send((0, FromX::New(windows, s, pid)));
                }
            }
        });
    }
}

fn peer(s: &UnixStream) -> i32 {
    use std::os::fd::AsRawFd;
    let mut c = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut n = size_of::<libc::ucred>() as u32;
    unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut c).cast(), &mut n) };
    c.pid
}

/// What tells an X server from other programs.
pub struct XServer;
impl ClientData for XServer {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

impl GlobalDispatch<shell::XwaylandShellV1, ()> for Desktop {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, r: New<shell::XwaylandShellV1>, _: &(), di: &mut DataInit<'_, Self>) {
        di.init(r, ());
    }
    fn can_view(c: Client, _: &()) -> bool {
        c.get_data::<XServer>().is_some()
    }
}

impl Dispatch<shell::XwaylandShellV1, ()> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &shell::XwaylandShellV1, req: shell::Request, _: &(), _: &DisplayHandle, di: &mut DataInit<'_, Self>) {
        if let shell::Request::GetXwaylandSurface { id, surface } = req {
            di.init(id, surface.id());
        }
    }
}

impl Dispatch<surface::XwaylandSurfaceV1, ObjectId> for Desktop {
    fn request(s: &mut Self, c: &Client, _: &surface::XwaylandSurfaceV1, req: surface::Request, d: &ObjectId, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let surface::Request::SetSerial { serial_lo, serial_hi } = req {
            let Some((n, x)) = s.xs.list.iter_mut().find(|x| x.1.client == c.id()) else { return };
            let serial = serial_lo as u64 | (serial_hi as u64) << 32;
            x.pairs.entry(serial).or_default().1 = Some(d.clone());
            let n = *n;
            s.pair(n, serial);
        }
    }
}

impl Desktop {
    pub fn hear_x(&mut self) {
        self.xs.line.1.hush();
        while let Ok((n, m)) = self.xs.news.try_recv() {
            self.x_news(n, m);
        }
    }

    fn guest(&mut self, server: u32, x: u32) -> Option<&mut Guest> {
        self.xs.list.get_mut(&server)?.guests.get_mut(&x)
    }

    fn x_news(&mut self, n: u32, m: FromX) {
        if let FromX::New(windows, pictures, pid) = m {
            return self.new_server(windows, pictures, pid);
        }
        if !self.xs.has(n) {
            return;
        }
        match m {
            FromX::Ask(x, about) => {
                let large = !about.framed && self.fills(&about.r);
                let normal = self.first_spot(n, &about);
                let place = about.place.unwrap_or(if large { Place::Full } else { Place::Normal });
                let g = Guest { float: None, r: normal, back_to: normal, place: Place::Normal, just_large: large && about.place.is_none(), win: None, about: *about };
                self.xs.list.get_mut(&n).unwrap().guests.insert(x, g);
                self.put_guest(n, x, place);
                let r = self.guest(n, x).unwrap().r;
                self.xs.tell(n, ToX::Show(x, r));
                self.show_guest(n, x);
            }
            FromX::About(x, about) => {
                let Some(g) = self.guest(n, x) else { return };
                g.about = *about.clone();
                if let Some(id) = g.win {
                    self.know(n, id, &about);
                    self.hurt_window(id);
                }
            }
            FromX::Float(x, r) => {
                let g = self.xs.list.get_mut(&n).unwrap().guests.entry(x).or_insert(Guest {
                    about: About::default(), float: None, r, back_to: r, place: Place::Normal, just_large: false, win: None,
                });
                g.float = Some(r);
                let surf = self.xs.list[&n].shows.get(&x).cloned();
                if let Some(i) = surf.as_ref().and_then(|s| self.floats.iter().position(|f| f.surf == *s)) {
                    let surf = surf.unwrap();
                    self.damage_surface(&surf);
                    self.floats[i].at = r;
                    self.damage_surface(&surf);
                    self.repoint();
                } else {
                    self.show_guest(n, x);
                }
            }
            FromX::Pair(x, serial) => {
                self.xs.list.get_mut(&n).unwrap().pairs.entry(serial).or_default().0 = Some(x);
                self.pair(n, serial);
            }
            FromX::Gone(x) => {
                let s = self.xs.list.get_mut(&n).unwrap();
                let (g, surf) = (s.guests.remove(&x), s.shows.remove(&x));
                if let Some(id) = g.and_then(|g| g.win) {
                    self.remove_window(id);
                }
                if let Some(s) = surf {
                    self.damage_surface(&s);
                    self.floats.retain(|f| f.surf != s);
                    self.repoint();
                }
            }
            FromX::Wants(x, r, moved, sized) => self.wants(n, x, r, moved, sized),
            FromX::Full(x, t) => self.turn(n, x, Place::Full, t),
            FromX::Max(x, t) => self.turn(n, x, Place::Max, t),
            FromX::Minimize(x) => self.with_window(n, x, Desktop::minimize),
            FromX::Close(x) => self.with_window(n, x, Desktop::close),
            FromX::Move(x) => self.with_window(n, x, Desktop::start_move),
            FromX::Resize(x, edge) => self.with_window(n, x, |d, id| d.start_resize(id, edge)),
            FromX::Front(x) => self.with_window(n, x, |d, id| {
                // among its own windows a program may choose, but not among all
                let front = d.front.and_then(|f| d.win(f));
                if front.is_none_or(|f| matches!(f.kind, Kind::X11(s, _) if s == n)) && d.front != Some(id) {
                    d.focus(id);
                }
            }),
            FromX::Here(serial) => self.pong(serial),
            FromX::Copied(kinds) if kinds.is_empty() => {}
            FromX::Copied(kinds) => self.set_clip(Source::X11(n), kinds),
            FromX::Paste(kind, to) => {
                let front = self.front.and_then(|f| self.win(f)).is_some_and(|w| matches!(w.kind, Kind::X11(s, _) if s == n));
                if let Some(c) = self.clip.clone().filter(|_| front) {
                    self.give_clip(&c, kind, to);
                }
            }
            FromX::Over => {
                // its surfaces, and so its windows, go when its connection does
                self.xs.list.remove(&n);
            }
            FromX::New(..) => {}
        }
    }

    fn new_server(&mut self, windows: UnixStream, pictures: UnixStream, pid: i32) {
        let Ok(client) = self.dh.insert_client(pictures, Arc::new(XServer)) else { return };
        let n = self.xs.next;
        self.xs.next += 1;
        let (tx, rx) = channel();
        let line = Line(tx, Bell::new());
        let (out, arrow, l) = (Out(n, self.xs.line.clone()), self.shapes.arrow(), line.clone());
        let t = std::thread::Builder::new().name("x11".into()).stack_size(512 << 10);
        if let Err(e) = t.spawn(move || xwm::manage(windows, arrow, rx, l, out)) {
            return eprintln!("desktop: an X server gets no manager: {e}");
        }
        let s = Server { line, client: client.id(), run_id: crate::desk::run_id(pid), guests: HashMap::new(), pairs: HashMap::new(), shows: HashMap::new() };
        let (w, h, r) = self.xs.room;
        s.line.send(ToX::Room(w, h, r));
        self.xs.list.insert(n, s);
    }

    fn with_window(&mut self, n: u32, x: u32, f: impl FnOnce(&mut Desktop, u32)) {
        if let Some(id) = self.guest(n, x).and_then(|g| g.win) {
            f(self, id);
        }
    }

    /// Where a new window goes, not counting its frame.
    fn first_spot(&self, n: u32, a: &About) -> Rect {
        let parent = self.xs.list[&n].guests.get(&a.parent).and_then(|g| g.win);
        let parent = parent.and_then(|p| self.win(p)).filter(|p| p.shown());
        let on = match parent {
            Some(p) => self.screen_of(&p.frame()),
            None if a.meant => self.screen_of(&a.r),
            None => self.here(),
        };
        let (room, t) = (self.room_of(on), if a.framed { TITLE } else { 0 });
        let fixed = a.max.0 > 0 && a.max == a.min;
        let (w, h) = if fixed { (a.r.w, a.r.h) } else { (a.r.w.min(room.w), a.r.h.min(room.h - t)) };
        // Windows programs leave it to Windows where theirs go, and Wine puts all
        // of those into the corner.
        let corner = self.xs.list[&n].run_id.as_deref() == Some(candor_core::windows::ITS_ID) && a.framed && a.r.x < 12 && a.r.y < 40;
        // A question that has to be answered first belongs in front of what it
        // is about. Some programs work that out before they are where they end up.
        if a.meant && !corner && !(a.modal && parent.is_some()) {
            return self.in_room(rect(a.r.x, a.r.y + if a.still { 0 } else { t }, w, h), t);
        }
        let f = match parent {
            Some(p) => above(p.frame(), room, (w, h + t)),
            None if a.framed => self.next_spot(room, w, h + t),
            None => room.centered(w, h), // most likely a splash screen
        };
        rect(f.x, f.y + t, w, h)
    }

    /// Where a program wants its window, unless nobody could get hold of it there.
    fn on_screen(&self, r: Rect, title: i32) -> Rect {
        let room = self.room_of(self.screen_of(&r));
        let all = rect(0, 0, self.w, self.h);
        rect(r.x.clamp((60 - r.w).min(0), all.w - 60), r.y.clamp(room.y + title, room.bottom() - 20), r.w, r.h)
    }

    /// The same for a window that nobody has seen yet: all of it, if it fits.
    fn in_room(&self, r: Rect, title: i32) -> Rect {
        let room = self.room_of(self.screen_of(&r));
        rect(r.x.min(room.right() - r.w).max(room.x), r.y.min(room.bottom() - r.h).max(room.y + title), r.w, r.h)
    }

    /// Does it take all of a screen?
    fn fills(&self, r: &Rect) -> bool {
        let s = self.screens[self.screen_of(r)].r;
        r.w >= s.w && r.h >= s.h
    }

    /// Settle how a window is placed that has no place on the desktop yet.
    fn put_guest(&mut self, n: u32, x: u32, p: Place) {
        let Some(on) = self.guest(n, x).map(|g| g.back_to).map(|r| self.screen_of(&r)) else { return };
        let (room, full) = (self.room_of(on), self.screens[on].r);
        let Some(g) = self.guest(n, x) else { return };
        let t = if g.about.framed { TITLE } else { 0 };
        g.place = p;
        g.r = match p {
            Place::Full => full,
            Place::Max => rect(room.x, room.y + t, room.w, room.h - t),
            _ => g.back_to,
        };
    }

    fn pair(&mut self, n: u32, serial: u64) {
        let Some(s) = self.xs.list.get_mut(&n) else { return };
        if let Some((Some(x), Some(surf))) = s.pairs.get(&serial).cloned() {
            s.pairs.remove(&serial);
            s.shows.insert(x, surf);
            self.show_guest(n, x);
        }
    }

    /// Once it is known what a window is and which surface shows it, it is
    /// put on the desktop.
    fn show_guest(&mut self, n: u32, x: u32) {
        let Some(s) = self.xs.list.get(&n) else { return };
        let (Some(surf), Some(g)) = (s.shows.get(&x).cloned(), s.guests.get(&x)) else { return };
        if g.win.is_some() || self.floats.iter().any(|f| f.surf == surf) || !self.surfs.contains_key(&surf) {
            return;
        }
        // some old games are but one large "menu"
        let whole = g.float.is_some_and(|r| self.screens.iter().any(|s| r.covers(&s.r)));
        if let Some(at) = g.float.filter(|_| !whole) {
            self.surfs.get_mut(&surf).unwrap().role = Role::Float;
            self.floats.push(Float { server: n, surf: surf.clone(), at });
            self.damage_surface(&surf);
            return self.repoint();
        }
        // All Windows programs share one server, so there it is the window that
        // says whose it is. It is Wine that writes this, not the program.
        let run_id = if s.run_id.as_deref() == Some(candor_core::windows::ITS_ID) { crate::desk::run_id(g.about.pid).or(s.run_id.clone()) } else { s.run_id.clone() };
        let mut w = Win::new(Kind::X11(n, x), surf.clone(), run_id);
        w.app_id = "program".into();
        (w.r, w.back_to, w.place, w.minimized) = if whole { (g.float.unwrap(), g.r, Place::Full, false) } else { (g.r, g.back_to, g.place, g.about.minimized) };
        w.asked = (w.r.w, w.r.h);
        let about = g.about.clone();
        let id = self.add_window(w);
        self.guest(n, x).unwrap().win = Some(id);
        self.know(n, id, &about);
        if !self.surfs[&surf].px.is_empty() {
            self.map_window(id);
        }
    }

    fn know(&mut self, n: u32, id: u32, a: &About) {
        let parent = self.xs.list[&n].guests.get(&a.parent).and_then(|g| g.win);
        let w = self.win_mut(id);
        w.title.clone_from(&a.title);
        (w.framed, w.min, w.max, w.step, w.base) = (a.framed, a.min, a.max, a.step, a.base);
        (w.parent, w.modal, w.pings) = (parent, a.modal, a.pings);
        w.aside = a.off_the_bar && parent.is_some();
    }

    fn wants(&mut self, n: u32, x: u32, r: Rect, moved: bool, sized: bool) {
        let Some(g) = self.guest(n, x) else { return };
        let t = if g.about.framed { TITLE } else { 0 };
        let fixed = g.about.max.0 > 0 && g.about.max == g.about.min;
        let r = rect(r.x, if moved && !g.about.still { r.y + t } else { r.y }, r.w, r.h);
        let win = g.win;
        let (now, place) = (g.r, g.place);
        let (now, place) = win.and_then(|w| self.win(w)).map_or((now, place), |w| (w.r, w.place));
        // Who only moves keeps the size, also one that is still on its way there.
        let asked = win.and_then(|w| self.win(w)).map_or((now.w, now.h), |w| w.asked);
        let r = if sized { r } else { rect(r.x, r.y, asked.0, asked.1) };
        let large = t == 0 && self.fills(&r);
        let room = self.room_of(self.screen_of(&if moved { r } else { now }));
        let leaves = place == Place::Full && sized && !large && self.guest(n, x).unwrap().just_large;
        if place != Place::Normal && !leaves || r.w < 1 || r.h < 1 {
            return self.xs.tell(n, ToX::Place(x, now)); // it stays as it is
        }
        let to = if large { Place::Full } else { Place::Normal };
        // No window reaches under the taskbar by itself, and what was all to
        // be seen still is after it has grown.
        let r = if t > 0 && !fixed { rect(r.x, r.y, r.w.min(room.w), r.h.min(room.h - t)) } else { r };
        let x_now = if now.right() <= room.right() { now.x.min(room.right() - r.w).max(now.x.min(room.x)) } else { now.x };
        let y_now = if now.bottom() <= room.bottom() { now.y.min(room.bottom() - r.h).max(now.y.min(room.y + t)) } else { now.y };
        let spot = match win {
            _ if !moved => rect(x_now, y_now, r.w, r.h),
            Some(_) => self.on_screen(r, t),
            None => self.in_room(r, t),
        };
        let g = self.guest(n, x).unwrap();
        g.just_large = large;
        g.back_to = spot;
        let Some(id) = win else {
            self.put_guest(n, x, to);
            let r = self.guest(n, x).unwrap().r;
            return self.xs.tell(n, ToX::Place(x, r));
        };
        if to != place {
            self.win_mut(id).back_to = spot;
            return self.place(id, to);
        }
        self.hurt_window(id);
        let w = self.win_mut(id);
        // its size changes when it has drawn itself at the new one
        (w.r.x, w.r.y, w.asked) = (spot.x, spot.y, (spot.w, spot.h));
        self.hurt_window(id);
        self.configure(id);
        self.repoint();
    }

    fn turn(&mut self, n: u32, x: u32, p: Place, t: Turn) {
        let Some(g) = self.guest(n, x) else { return };
        g.just_large = false;
        let (win, now) = (g.win, g.place);
        let now = win.and_then(|w| self.win(w)).map_or(now, |w| w.place);
        let on = t == Turn::On || t == Turn::Over && now != p;
        if on == (now == p) {
            return;
        }
        match win {
            Some(id) if on => self.place(id, p),
            Some(id) => self.unplace(id),
            None => {
                self.put_guest(n, x, if on { p } else { Place::Normal });
                let r = self.guest(n, x).unwrap().r;
                self.xs.tell(n, ToX::Place(x, r));
            }
        }
    }

    /// A surface is gone, and what it showed with it.
    pub fn forget_shown(&mut self, surf: &ObjectId) {
        self.floats.retain(|f| f.surf != *surf);
        for s in self.xs.list.values_mut() {
            s.pairs.retain(|_, p| p.1.as_ref() != Some(surf));
            if let Some(x) = s.shows.iter().find(|(_, s)| *s == surf).map(|(x, _)| *x) {
                s.shows.remove(&x);
                if let Some(g) = s.guests.get_mut(&x) {
                    g.win = None;
                }
            }
        }
    }
}
