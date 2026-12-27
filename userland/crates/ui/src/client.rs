//! Running a window: the Wayland side of an app.

use crate::theme::{theme, Theme};
use crate::ui::{draw_pass, event_pass, Button, Cmd, Cursor, Ev, Mem, Ui};
use candor_core::keys::{Keyboard, Mods};
use candor_core::settings::Settings;
use std::collections::VecDeque;
use std::ffi::CString;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::*;
use wayland_client::{delegate_noop, event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1 as shape_dev, wp_cursor_shape_manager_v1 as shape_mgr};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1 as deco_mgr, zxdg_toplevel_decoration_v1 as deco};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

pub const FILES_MIME: &str = "application/x-candor-files";
const TEXT_MIMES: [&str; 4] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT"];

pub trait App {
    /// Which app this is, as in `candor_core::apps`.
    fn id(&self) -> &'static str;
    fn title(&self) -> String;
    fn size(&self) -> (i32, i32);
    fn min_size(&self) -> (i32, i32) {
        (320, 240)
    }
    fn ui(&mut self, ui: &mut Ui);
    /// Things to wait on besides the window: `(fd, also when writable)`.
    fn fds(&self) -> Vec<(RawFd, bool)> {
        Vec::new()
    }
    /// One of them is ready. Return true to redraw.
    fn ready(&mut self) -> bool {
        false
    }
    /// How long until `tick` is wanted.
    fn wait(&self) -> Option<Duration> {
        None
    }
    fn tick(&mut self) -> bool {
        false
    }
    /// The X button. Return false to stay open.
    fn closing(&mut self) -> bool {
        true
    }
    /// The user changed a setting.
    fn settings(&mut self, _s: &Settings) {}
}

struct Shm {
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    map: *mut u32,
    len: usize,
    w: i32,
    h: i32,
    _fd: OwnedFd,
}

impl Drop for Shm {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
        unsafe { libc::munmap(self.map.cast(), self.len) };
    }
}

#[derive(Default)]
struct Globals {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    deco: Option<deco_mgr::ZxdgDecorationManagerV1>,
    data: Option<wl_data_device_manager::WlDataDeviceManager>,
    shapes: Option<shape_mgr::WpCursorShapeManagerV1>,
}

enum Clip {
    Text(String),
    Files { cut: bool, files: Vec<String> },
}

struct Runner {
    g: Globals,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    shape: Option<shape_dev::WpCursorShapeDeviceV1>,
    data_device: Option<wl_data_device::WlDataDevice>,
    offer: Option<(wl_data_offer::WlDataOffer, Vec<String>)>,
    /// What we put on the clipboard ourselves.
    own: Option<(wl_data_source::WlDataSource, Clip)>,
    kb: Keyboard,
    mods: Mods,
    repeat: Option<(u16, Instant)>,
    events: VecDeque<(Ev, (i32, i32))>,
    mouse: (i32, i32),
    last_down: (Instant, (i32, i32), u32),
    serial: u32,
    enter_serial: u32,
    cursor: Option<Cursor>,
    size: Option<(i32, i32)>,
    pending: Option<(i32, i32)>,
    configured: bool,
    busy: bool,
    close: bool,
}

fn poll(fds: &mut [libc::pollfd], timeout: Option<Duration>) {
    let ms = timeout.map_or(-1, |t| t.as_micros().div_ceil(1000).min(1 << 30) as i32);
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, ms) };
}

