//! The window manager for programs that speak X11.
//!
//! Each of them has an X server to itself, Xwayland, which hands us its windows
//! as pictures like any Wayland program's. But where a window is, who has the
//! keyboard and what a window is called, an X server leaves to a window
//! manager, and that has to ask it all the time. So there is one of these for
//! each server, in a thread of its own: the desktop never waits for any.

use crate::desk::Place;
use crate::xclip::Clips;
use candor_ui::geom::{rect, Rect};
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use x11rb::connection::Connection;
use x11rb::properties::{WmHints, WmHintsState, WmSizeHints};
use x11rb::protocol::composite::{self, Redirect};
use x11rb::protocol::render::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ClientDisconnectFlags};
use x11rb::protocol::xproto::*;
use x11rb::protocol::{xtest, Event};
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

pub type Res<T> = Result<T, Box<dyn Error>>;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        WM_S0, WM_PROTOCOLS, WM_DELETE_WINDOW, WM_TAKE_FOCUS, WM_STATE, WM_CHANGE_STATE,
        WL_SURFACE_SERIAL, UTF8_STRING, _MOTIF_WM_HINTS,
        _NET_SUPPORTED, _NET_SUPPORTING_WM_CHECK, _NET_WM_NAME, _NET_WM_PID, _NET_CLIENT_LIST, _NET_CLIENT_LIST_STACKING,
        _NET_NUMBER_OF_DESKTOPS, _NET_CURRENT_DESKTOP, _NET_DESKTOP_VIEWPORT, _NET_DESKTOP_GEOMETRY, _NET_WORKAREA,
        _NET_ACTIVE_WINDOW, _NET_CLOSE_WINDOW, _NET_MOVERESIZE_WINDOW, _NET_WM_MOVERESIZE, _NET_WM_PING,
        _NET_FRAME_EXTENTS, _NET_REQUEST_FRAME_EXTENTS, _NET_WM_DESKTOP, _NET_WM_ALLOWED_ACTIONS,
        _NET_WM_STATE, _NET_WM_STATE_FULLSCREEN, _NET_WM_STATE_MAXIMIZED_VERT, _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_HIDDEN, _NET_WM_STATE_FOCUSED, _NET_WM_STATE_MODAL, _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_NORMAL, _NET_WM_WINDOW_TYPE_DIALOG, _NET_WM_WINDOW_TYPE_UTILITY,
        _NET_WM_WINDOW_TYPE_TOOLBAR, _NET_WM_WINDOW_TYPE_MENU, _NET_WM_WINDOW_TYPE_SPLASH, _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_WINDOW_TYPE_DESKTOP, _NET_WM_WINDOW_TYPE_DROPDOWN_MENU, _NET_WM_WINDOW_TYPE_POPUP_MENU,
        _NET_WM_WINDOW_TYPE_TOOLTIP, _NET_WM_WINDOW_TYPE_NOTIFICATION, _NET_WM_WINDOW_TYPE_COMBO, _NET_WM_WINDOW_TYPE_DND,
    }
}

/// What the desktop wants to know about a window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub title: String,
    /// Where it would like to be.
    pub r: Rect,
    /// Whether that was thought about, or is only where it happens to be.
    pub meant: bool,
    /// Places are those of the window itself, not of its frame.
    pub still: bool,
    /// Whether it wants a title bar and edges from us.
    pub framed: bool,
    pub min: (i32, i32),
    /// 0: no limit
    pub max: (i32, i32),
    /// Its size only makes sense in steps of so much, from so much on.
    pub step: (i32, i32),
    pub base: (i32, i32),
    /// It belongs to that window, and stays above it.
    pub parent: u32,
    pub modal: bool,
    pub place: Option<Place>,
    pub minimized: bool,
    /// It answers when asked whether it is still there.
    pub pings: bool,
    pub off_the_bar: bool,
    /// The process that says it is its own, or 0.
    pub pid: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    Off,
    On,
    Over,
}

/// How a window is shown, for the program to know.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    pub max: bool,
    pub full: bool,
    pub minimized: bool,
    pub active: bool,
}

/// News from an X server. Windows go by their numbers in it.
#[derive(Debug)]
pub enum FromX {
    /// A new server: the way to manage its windows, the one that its pictures
    /// come by, and which app it belongs to.
    New(UnixStream, UnixStream, i32),
    /// A window would like to be shown.
    Ask(u32, Box<About>),
    /// Something about it is different now.
    About(u32, Box<About>),
    /// A window that places itself, such as a menu: here it is.
    Float(u32, Rect),
    /// This window's pictures are those of the surface with this number.
    Pair(u32, u64),
    Gone(u32),
    /// It would like to be elsewhere (first) or of another size (second).
    Wants(u32, Rect, bool, bool),
    Full(u32, Turn),
    Max(u32, Turn),
    Minimize(u32),
    Front(u32),
    Close(u32),
    Move(u32),
    Resize(u32, (i32, i32)),
    /// The answer to a ping.
    Here(u32),
    /// Something was copied, in these formats.
    Copied(Vec<String>),
    /// What has been copied elsewhere is wanted in this format, over there.
    Paste(String, OwnedFd),
    Over,
}