/// FNV-like, eight bytes at a time: only has to notice that a row changed.
fn row_hash(row: &[u32]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut it = row.chunks_exact(2);
    for c in &mut it {
        h = (h ^ (c[0] as u64 | (c[1] as u64) << 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
    }
    for c in it.remainder() {
        h = (h ^ *c as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    h
}

/// Open the window and keep it going until it is closed.
pub fn run(mut app: impl App) {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("There is no desktop to open a window on ({e}).");
            std::process::exit(1);
        }
    };
    let mut queue: EventQueue<Runner> = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut settings = Settings::load();
    let mut r = Runner {
        g: Globals::default(),
        pointer: None,
        keyboard: None,
        shape: None,
        data_device: None,
        offer: None,
        own: None,
        kb: Keyboard::new(&settings.layouts[0]),
        mods: Mods::default(),
        repeat: None,
        events: VecDeque::new(),
        mouse: (-1, -1),
        last_down: (Instant::now(), (-99, -99), 0),
        serial: 0,
        enter_serial: 0,
        cursor: None,
        size: None,
        pending: None,
        configured: false,
        busy: false,
        close: false,
    };
    queue.roundtrip(&mut r).expect("desktop");
    let missing = "the desktop lacks something this app needs";
    let compositor = r.g.compositor.clone().expect(missing);
    let shm = r.g.shm.clone().expect(missing);
    let base = r.g.base.clone().expect(missing);
    if let (Some(m), Some(s)) = (&r.g.data, &r.g.seat) {
        r.data_device = Some(m.get_data_device(s, &qh, ()));
    }
    let surface = compositor.create_surface(&qh, ());
    let xdg = base.get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    let mut title = app.title();
    top.set_title(title.clone());
    top.set_app_id(app.id().into());
    let min = app.min_size();
    top.set_min_size(min.0, min.1);
    if let Some(d) = &r.g.deco {
        d.get_toplevel_decoration(&top, &qh, ()).set_mode(deco::Mode::ServerSide);
    }
    surface.commit();

    let mut mem = Mem::default();
    let mut buf: Option<Shm> = None;
    let mut rows: Vec<u64> = Vec::new();
    let mut dirty = true;
    let mut th: &'static Theme = theme(settings.dark);
    app.settings(&settings);
    let watch = watch_settings();

    while !r.close {
        let _ = conn.flush();
        // Work already waiting means no waiting now.
        let guard = queue.prepare_read();
        let app_fds = app.fds();
        let mut fds = vec![
            libc::pollfd { fd: conn.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: watch, events: libc::POLLIN, revents: 0 },
        ];
        fds.extend(app_fds.iter().map(|f| libc::pollfd {
            fd: f.0,
            events: libc::POLLIN | if f.1 { libc::POLLOUT } else { 0 },
            revents: 0,
        }));
        let now = Instant::now();
        let tick_at = app.wait().map(|d| now + d);
        let mut timeout = tick_at;
        if let Some((_, at)) = r.repeat {
            timeout = Some(timeout.map_or(at, |t| t.min(at)));
        }
        let mut wait = timeout.map(|t| t.saturating_duration_since(now));
        if guard.is_none() || !r.events.is_empty() || (dirty && r.configured && !r.busy) {
            wait = Some(Duration::ZERO);
        }
        poll(&mut fds, wait);
        if let Some(g) = guard {
            // “Would block” is no failure: the library also says so if all that
            // came was for itself, such as a number that is free again.
            let gone = |e: &WaylandError| !matches!(e, WaylandError::Io(e) if e.kind() == std::io::ErrorKind::WouldBlock);
            if fds[0].revents != 0 && g.read().as_ref().is_err_and(gone) {
                break;
            }
        }
        if queue.dispatch_pending(&mut r).is_err() {
            break;
        }
        if fds[1].revents != 0 {
            drain(watch);
            let s = Settings::load();
            if s != settings {
                th = theme(s.dark);
                app.settings(&s);
                settings = s;
                dirty = true;
            }
        }
        if fds[2..].iter().any(|f| f.revents != 0) {
            dirty |= app.ready();
        }
        let now = Instant::now();
        if tick_at.is_some_and(|t| now >= t) {
            dirty |= app.tick();
        }
        if let Some((code, at)) = r.repeat {
            if now >= at {
                let k = press(&mut r, code, true);
                r.events.push_back((k, r.mouse));
                r.repeat = Some((code, now + Duration::from_millis(33)));
            }
        }

        if let Some(s) = r.pending.take() {
            if r.size != Some(s) {
                r.size = Some(s);
                dirty = true;
            }
        }
        if !r.configured {
            continue;
        }
        let (w, h) = r.size.map_or(app.size(), |s| (if s.0 > 0 { s.0 } else { app.size().0 }, if s.1 > 0 { s.1 } else { app.size().1 }));

        // Let the app see what happened, one thing at a time.
        while let Some((ev, mouse)) = r.events.pop_front() {
            // only the latest of a run of movements matters
            if ev == Ev::Move && matches!(r.events.front(), Some((Ev::Move, _))) {
                continue;
            }
            let ev = match ev {
                Ev::Key(k) if k.mods.only_ctrl() && k.key == candor_core::keys::Key::Char('v') => match paste(&conn, &mut r) {
                    Some(e) => e,
                    None => Ev::Key(k),
                },
                e => e,
            };
            let moved = ev == Ev::Move;
            mem.mods = r.mods;
            let out = event_pass(&mut mem, th, w, h, ev, mouse, |ui| app.ui(ui));
            set_cursor(&mut r, out.cursor);
            dirty |= !moved || out.hot_changed || mem.dragging();
            run_commands(&mut mem, &mut r, &mut app, &qh);
        }
        if r.close && !app.closing() {
            r.close = false;
            dirty = true;
        }

        if dirty && !r.busy {
            dirty = false;
            if buf.as_ref().is_none_or(|b| (b.w, b.h) != (w, h)) {
                drop(buf.take()); // give the old one back first
                buf = Some(new_buffer(&shm, &qh, w, h));
                rows = vec![0; h as usize];
            }
            let b = buf.as_ref().unwrap();
            let px = unsafe { std::slice::from_raw_parts_mut(b.map, (w * h) as usize) };
            px.fill(th.back);
            let mouse = r.mouse;
            let out = draw_pass(&mut mem, th, px, w, h, mouse, |ui| app.ui(ui));
            set_cursor(&mut r, out.cursor);
            run_commands(&mut mem, &mut r, &mut app, &qh);
            // Tell the desktop only about the rows that differ.
            let mut run: Option<i32> = None;
            let mut any = false;
            for y in 0..=h {
                let changed = y < h && {
                    let hash = row_hash(&px[(y * w) as usize..((y + 1) * w) as usize]);
                    std::mem::replace(&mut rows[y as usize], hash) != hash
                };
                match (run, changed) {
                    (None, true) => run = Some(y),
                    (Some(from), false) => {
                        surface.damage_buffer(0, from, w, y - from);
                        any = true;
                        run = None;
                    }
                    _ => {}
                }
            }
            if any {
                surface.attach(Some(&b.buffer), 0, 0);
                surface.commit();
                r.busy = true;
            }
            let t = app.title();
            if t != title {
                top.set_title(t.clone());
                title = t;
            }
        }
    }
    let _ = conn.flush();
}

fn set_cursor(r: &mut Runner, c: Cursor) {
    if r.cursor == Some(c) || r.mouse.0 < 0 {
        return;
    }
    if let Some(s) = &r.shape {
        use shape_dev::Shape;
        let shape = match c {
            Cursor::Arrow => Shape::Default,
            Cursor::Hand => Shape::Pointer,
            Cursor::Text => Shape::Text,
            Cursor::ResizeH => Shape::EwResize,
            Cursor::ResizeV => Shape::NsResize,
            Cursor::ResizeNwSe => Shape::NwseResize,
            Cursor::ResizeNeSw => Shape::NeswResize,
            Cursor::Move => Shape::Move,
            Cursor::Cross => Shape::Crosshair,
        };
        s.set_shape(r.enter_serial, shape);
        r.cursor = Some(c);
    }
}

fn run_commands(mem: &mut Mem, r: &mut Runner, app: &mut impl App, qh: &QueueHandle<Runner>) {
    for c in std::mem::take(&mut mem.cmds) {
        let clip = match c {
            Cmd::Close => {
                r.close = app.closing();
                continue;
            }
            Cmd::Copy(s) => Clip::Text(s),
            Cmd::CopyFiles { cut, files } => Clip::Files { cut, files },
        };
        let (Some(m), Some(d)) = (&r.g.data, &r.data_device) else { continue };
        let src = m.create_data_source(qh, ());
        for t in TEXT_MIMES {
            src.offer(t.into());
        }
        if matches!(clip, Clip::Files { .. }) {
            src.offer(FILES_MIME.into());
        }
        d.set_selection(Some(&src), r.serial);
        if let Some((old, _)) = r.own.replace((src, clip)) {
            old.destroy();
        }
    }
}

fn files_from(text: &str) -> Ev {
    let mut l = text.lines();
    let cut = l.next() == Some("cut");
    Ev::PasteFiles { cut, files: l.map(String::from).collect() }
}

fn paste(conn: &Connection, r: &mut Runner) -> Option<Ev> {
    match &r.own {
        Some((_, Clip::Text(t))) => return Some(Ev::Paste(t.clone())),
        Some((_, Clip::Files { cut, files })) => return Some(Ev::PasteFiles { cut: *cut, files: files.clone() }),
        None => {}
    }
    let (offer, mimes) = r.offer.as_ref()?;
    let mime = std::iter::once(FILES_MIME).chain(TEXT_MIMES).find(|m| mimes.iter().any(|x| x == m))?;
    let mut ends = [0; 2];
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    let (rd, wr) = unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
    offer.receive(mime.into(), wr.as_fd());
    drop(wr);
    let _ = conn.flush();
    let mut out = Vec::new();
    let mut f = std::fs::File::from(rd);
    let end = Instant::now() + Duration::from_secs(2);
    let mut chunk = [0u8; 65536];
    loop {
        let mut p = [libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        poll(&mut p, Some(end.saturating_duration_since(Instant::now())));
        if p[0].revents == 0 {
            break;
        }
        match f.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&chunk[..n]),
        }
        if out.len() > 64 << 20 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&out).into_owned();
    Some(if mime == FILES_MIME { files_from(&text) } else { Ev::Paste(text) })
}

fn new_buffer(shm: &wl_shm::WlShm, qh: &QueueHandle<Runner>, w: i32, h: i32) -> Shm {
    let len = (w * h * 4) as usize;
    unsafe {
        let fd = libc::memfd_create(c"window".as_ptr(), libc::MFD_CLOEXEC);
        assert!(fd >= 0, "no memory for the window");
        let fd = OwnedFd::from_raw_fd(fd);
        assert_eq!(libc::ftruncate(fd.as_raw_fd(), len as _), 0);
        let map = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0);
        assert_ne!(map, libc::MAP_FAILED, "no memory for the window");
        let pool = shm.create_pool(fd.as_fd(), len as i32, qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, qh, ());
        Shm { pool, buffer, map: map.cast(), len, w, h, _fd: fd }
    }
}

/// An inotify descriptor that wakes when the settings file is replaced.
pub fn watch_settings() -> RawFd {
    let path = Settings::path();
    let dir = path.parent().unwrap().to_path_buf();
    let _ = std::fs::create_dir_all(&dir);
    unsafe {
        let fd = libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK);
        let c = CString::new(dir.as_os_str().as_encoded_bytes()).unwrap();
        libc::inotify_add_watch(fd, c.as_ptr(), libc::IN_MOVED_TO | libc::IN_CLOSE_WRITE);
        fd
    }
}

pub fn drain(fd: RawFd) {
    let mut b = [0u8; 4096];
    while unsafe { libc::read(fd, b.as_mut_ptr().cast(), b.len()) } > 0 {}
}

fn press(r: &mut Runner, code: u16, repeat: bool) -> Ev {
    r.kb.mods = r.mods;
    Ev::Key(r.kb.press(code, repeat))
}

impl Dispatch<wl_registry::WlRegistry, ()> for Runner {
    fn event(s: &mut Self, reg: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_registry::Event::Global { name, interface, version } = ev else { return };
        match interface.as_str() {
            "wl_compositor" => s.g.compositor = Some(reg.bind(name, version.min(4), qh, ())),
            "wl_shm" => s.g.shm = Some(reg.bind(name, 1, qh, ())),
            "xdg_wm_base" => s.g.base = Some(reg.bind(name, version.min(2), qh, ())),
            "wl_seat" => s.g.seat = Some(reg.bind(name, version.min(5), qh, ())),
            "zxdg_decoration_manager_v1" => s.g.deco = Some(reg.bind(name, 1, qh, ())),
            "wl_data_device_manager" => s.g.data = Some(reg.bind(name, version.min(3), qh, ())),
            "wp_cursor_shape_manager_v1" => s.g.shapes = Some(reg.bind(name, 1, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Runner {
    fn event(_: &mut Self, b: &xdg_wm_base::XdgWmBase, ev: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = ev {
            b.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Runner {
    fn event(s: &mut Self, x: &xdg_surface::XdgSurface, ev: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = ev {
            x.ack_configure(serial);
            s.configured = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Runner {
    fn event(s: &mut Self, _: &xdg_toplevel::XdgToplevel, ev: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            xdg_toplevel::Event::Configure { width, height, .. } => s.pending = Some((width, height)),
            xdg_toplevel::Event::Close => s.close = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Runner {
    fn event(s: &mut Self, seat: &wl_seat::WlSeat, ev: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = ev else { return };
        if c.contains(wl_seat::Capability::Pointer) && s.pointer.is_none() {
            let p = seat.get_pointer(qh, ());
            s.shape = s.g.shapes.as_ref().map(|m| m.get_pointer(&p, qh, ()));
            s.pointer = Some(p);
        }
        if c.contains(wl_seat::Capability::Keyboard) && s.keyboard.is_none() {
            s.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Runner {
    fn event(s: &mut Self, _: &wl_pointer::WlPointer, ev: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use wl_pointer::Event as E;
        match ev {
            E::Enter { serial, surface_x, surface_y, .. } => {
                s.enter_serial = serial;
                s.cursor = None;
                s.mouse = (surface_x as i32, surface_y as i32);
                s.events.push_back((Ev::Move, s.mouse));
            }
            E::Leave { .. } => {
                s.mouse = (-1, -1);
                s.events.push_back((Ev::Leave, s.mouse));
            }
            E::Motion { surface_x, surface_y, .. } => {
                s.mouse = (surface_x as i32, surface_y as i32);
                s.events.push_back((Ev::Move, s.mouse));
            }
            E::Button { serial, button, state, .. } => {
                s.serial = serial;
                let b = match button {
                    0x110 => Button::Left,
                    0x111 => Button::Right,
                    _ => Button::Middle,
                };
                let ev = if state == WEnum::Value(wl_pointer::ButtonState::Pressed) {
                    let (at, pos, n) = s.last_down;
                    let near = (pos.0 - s.mouse.0).abs() < 5 && (pos.1 - s.mouse.1).abs() < 5;
                    let count = if near && at.elapsed() < Duration::from_millis(400) { n + 1 } else { 1 };
                    s.last_down = (Instant::now(), s.mouse, count);
                    Ev::Down { button: b, count }
                } else {
                    Ev::Up { button: b }
                };
                s.events.push_back((ev, s.mouse));
            }
            E::Axis { axis: WEnum::Value(wl_pointer::Axis::VerticalScroll), value, .. } => {
                s.events.push_back((Ev::Scroll(value as f32 / 10.0), s.mouse));
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Runner {
    fn event(s: &mut Self, _: &wl_keyboard::WlKeyboard, ev: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use wl_keyboard::Event as E;
        match ev {
            E::Keymap { fd, .. } => {
                // Candor writes the layout's name in the first line.
                let mut head = [0u8; 64];
                let n = unsafe { libc::pread(fd.as_raw_fd(), head.as_mut_ptr().cast(), 64, 0) };
                let head = String::from_utf8_lossy(&head[..n.max(0) as usize]).into_owned();
                if let Some(name) = head.strip_prefix("// candor:").and_then(|t| t.lines().next()) {
                    s.kb.set_layout(name);
                }
            }
            E::Leave { .. } => s.repeat = None,
            E::Key { serial, key, state, .. } => {
                s.serial = serial;
                let code = key as u16;
                if state == WEnum::Value(wl_keyboard::KeyState::Pressed) {
                    let ev = press(s, code, false);
                    let mouse = s.mouse;
                    s.events.push_back((ev, mouse));
                    if ![29, 42, 54, 56, 58, 97, 100, 125, 126].contains(&code) {
                        s.repeat = Some((code, Instant::now() + Duration::from_millis(400)));
                    }
                } else if s.repeat.is_some_and(|r| r.0 == code) {
                    s.repeat = None;
                }
            }
            E::Modifiers { mods_depressed, mods_latched, mods_locked, .. } => {
                s.mods = Mods::from_mask(mods_depressed | mods_latched, mods_locked);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for Runner {
    fn event(s: &mut Self, _: &wl_buffer::WlBuffer, _: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        s.busy = false;
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Runner {
    fn event(s: &mut Self, _: &wl_data_device::WlDataDevice, ev: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            wl_data_device::Event::DataOffer { id } => {
                if let Some((old, _)) = s.offer.replace((id, Vec::new())) {
                    old.destroy();
                }
            }
            wl_data_device::Event::Selection { id: None } => {
                if let Some((old, _)) = s.offer.take() {
                    old.destroy();
                }
            }
            _ => {}
        }
    }
    event_created_child!(Runner, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for Runner {
    fn event(s: &mut Self, o: &wl_data_offer::WlDataOffer, ev: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let (wl_data_offer::Event::Offer { mime_type }, Some((cur, mimes))) = (ev, &mut s.offer) {
            if cur.id() == o.id() {
                mimes.push(mime_type);
            }
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for Runner {
    fn event(s: &mut Self, src: &wl_data_source::WlDataSource, ev: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            wl_data_source::Event::Send { mime_type, fd } => {
                let text = match &s.own {
                    Some((_, Clip::Text(t))) => t.clone(),
                    Some((_, Clip::Files { cut, files })) if mime_type == FILES_MIME => {
                        format!("{}\n{}\n", if *cut { "cut" } else { "copy" }, files.join("\n"))
                    }
                    Some((_, Clip::Files { files, .. })) => files.join("\n"),
                    None => return,
                };
                // The other side may read slowly; do not make our window wait for it.
                std::thread::spawn(move || drop(std::fs::File::from(fd).write_all(text.as_bytes())));
            }
            wl_data_source::Event::Cancelled if s.own.as_ref().is_some_and(|o| o.0.id() == src.id()) => {
                s.own = None;
                src.destroy();
            }
            _ => {}
        }
    }
}

delegate_noop!(Runner: ignore wl_compositor::WlCompositor);
delegate_noop!(Runner: ignore wl_shm::WlShm);
delegate_noop!(Runner: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Runner: ignore wl_surface::WlSurface);
delegate_noop!(Runner: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(Runner: ignore deco_mgr::ZxdgDecorationManagerV1);
delegate_noop!(Runner: ignore deco::ZxdgToplevelDecorationV1);
delegate_noop!(Runner: ignore shape_mgr::WpCursorShapeManagerV1);
delegate_noop!(Runner: ignore shape_dev::WpCursorShapeDeviceV1);