#[derive(Debug)]
pub enum ToX {
    Show(u32, Rect),
    Place(u32, Rect),
    Shown(u32, Shown),
    Focus(Option<u32>),
    /// The windows from bottom to top.
    Order(Vec<u32>),
    Close(u32),
    Ping(u32, u32),
    /// How large all screens are together, and what windows can have of the main one.
    Room(i32, i32, Rect),
    /// The user clicked somewhere else: any open menu should go.
    Dismiss,
    /// There is something to paste, from another program.
    Offer(Vec<String>),
    /// What was copied here is wanted in this format, over there.
    Give(String, OwnedFd),
    /// What was asked for with `Paste`: which time that was, and all of it.
    Got(u32, Vec<u8>),
}

// ---- a bell between threads ----

pub struct Bell(OwnedFd);

impl Bell {
    pub fn new() -> Arc<Bell> {
        Arc::new(Bell(unsafe { OwnedFd::from_raw_fd(libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK)) }))
    }
    pub fn ring(&self) {
        let one = 1u64;
        unsafe { libc::write(self.0.as_raw_fd(), (&raw const one).cast(), 8) };
    }
    pub fn hush(&self) {
        unsafe { libc::read(self.0.as_raw_fd(), [0u8; 8].as_mut_ptr().cast(), 8) };
    }
    pub fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// Where to send messages so that they are noticed.
pub struct Line<T>(pub Sender<T>, pub Arc<Bell>);

impl<T> Clone for Line<T> {
    fn clone(&self) -> Self {
        Line(self.0.clone(), self.1.clone())
    }
}

impl<T> Line<T> {
    pub fn send(&self, m: T) {
        if self.0.send(m).is_ok() {
            self.1.ring();
        }
    }
}

/// The desktop's end, on behalf of one server.
#[derive(Clone)]
pub struct Out(pub u32, pub Line<(u32, FromX)>);

impl Out {
    pub fn send(&self, m: FromX) {
        self.1.send((self.0, m));
    }
}

/// What the desktop's arrow looks like: pixels, size, and the spot that counts.
pub type Arrow = (Vec<u32>, i32, (i32, i32));

// ---- the thread ----

/// A window as this end knows it.
struct Known {
    r: Rect,
    /// Places itself; none of our business but for drawing it.
    float: bool,
    mapped: bool,
    /// The desktop has been told of it.
    ours: bool,
    about: About,
    /// Whether to give it the keyboard, or only to tell it that it may take it.
    input: bool,
    takes_focus: bool,
    deletes: bool,
    shown: Shown,
}

pub struct Wm {
    pub c: RustConnection,
    pub a: Atoms,
    pub root: Window,
    /// Our own window, never seen: whatever needs a window to be done with.
    pub me: Window,
    pub out: Out,
    pub line: Line<ToX>,
    size: (i32, i32),
    /// All windows that we manage are below this one, all others above it.
    mark: Window,
    wins: HashMap<Window, Known>,
    /// Whose properties have changed.
    stale: HashSet<Window>,
    order: Vec<Window>,
    active: Option<Window>,
    /// Focus changes from before this request are old news.
    focused_at: u64,
    /// Only away while it works.
    clips: Option<Clips>,
}

pub fn manage(stream: UnixStream, arrow: Arrow, rx: Receiver<ToX>, line: Line<ToX>, out: Out) {
    let end = out.clone();
    if let Err(e) = Wm::new(stream, arrow, line, out).and_then(|mut w| w.run(rx)) {
        eprintln!("desktop: an X server is gone: {e}");
    }
    end.send(FromX::Over);
}

impl Wm {
    fn new(stream: UnixStream, arrow: Arrow, line: Line<ToX>, out: Out) -> Res<Wm> {
        let (stream, _) = DefaultStream::from_unix_stream(stream)?;
        let c = RustConnection::connect_to_stream(stream, 0)?;
        let a = Atoms::new(&c)?.reply()?;
        let s = &c.setup().roots[0];
        let (root, size) = (s.root, (s.width_in_pixels as i32, s.height_in_pixels as i32));
        composite::query_version(&c, 0, 4)?.reply()?;
        xfixes::query_version(&c, 6, 0)?.reply()?;
        // the server ends with its last program, whether we are there or not
        xfixes::set_client_disconnect_mode(&c, ClientDisconnectFlags::TERMINATE)?;

        let hears = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE;
        c.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(hears))?.check()?;
        composite::redirect_subwindows(&c, root, Redirect::MANUAL)?;
        let (me, mark) = (c.generate_id()?, c.generate_id()?);
        for w in [me, mark] {
            let how = CreateWindowAux::new().override_redirect(1).event_mask(EventMask::PROPERTY_CHANGE);
            c.create_window(0, w, root, -10, -10, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &how)?;
        }
        let clips = Some(Clips::new(&c, me)?);
        let w = Wm { c, a, root, me, out, line, size, mark, wins: HashMap::new(), stale: HashSet::new(), order: vec![], active: None, focused_at: 0, clips };
        w.introduce()?;
        if let Err(e) = w.set_arrow(arrow) {
            eprintln!("desktop: X11 programs get another arrow: {e}");
        }
        // programs are let in as soon as somebody holds this
        w.c.set_selection_owner(me, w.a.WM_S0, CURRENT_TIME)?;
        w.c.flush()?;
        Ok(w)
    }

    /// Say who we are and what we can do.
    fn introduce(&self) -> Res<()> {
        let (c, a, root) = (&self.c, &self.a, self.root);
        let atoms = |w, p, v: &[u32]| c.change_property32(PropMode::REPLACE, w, p, AtomEnum::ATOM, v);
        let numbers = |w, p, v: &[u32]| c.change_property32(PropMode::REPLACE, w, p, AtomEnum::CARDINAL, v);
        for w in [root, self.me] {
            c.change_property32(PropMode::REPLACE, w, a._NET_SUPPORTING_WM_CHECK, AtomEnum::WINDOW, &[self.me])?;
        }
        c.change_property8(PropMode::REPLACE, self.me, a._NET_WM_NAME, a.UTF8_STRING, b"Candor")?;
        atoms(
            root,
            a._NET_SUPPORTED,
            &[
                a._NET_SUPPORTING_WM_CHECK, a._NET_WM_NAME, a._NET_CLIENT_LIST, a._NET_CLIENT_LIST_STACKING, a._NET_ACTIVE_WINDOW,
                a._NET_CLOSE_WINDOW, a._NET_MOVERESIZE_WINDOW, a._NET_WM_MOVERESIZE, a._NET_WM_PING, a._NET_FRAME_EXTENTS,
                a._NET_REQUEST_FRAME_EXTENTS, a._NET_WORKAREA, a._NET_NUMBER_OF_DESKTOPS, a._NET_CURRENT_DESKTOP,
                a._NET_DESKTOP_GEOMETRY, a._NET_DESKTOP_VIEWPORT, a._NET_WM_DESKTOP, a._NET_WM_ALLOWED_ACTIONS,
                a._NET_WM_STATE, a._NET_WM_STATE_FULLSCREEN, a._NET_WM_STATE_MAXIMIZED_VERT, a._NET_WM_STATE_MAXIMIZED_HORZ,
                a._NET_WM_STATE_HIDDEN, a._NET_WM_STATE_FOCUSED, a._NET_WM_STATE_MODAL, a._NET_WM_STATE_SKIP_TASKBAR,
                a._NET_WM_WINDOW_TYPE, a._NET_WM_WINDOW_TYPE_NORMAL, a._NET_WM_WINDOW_TYPE_DIALOG, a._NET_WM_WINDOW_TYPE_UTILITY,
                a._NET_WM_WINDOW_TYPE_TOOLBAR, a._NET_WM_WINDOW_TYPE_MENU, a._NET_WM_WINDOW_TYPE_SPLASH,
                a._NET_WM_WINDOW_TYPE_DROPDOWN_MENU, a._NET_WM_WINDOW_TYPE_POPUP_MENU, a._NET_WM_WINDOW_TYPE_TOOLTIP,
                a._NET_WM_WINDOW_TYPE_NOTIFICATION, a._NET_WM_WINDOW_TYPE_COMBO, a._NET_WM_WINDOW_TYPE_DND,
            ],
        )?;
        numbers(root, a._NET_NUMBER_OF_DESKTOPS, &[1])?;
        numbers(root, a._NET_CURRENT_DESKTOP, &[0])?;
        numbers(root, a._NET_DESKTOP_VIEWPORT, &[0, 0])?;
        // letters as everywhere else in Candor
        let looks = b"Xft.dpi:\t96\nXft.antialias:\t1\nXft.hinting:\t1\nXft.hintstyle:\thintslight\nXft.rgba:\tnone\n";
        c.change_property8(PropMode::REPLACE, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, looks)?;
        self.tell_list()
    }

    /// The arrow for programs that do not bring one.
    fn set_arrow(&self, (px, size, hot): Arrow) -> Res<()> {
        let c = &self.c;
        let formats = c.render_query_pict_formats()?.reply()?;
        let full = |f: &&render::Pictforminfo| f.depth == 32 && f.direct.alpha_mask == 255 && f.direct.alpha_shift == 24 && f.direct.red_shift == 16;
        let format = formats.formats.iter().find(full).ok_or("it knows no transparency")?.id;
        let (map, gc, pic, cursor) = (c.generate_id()?, c.generate_id()?, c.generate_id()?, c.generate_id()?);
        c.create_pixmap(32, map, self.root, size as u16, size as u16)?;
        c.create_gc(gc, map, &CreateGCAux::new())?;
        let bytes: Vec<u8> = px.iter().flat_map(|p| p.to_le_bytes()).collect();
        c.put_image(ImageFormat::Z_PIXMAP, map, gc, size as u16, size as u16, 0, 0, 0, 32, &bytes)?;
        c.render_create_picture(pic, map, format, &Default::default())?;
        c.render_create_cursor(cursor, pic, hot.0 as u16, hot.1 as u16)?;
        c.change_window_attributes(self.root, &ChangeWindowAttributesAux::new().cursor(cursor))?;
        c.free_cursor(cursor)?;
        c.render_free_picture(pic)?;
        c.free_gc(gc)?;
        c.free_pixmap(map)?;
        Ok(())
    }

    fn run(&mut self, rx: Receiver<ToX>) -> Res<()> {
        let bell = self.line.1.clone();
        loop {
            while let Some((e, n)) = self.c.poll_for_event_with_sequence()? {
                self.event(e, n)?;
            }
            let mut todo = vec![];
            loop {
                match rx.try_recv() {
                    // while a window is dragged, only where it is by now matters
                    Ok(ToX::Place(w, r)) => match todo.last_mut() {
                        Some(ToX::Place(v, s)) if *v == w => *s = r,
                        _ => todo.push(ToX::Place(w, r)),
                    },
                    Ok(m) => todo.push(m),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            for m in todo {
                self.order(m)?;
            }
            for w in std::mem::take(&mut self.stale) {
                self.look_again(w)?;
            }
            self.c.flush()?;
            // answers waited for above may have brought events along
            if let Some((e, n)) = self.c.poll_for_event_with_sequence()? {
                self.event(e, n)?;
                continue;
            }
            let mut fds = [self.c.stream().as_raw_fd(), bell.fd()].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
            unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
            bell.hush();
        }
    }

    // ---- what happens in the server ----

    fn event(&mut self, e: Event, n: u64) -> Res<()> {
        match e {
            Event::CreateNotify(e) if e.window != self.me && e.window != self.mark => {
                let r = rect(e.x as i32, e.y as i32, e.width as i32 + 2 * e.border_width as i32, e.height as i32 + 2 * e.border_width as i32);
                self.wins.insert(e.window, Known { r, float: e.override_redirect, mapped: false, ours: false, about: About::default(), input: true, takes_focus: false, deletes: false, shown: Shown::default() });
            }
            Event::DestroyNotify(e) => self.forget(e.window)?,
            Event::ReparentNotify(e) if e.parent != self.root => self.forget(e.window)?,
            Event::MapRequest(e) => self.ask_to_show(e.window)?,
            Event::MapNotify(e) => {
                let Some(k) = self.wins.get_mut(&e.window) else { return Ok(()) };
                (k.mapped, k.float) = (true, e.override_redirect);
                if k.float {
                    self.out.send(FromX::Float(e.window, k.r));
                }
            }
            Event::UnmapNotify(e) => {
                let Some(k) = self.wins.get_mut(&e.window) else { return Ok(()) };
                if std::mem::take(&mut k.mapped) || k.ours {
                    k.shown = Shown::default();
                    if std::mem::take(&mut k.ours) {
                        self.set_state(e.window, 0)?;
                        self.c.delete_property(e.window, self.a._NET_WM_STATE)?;
                    }
                    self.leave(e.window)?;
                }
            }
            Event::ConfigureNotify(e) => {
                let Some(k) = self.wins.get_mut(&e.window) else { return Ok(()) };
                let r = rect(e.x as i32, e.y as i32, e.width as i32 + 2 * e.border_width as i32, e.height as i32 + 2 * e.border_width as i32);
                let news = k.r != r;
                k.r = r;
                if k.float && k.mapped && news {
                    self.out.send(FromX::Float(e.window, r));
                }
            }
            Event::ConfigureRequest(e) => {
                let has = |m: ConfigWindow| u16::from(e.value_mask) & u16::from(m) != 0;
                if let Some(k) = self.wins.get(&e.window).filter(|k| k.ours) {
                    let moved = has(ConfigWindow::X) || has(ConfigWindow::Y);
                    let sized = has(ConfigWindow::WIDTH) || has(ConfigWindow::HEIGHT);
                    let or = |m, v, was| if has(m) { v } else { was };
                    let r = rect(
                        or(ConfigWindow::X, e.x as i32, k.r.x),
                        or(ConfigWindow::Y, e.y as i32, k.r.y),
                        or(ConfigWindow::WIDTH, e.width as i32, k.r.w),
                        or(ConfigWindow::HEIGHT, e.height as i32, k.r.h),
                    );
                    self.out.send(FromX::Wants(e.window, r, moved, sized));
                } else {
                    // not shown yet, so it may do as it likes
                    self.c.configure_window(e.window, &ConfigureWindowAux::from_configure_request(&e).sibling(None).stack_mode(None))?;
                }
            }
            Event::PropertyNotify(e) if e.window == self.me || !self.wins.contains_key(&e.window) => {
                self.clip(|c, w| c.property(w, &e))?;
            }
            Event::PropertyNotify(e) => {
                self.clip(|c, w| c.property(w, &e))?;
                let a = &self.a;
                let own = [a._NET_WM_STATE, a.WM_STATE, a._NET_FRAME_EXTENTS, a._NET_WM_ALLOWED_ACTIONS, a._NET_WM_DESKTOP];
                if self.wins[&e.window].ours && !own.contains(&e.atom) {
                    self.stale.insert(e.window);
                }
            }
            Event::FocusIn(e) => {
                // a program may hand the keyboard from one of its windows to another
                let by_hand = matches!(e.mode, NotifyMode::NORMAL | NotifyMode::WHILE_GRABBED) && !matches!(e.detail, NotifyDetail::POINTER | NotifyDetail::POINTER_ROOT);
                if by_hand && n > self.focused_at && self.active != Some(e.event) && self.wins.get(&e.event).is_some_and(|k| k.ours) {
                    self.out.send(FromX::Front(e.event));
                }
            }
            Event::ClientMessage(e) => self.message(&e)?,
            Event::SelectionNotify(e) => self.clip(|c, w| c.arrived(w, &e))?,
            Event::SelectionRequest(e) => self.clip(|c, w| c.asked(w, &e))?,
            Event::XfixesSelectionNotify(e) => self.clip(|c, w| c.changed_hands(w, &e))?,
            _ => {}
        }
        Ok(())
    }

    fn clip(&mut self, f: impl FnOnce(&mut Clips, &Wm) -> Res<()>) -> Res<()> {
        let Some(mut c) = self.clips.take() else { return Ok(()) };
        let r = f(&mut c, self);
        self.clips = Some(c);
        // whoever asked may be gone already
        match r {
            Err(e) if e.downcast_ref::<x11rb::errors::ReplyError>().is_some_and(|e| matches!(e, x11rb::errors::ReplyError::X11Error(_))) => Ok(()),
            r => r,
        }
    }

    fn forget(&mut self, w: Window) -> Res<()> {
        if self.wins.remove(&w).is_some_and(|k| k.mapped || k.ours) {
            self.leave(w)?;
        }
        self.stale.remove(&w);
        Ok(())
    }

    /// It is not on screen any more.
    fn leave(&mut self, w: Window) -> Res<()> {
        self.out.send(FromX::Gone(w));
        if self.active == Some(w) {
            self.active = None;
        }
        if self.order.contains(&w) {
            self.order.retain(|o| *o != w);
            self.tell_list()?;
        }
        Ok(())
    }

    fn message(&mut self, e: &ClientMessageEvent) -> Res<()> {
        if e.format != 32 {
            return Ok(());
        }
        let (w, d, a, t) = (e.window, e.data.as_data32(), &self.a, e.type_);
        let send = |m| self.out.send(m);
        if t == a.WL_SURFACE_SERIAL {
            send(FromX::Pair(w, d[0] as u64 | (d[1] as u64) << 32));
        } else if t == a.WM_PROTOCOLS && d[0] == a._NET_WM_PING {
            send(FromX::Here(d[1]));
        } else if t == a._NET_REQUEST_FRAME_EXTENTS {
            let framed = self.look(w).is_none_or(|l| l.0.framed);
            self.set_extents(w, framed)?;
        } else if !self.wins.get(&w).is_some_and(|k| k.ours) {
            // the rest is about windows that are shown
        } else if t == a._NET_WM_STATE {
            let turn = match d[0] {
                0 => Turn::Off,
                1 => Turn::On,
                _ => Turn::Over,
            };
            let about = |x: Atom| d[1] == x || d[2] == x;
            if about(a._NET_WM_STATE_FULLSCREEN) {
                send(FromX::Full(w, turn));
            }
            if about(a._NET_WM_STATE_MAXIMIZED_VERT) || about(a._NET_WM_STATE_MAXIMIZED_HORZ) {
                send(FromX::Max(w, turn));
            }
            let k = self.wins.get_mut(&w).unwrap();
            let old = k.about.clone();
            for (x, on) in [(self.a._NET_WM_STATE_MODAL, &mut k.about.modal), (self.a._NET_WM_STATE_SKIP_TASKBAR, &mut k.about.off_the_bar)] {
                if about(x) {
                    *on = turn == Turn::On || turn == Turn::Over && !*on;
                }
            }
            if k.about != old {
                self.out.send(FromX::About(w, Box::new(k.about.clone())));
                self.write_shown(w)?;
            }
        } else if t == a.WM_CHANGE_STATE && d[0] == 3 {
            send(FromX::Minimize(w));
        } else if t == a._NET_ACTIVE_WINDOW {
            send(FromX::Front(w));
        } else if t == a._NET_CLOSE_WINDOW {
            send(FromX::Close(w));
        } else if t == a._NET_MOVERESIZE_WINDOW {
            let was = self.wins[&w].r;
            let or = |bit: u32, i: usize, was| if d[0] & (1 << bit) != 0 { d[i] as i32 } else { was };
            let r = rect(or(8, 1, was.x), or(9, 2, was.y), or(10, 3, was.w), or(11, 4, was.h));
            send(FromX::Wants(w, r, d[0] & 0x300 != 0, d[0] & 0xc00 != 0));
        } else if t == a._NET_WM_MOVERESIZE {
            const SIDES: [(i32, i32); 8] = [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];
            match SIDES.get(d[2] as usize) {
                Some(s) => send(FromX::Resize(w, *s)),
                None if d[2] == 8 => send(FromX::Move(w)),
                None => {}
            }
        }
        Ok(())
    }

    // ---- what a window says about itself ----

    /// All of it, and whether it wants the keyboard given, or offered.
    fn look(&self, w: Window) -> Option<(About, [bool; 3])> {
        let (c, a) = (&self.c, &self.a);
        // all questions first, then all answers: that is one way there and back
        let get = |p: Atom, t: Atom, n: u32| c.get_property(false, w, p, t, 0, n);
        let any = AtomEnum::ANY.into();
        let atom = AtomEnum::ATOM.into();
        let geometry = c.get_geometry(w).ok()?;
        let name = get(a._NET_WM_NAME, a.UTF8_STRING, 1024).ok()?;
        let old_name = get(AtomEnum::WM_NAME.into(), any, 1024).ok()?;
        let kinds = get(a._NET_WM_WINDOW_TYPE, atom, 32).ok()?;
        let protocols = get(a.WM_PROTOCOLS, atom, 32).ok()?;
        let motif = get(a._MOTIF_WM_HINTS, any, 5).ok()?;
        let parent = get(AtomEnum::WM_TRANSIENT_FOR.into(), AtomEnum::WINDOW.into(), 1).ok()?;
        let state = get(a._NET_WM_STATE, atom, 32).ok()?;
        let pid = get(a._NET_WM_PID, AtomEnum::CARDINAL.into(), 1).ok()?;
        let hints = WmHints::get(c, w).ok()?;
        let sizes = WmSizeHints::get_normal_hints(c, w).ok()?;

        let g = geometry.reply().ok()?;
        let list = |r: Result<GetPropertyReply, x11rb::errors::ReplyError>| r.ok().and_then(|r| r.value32().map(|v| v.collect::<Vec<u32>>())).unwrap_or_default();
        let title = name.reply().ok().map(|r| String::from_utf8_lossy(&r.value).into_owned()).filter(|s| !s.is_empty());
        let title = title.or_else(|| old_name.reply().ok().map(|r| if r.type_ == a.UTF8_STRING { String::from_utf8_lossy(&r.value).into_owned() } else { latin1(&r.value) }));
        let (kinds, protocols, motif, state) = (list(kinds.reply()), list(protocols.reply()), list(motif.reply()), list(state.reply()));
        let parent = list(parent.reply()).first().copied().filter(|p| *p != self.root && *p != w).unwrap_or(0);
        let hints = hints.reply().ok().flatten();
        let sizes = sizes.reply().ok().flatten().unwrap_or_default();

        // the first kind that we know counts
        let bare = [
            a._NET_WM_WINDOW_TYPE_SPLASH, a._NET_WM_WINDOW_TYPE_DOCK, a._NET_WM_WINDOW_TYPE_DESKTOP, a._NET_WM_WINDOW_TYPE_DROPDOWN_MENU, a._NET_WM_WINDOW_TYPE_POPUP_MENU,
            a._NET_WM_WINDOW_TYPE_TOOLTIP, a._NET_WM_WINDOW_TYPE_NOTIFICATION, a._NET_WM_WINDOW_TYPE_COMBO, a._NET_WM_WINDOW_TYPE_DND,
        ];
        let with = [a._NET_WM_WINDOW_TYPE_NORMAL, a._NET_WM_WINDOW_TYPE_DIALOG, a._NET_WM_WINDOW_TYPE_UTILITY, a._NET_WM_WINDOW_TYPE_TOOLBAR, a._NET_WM_WINDOW_TYPE_MENU];
        let bare = kinds.iter().find(|k| bare.contains(k) || with.contains(k)).is_some_and(|k| bare.contains(k));
        let undecorated = motif.len() >= 3 && motif[0] & 2 != 0 && motif[2] == 0;
        let is = |x: Atom| state.contains(&x);
        let place = if is(a._NET_WM_STATE_FULLSCREEN) {
            Some(Place::Full)
        } else if is(a._NET_WM_STATE_MAXIMIZED_VERT) && is(a._NET_WM_STATE_MAXIMIZED_HORZ) {
            Some(Place::Max)
        } else {
            None
        };
        let limit = |v: Option<(i32, i32)>| v.map_or((0, 0), |(w, h)| (w.clamp(0, 1 << 15), h.clamp(0, 1 << 15)));
        let about = About {
            title: title.unwrap_or_default(),
            r: rect(g.x as i32, g.y as i32, g.width as i32, g.height as i32),
            meant: sizes.position.is_some() && (g.x, g.y) != (0, 0),
            still: sizes.win_gravity == Some(Gravity::STATIC),
            framed: !bare && !undecorated,
            min: limit(sizes.min_size.or(sizes.base_size)),
            max: limit(sizes.max_size),
            step: limit(sizes.size_increment),
            base: limit(sizes.base_size.or(sizes.min_size)),
            parent,
            modal: is(a._NET_WM_STATE_MODAL),
            place,
            minimized: hints.is_some_and(|h| matches!(h.initial_state, Some(WmHintsState::Iconic))),
            pings: protocols.contains(&a._NET_WM_PING),
            off_the_bar: is(a._NET_WM_STATE_SKIP_TASKBAR),
            pid: list(pid.reply()).first().map_or(0, |p| *p as i32),
        };
        let input = hints.and_then(|h| h.input).unwrap_or(true);
        Some((about, [input, protocols.contains(&a.WM_TAKE_FOCUS), protocols.contains(&a.WM_DELETE_WINDOW)]))
    }

    fn ask_to_show(&mut self, w: Window) -> Res<()> {
        self.c.change_window_attributes(w, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE | EventMask::FOCUS_CHANGE))?;
        let Some((about, [input, takes_focus, deletes])) = self.look(w) else { return Ok(()) };
        let Some(k) = self.wins.get_mut(&w) else { return Ok(()) };
        k.r = about.r;
        (k.about, k.input, k.takes_focus, k.deletes) = (about, input, takes_focus, deletes);
        k.float = false;
        if std::mem::replace(&mut k.ours, true) {
            return Ok(()); // has asked before
        }
        self.out.send(FromX::Ask(w, Box::new(k.about.clone())));
        Ok(())
    }

    fn look_again(&mut self, w: Window) -> Res<()> {
        let Some((mut about, [input, takes_focus, deletes])) = self.look(w) else { return Ok(()) };
        let Some(k) = self.wins.get_mut(&w).filter(|k| k.ours) else { return Ok(()) };
        (k.input, k.takes_focus, k.deletes) = (input, takes_focus, deletes);
        // these only count before it is shown; afterwards it has to ask
        (about.modal, about.off_the_bar) = (k.about.modal, k.about.off_the_bar);
        (about.place, about.minimized, about.meant, about.r) = (k.about.place, k.about.minimized, k.about.meant, k.about.r);
        if k.about != about {
            let framed = (k.about.framed != about.framed).then_some(about.framed);
            k.about = about.clone();
            self.out.send(FromX::About(w, Box::new(about)));
            if let Some(f) = framed {
                self.set_extents(w, f)?;
            }
        }
        Ok(())
    }

    // ---- what the desktop wants ----

    fn order(&mut self, m: ToX) -> Res<()> {
        match m {
            ToX::Show(w, r) => {
                let Some(framed) = self.wins.get(&w).map(|k| k.about.framed) else { return Ok(()) };
                self.set_extents(w, framed)?;
                self.set_state(w, 1)?;
                self.c.change_property32(PropMode::REPLACE, w, self.a._NET_WM_DESKTOP, AtomEnum::CARDINAL, &[0])?;
                self.c.configure_window(w, &place(r).border_width(0).sibling(self.mark).stack_mode(StackMode::BELOW))?;
                self.wins.get_mut(&w).unwrap().r = r;
                self.write_shown(w)?;
                self.c.map_window(w)?;
                self.order.push(w);
                self.tell_list()?;
            }
            ToX::Place(w, r) => {
                let Some(k) = self.wins.get_mut(&w).filter(|k| k.ours) else { return Ok(()) };
                if k.r != r {
                    k.r = r;
                    self.c.configure_window(w, &place(r))?;
                } else {
                    // whoever asked for something else is told all the same
                    let e = ConfigureNotifyEvent {
                        response_type: CONFIGURE_NOTIFY_EVENT,
                        sequence: 0,
                        event: w,
                        window: w,
                        above_sibling: NONE,
                        x: r.x as i16,
                        y: r.y as i16,
                        width: r.w as u16,
                        height: r.h as u16,
                        border_width: 0,
                        override_redirect: false,
                    };
                    self.c.send_event(false, w, EventMask::STRUCTURE_NOTIFY, e)?;
                }
            }
            ToX::Shown(w, s) => {
                if let Some(k) = self.wins.get_mut(&w).filter(|k| k.ours && k.shown != s) {
                    let was = std::mem::replace(&mut k.shown, s);
                    if was.minimized != s.minimized {
                        self.set_state(w, if s.minimized { 3 } else { 1 })?;
                    }
                    self.write_shown(w)?;
                }
            }
            ToX::Focus(w) => self.focus(w)?,
            ToX::Order(list) => {
                let list: Vec<Window> = list.into_iter().filter(|w| self.wins.get(w).is_some_and(|k| k.ours)).collect();
                if self.order != list {
                    for w in &list {
                        self.c.configure_window(*w, &ConfigureWindowAux::new().sibling(self.mark).stack_mode(StackMode::BELOW))?;
                    }
                    self.order = list;
                    self.tell_list()?;
                }
            }
            ToX::Close(w) => {
                let Some(k) = self.wins.get(&w) else { return Ok(()) };
                if k.deletes {
                    self.protocol(w, [self.a.WM_DELETE_WINDOW, CURRENT_TIME, 0, 0, 0])?;
                } else {
                    self.c.kill_client(w)?;
                }
            }
            ToX::Ping(w, n) => self.protocol(w, [self.a._NET_WM_PING, n, w, 0, 0])?,
            ToX::Dismiss => self.dismiss()?,
            ToX::Room(w, h, r) => {
                self.size = (w, h);
                let set = |p, v: &[u32]| self.c.change_property32(PropMode::REPLACE, self.root, p, AtomEnum::CARDINAL, v);
                set(self.a._NET_DESKTOP_GEOMETRY, &[w as u32, h as u32])?;
                set(self.a._NET_WORKAREA, &[r.x as u32, r.y as u32, r.w as u32, r.h as u32])?;
            }
            ToX::Offer(kinds) => self.clip(|c, w| c.offer(w, kinds))?,
            ToX::Give(kind, to) => self.clip(|c, w| c.fetch(w, &kind, to))?,
            ToX::Got(n, all) => self.clip(|c, w| c.got(w, n, all))?,
        }
        Ok(())
    }

    fn focus(&mut self, w: Option<Window>) -> Res<()> {
        let w = w.filter(|w| self.wins.get(w).is_some_and(|k| k.ours));
        self.active = w;
        self.c.change_property32(PropMode::REPLACE, self.root, self.a._NET_ACTIVE_WINDOW, AtomEnum::WINDOW, &[w.unwrap_or(NONE)])?;
        let Some(w) = w else {
            self.focused_at = self.c.set_input_focus(InputFocus::NONE, NONE, CURRENT_TIME)?.sequence_number();
            return Ok(());
        };
        let k = &self.wins[&w];
        if k.input {
            self.focused_at = self.c.set_input_focus(InputFocus::PARENT, w, CURRENT_TIME)?.sequence_number();
        }
        if k.takes_focus {
            self.protocol(w, [self.a.WM_TAKE_FOCUS, CURRENT_TIME, 0, 0, 0])?;
        }
        Ok(())
    }

    /// An open menu holds on to the mouse until something else is clicked. But
    /// a server never learns of clicks outside its own windows, so make one up,
    /// where it has nothing.
    fn dismiss(&mut self) -> Res<()> {
        let held = self.c.grab_pointer(false, self.me, EventMask::NO_EVENT, GrabMode::ASYNC, GrabMode::ASYNC, NONE, NONE, CURRENT_TIME)?.reply()?;
        if held.status != GrabStatus::ALREADY_GRABBED {
            return Ok(());
        }
        let on: Vec<Rect> = self.wins.values().filter(|k| k.mapped).map(|k| k.r).collect();
        let (x, y) = empty_spot(self.size, &on);
        for (kind, button) in [(MOTION_NOTIFY_EVENT, 0), (BUTTON_PRESS_EVENT, 1), (BUTTON_RELEASE_EVENT, 1)] {
            xtest::fake_input(&self.c, kind, button, CURRENT_TIME, self.root, x as i16, y as i16, 0)?;
        }
        Ok(())
    }

    // ---- notes for the programs ----

    fn protocol(&self, w: Window, d: [u32; 5]) -> Res<()> {
        self.c.send_event(false, w, EventMask::NO_EVENT, ClientMessageEvent::new(32, w, self.a.WM_PROTOCOLS, d))?;
        Ok(())
    }

    /// 0 not there, 1 there, 3 minimized
    fn set_state(&self, w: Window, s: u32) -> Res<()> {
        self.c.change_property32(PropMode::REPLACE, w, self.a.WM_STATE, self.a.WM_STATE, &[s, NONE])?;
        Ok(())
    }

    fn set_extents(&self, w: Window, framed: bool) -> Res<()> {
        let top = if framed { crate::desk::TITLE as u32 } else { 0 };
        self.c.change_property32(PropMode::REPLACE, w, self.a._NET_FRAME_EXTENTS, AtomEnum::CARDINAL, &[0, 0, top, 0])?;
        Ok(())
    }

    fn write_shown(&self, w: Window) -> Res<()> {
        let (Some(k), a) = (self.wins.get(&w), &self.a) else { return Ok(()) };
        let s = k.shown;
        let all = [
            (s.full, a._NET_WM_STATE_FULLSCREEN),
            (s.max, a._NET_WM_STATE_MAXIMIZED_VERT),
            (s.max, a._NET_WM_STATE_MAXIMIZED_HORZ),
            (s.minimized, a._NET_WM_STATE_HIDDEN),
            (s.active, a._NET_WM_STATE_FOCUSED),
            (k.about.modal, a._NET_WM_STATE_MODAL),
            (k.about.off_the_bar, a._NET_WM_STATE_SKIP_TASKBAR),
        ];
        let v: Vec<u32> = all.iter().filter(|(on, _)| *on).map(|(_, a)| *a).collect();
        self.c.change_property32(PropMode::REPLACE, w, a._NET_WM_STATE, AtomEnum::ATOM, &v)?;
        Ok(())
    }

    fn tell_list(&self) -> Res<()> {
        for p in [self.a._NET_CLIENT_LIST, self.a._NET_CLIENT_LIST_STACKING] {
            self.c.change_property32(PropMode::REPLACE, self.root, p, AtomEnum::WINDOW, &self.order)?;
        }
        Ok(())
    }
}

fn place(r: Rect) -> ConfigureWindowAux {
    ConfigureWindowAux::new().x(r.x).y(r.y).width(r.w.max(1) as u32).height(r.h.max(1) as u32)
}

/// The encoding of old: each byte is a letter.
pub fn latin1(b: &[u8]) -> String {
    b.iter().map(|b| *b as char).collect()
}

/// A place on a screen of this size with none of these windows. The taskbar's
/// is free unless something fills the screen.
fn empty_spot((w, h): (i32, i32), on: &[Rect]) -> (i32, i32) {
    let spots = (0..=8).flat_map(|j| (0..=8).map(move |i| ((w - 1) * i / 8, h - 1 - (h - 1) * j / 8)));
    spots.into_iter().find(|(x, y)| !on.iter().any(|r| r.contains(*x, *y))).unwrap_or((0, h - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_that_closes_menus_hits_nothing_else() {
        let on = [rect(0, 34, 1366, 688), rect(200, 60, 180, 300)];
        let (x, y) = empty_spot((1366, 768), &on);
        assert!(!on.iter().any(|r| r.contains(x, y)));
        let on = [rect(0, 700, 700, 68), rect(100, 0, 200, 200)];
        let (x, y) = empty_spot((1366, 768), &on);
        assert!(!on.iter().any(|r| r.contains(x, y)));
        // nowhere to go: then the corner
        assert_eq!(empty_spot((800, 600), &[rect(0, 0, 800, 600)]), (0, 599));
    }

    #[test]
    fn old_titles_are_readable() {
        assert_eq!(latin1(b"Gr\xfc\xdfe"), "Grüße");
    }
}
