//! The Candor desktop: a Wayland compositor, window manager, taskbar and all
//! in one process that sleeps until something happens.

mod cursor;
mod desk;
mod dma;
mod games;
mod input;
mod devices;
mod networks;
mod sounds;
mod out;
mod paint;
mod panels;
mod screens;
mod shm;
mod wallpaper;
mod wl;
mod x11;
mod xclip;
mod xwm;

use candor_core::proto::FromSteward;
use candor_core::settings::home;
use candor_ui::client::{drain, watch_settings};
use candor_ui::image::encode_png;
use desk::Desktop;
use input::{Input, Inputs};
use out::{Headless, Kms, Output};
use std::collections::VecDeque;
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_server::{Display, ListeningSocket};

pub use wallpaper::{make as make_wallpaper, NAMES as WALLPAPERS};

/// Pointer shapes like the desktop's, for programs that bring none.
pub fn write_pointers(dir: &str) {
    if let Err(e) = cursor::Shapes::new().write_theme(std::path::Path::new(dir)) {
        eprintln!("candor: {dir}: {e}");
        std::process::exit(1);
    }
}

/// Show a message without a desktop, for when there is nothing else to show.
pub fn show_message(title: &str, text: &str) -> bool {
    let Ok(mut k) = Kms::open() else { return false };
    // on all of them, as nobody knows where they look
    let mut on: Vec<_> = k.look().into_iter().map(|f| (f.id, f.own)).collect();
    let lit = k.light(&on);
    on = on.into_iter().zip(lit).filter_map(|(o, l)| Some((o.0, l.ok()?))).collect();
    let Some(m) = on.iter().map(|o| o.1).min_by_key(|m| m.w * m.h) else { return false };
    let (w, h) = (m.w, m.h);
    let all = candor_ui::geom::rect(0, 0, w, h);
    k.show(&on.into_iter().map(|o| (o.0, all)).collect::<Vec<_>>());
    let mut px = vec![0; (w * h) as usize];
    paint::message(&mut px, w, h, title, text);
    k.present(&px, w, &[all]);
    // the picture stays only while the device is open
    std::mem::forget(k);
    true
}

/// Everything that is drawn, before it goes to the screens.
struct Picture {
    px: Vec<u32>,
    papers: paint::Papers,
    w: i32,
    h: i32,
}

impl Picture {
    /// Make it as large as the screens are now.
    fn fit(&mut self, desk: &Desktop, new: bool) {
        if (self.w, self.h) != (desk.w, desk.h) {
            (self.w, self.h) = (desk.w, desk.h);
            self.px = Vec::new(); // first give back, then take
            self.px = vec![0; (self.w * self.h) as usize];
        }
        self.papers.fit(&desk.settings.wallpaper, &desk.screens, new);
    }
}

/// `args`: `--headless 1366x768` runs without a screen, taking orders on
/// standard input (see `order`).
pub fn run(args: &[String]) {
    let headless = args.iter().position(|a| a == "--headless").map(|i| {
        let size = args.get(i + 1).map_or("1366x768", |s| s);
        let mut h = Headless::default();
        h.plug("main", size);
        h
    });
    let orders = headless.is_some();
    let mut plugs = headless.clone();
    let mut screen: Box<dyn Output> = match headless {
        Some(h) => Box::new(h),
        None => match Kms::open() {
            Ok(k) => Box::new(k),
            Err(e) => {
                eprintln!("desktop: the screen cannot be used: {e}");
                std::process::exit(1);
            }
        },
    };
    shm::guard();

    let mut display: Display<Desktop> = Display::new().expect("wayland");
    let dh = display.handle();
    wl::globals(&dh);
    games::globals(&dh);
    let chip = dma::Chip::find().filter(|_| !orders);
    let has_chip = chip.is_some();
    if let Some(c) = chip {
        dma::offer(&dh, c);
    }
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user".into());
    let _ = std::fs::create_dir_all(&dir);
    let name = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
    let _ = std::fs::remove_file(format!("{dir}/{name}"));
    let listener = ListeningSocket::bind(&name).expect("the desktop's socket");

    // so large until there is a screen, which may be switched off at its button
    let mut desk = Desktop::new(dh.clone(), 1024, 768);
    desk.xs.open_door(has_chip);
    let mut inputs = (!orders).then(|| Inputs::open(desk.settings.clone()));
    desk.scr.lid = inputs.as_ref().is_some_and(|i| i.shut());
    desk.use_screens(&mut *screen, true);
    desk.tell_outputs();
    let mut pic = Picture { px: vec![], papers: Default::default(), w: 0, h: 0 };
    pic.fit(&desk, false);
    let settings = watch_settings();
    let folder = watch_folders();
    let mut waiting: VecDeque<String> = VecDeque::new();
    let mut pause: Option<Instant> = None;
    let mut inbox = Vec::new();
    let mut next_second = Instant::now();
    let mut minute = 0;
    let mut slept = time_asleep();
    eprintln!("desktop: ready at {}x{}", pic.w, pic.h);
    if let Ok(p) = std::env::var("CANDOR_READY") {
        let _ = std::fs::write(p, "");
    }

    while !desk.quit {
        desk.reach_steward();
        desk.mind_bar();
        desk.check_holds();
        let _ = display.flush_clients();

        let mut fds = vec![
            display.backend().poll_fd().as_raw_fd(),
            listener.as_fd().as_raw_fd(),
            settings,
            folder,
            desk.xs.fd(),
        ];
        let screen_at = fds.len();
        fds.extend(screen.fds());
        let steward_at = fds.len();
        fds.extend(desk.steward.as_ref().map(|s| s.fd()));
        if let Some(i) = &inputs {
            fds.extend(i.fds());
        }
        if orders {
            fds.push(0);
        }
        fds.extend(desk.coming());
        let mut polls: Vec<libc::pollfd> = fds.iter().map(|fd| libc::pollfd { fd: *fd, events: libc::POLLIN, revents: 0 }).collect();
        if let Some(s) = desk.steward.as_ref().filter(|s| s.wants_write()) {
            polls.iter_mut().filter(|p| p.fd == s.fd()).for_each(|p| p.events |= libc::POLLOUT);
        }
        let changed = !desk.damage.is_empty() || desk.panels.values().any(|p| p.open && p.dirty);
        let mut until = next_second;
        if let Some(p) = pause {
            until = until.min(p);
        }
        if let Some(p) = desk.scr.plugged {
            until = until.min(p + SETTLE);
        }
        let mut ms = until.saturating_duration_since(Instant::now()).as_millis() as i32 + 1;
        if (changed && screen.ready()) || (!waiting.is_empty() && pause.is_none()) {
            ms = 0;
        }
        unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as _, ms) };
        let ready = |fd: i32| polls.iter().any(|p| p.fd == fd && p.revents != 0);

        while let Ok(Some(s)) = listener.accept() {
            let _ = display.handle().insert_client(s, Arc::new(wl::Guest));
        }
        let _ = display.dispatch_clients(&mut desk);
        desk.arrived();
        if ready(desk.xs.fd()) {
            desk.hear_x();
        }

        if fds[screen_at..steward_at].iter().any(|f| ready(*f)) && screen.event() {
            desk.scr.plugged = Some(Instant::now());
        }
        if let Some(i) = &mut inputs {
            for e in i.read() {
                desk.input(e);
            }
        }
        if let Some(l) = &mut desk.steward {
            l.flush();
            let news: Vec<FromSteward> = l.receive();
            if l.closed {
                desk.steward = None;
            }
            for m in news {
                desk.hear(m);
            }
        }
        if ready(settings) {
            drain(settings);
            desk.new_settings();
            if let Some(i) = &mut inputs {
                i.settings = desk.settings.clone();
            }
        }
        if ready(folder) {
            drain(folder);
            desk.read_desktop_folder();
            desk.read_installed();
        }

        if orders {
            if ready(0) {
                let mut b = [0u8; 4096];
                match std::io::stdin().read(&mut b) {
                    Ok(0) | Err(_) => waiting.push_back("quit".into()),
                    Ok(n) => inbox.extend_from_slice(&b[..n]),
                }
                while let Some(i) = inbox.iter().position(|c| *c == b'\n') {
                    let l: Vec<u8> = inbox.drain(..=i).collect();
                    waiting.push_back(String::from_utf8_lossy(&l).trim().to_string());
                }
            }
            if pause.is_some_and(|p| Instant::now() >= p) {
                pause = None;
            }
            while pause.is_none() {
                let Some(o) = waiting.pop_front() else { break };
                if let Some(ms) = o.strip_prefix("wait ") {
                    pause = Some(Instant::now() + Duration::from_millis(ms.parse().unwrap_or(0)));
                } else if let (Some(h), Some(p)) = (&mut plugs, o.strip_prefix("plug ")) {
                    match p.split_once(' ') {
                        Some((id, sizes)) => h.plug(id, sizes),
                        None => h.unplug(p),
                    }
                    screen = Box::new(h.clone());
                    desk.use_screens(&mut *screen, true);
                } else {
                    order(&mut desk, &o);
                }
                if !desk.shots.is_empty() {
                    break;
                }
            }
        }

        if Instant::now() >= next_second {
            next_second = Instant::now() + Duration::from_secs(1);
            desk.check_answers();
            desk.age_toasts();
            desk.age_flash();
            desk.age_trial();
            if time_asleep() != slept {
                // the screen may have forgotten everything
                slept = time_asleep();
                screen.restore();
                desk.scr.plugged = Some(Instant::now()); // and there may be others now
                desk.hurt_all();
            }
            let m = candor_core::clock::now() / 60;
            if m != minute {
                minute = m;
                desk.panel_changed(panels::PanelId::Bar);
            }
            // a stuck window counts the seconds
            let stuck: Vec<u32> = desk.wins.iter().filter(|w| w.silent.is_some()).map(|w| w.id).collect();
            for id in stuck {
                desk.hurt_window(id);
            }
        }
        // Plugs make bad contact for a moment, and some screens go away and come
        // back while they switch on.
        let look = desk.scr.plugged.is_some_and(|p| p.elapsed() >= SETTLE);
        if look || desk.scr.changed {
            if look {
                desk.scr.plugged = None;
            }
            desk.use_screens(&mut *screen, look);
            desk.step_over();
        }
        let new = std::mem::take(&mut desk.data.new_wallpaper);
        pic.fit(&desk, new);

        if screen.ready() {
            let rects = desk.compose(&mut pic.px, &pic.papers);
            if !rects.is_empty() {
                screen.present(&pic.px, pic.w, &rects);
            }
            desk.frames_done();
            desk.tell_focus(); // windows may have been moved over one another
            desk.tell_where_shown();
        }
        for path in std::mem::take(&mut desk.shots) {
            let _ = std::fs::create_dir_all(home().join("Pictures"));
            let png = encode_png(&pic.px, pic.w, pic.h);
            let ok = std::fs::write(&path, png).is_ok();
            if !orders {
                desk.toast(candor_core::proto::Entry {
                    time: 0,
                    level: if ok { candor_core::why::Level::Good } else { candor_core::why::Level::Trouble },
                    title: if ok { "Screenshot saved" } else { "The screenshot could not be saved" }.into(),
                    text: if ok { "It is in your Pictures folder." } else { "Is the disk full?" }.into(),
                    fix: ok.then(|| candor_core::why::Fix {
                        label: "Open".into(),
                        act: candor_core::proto::Act::Open { app: "pictures".into(), args: vec![path] },
                    }),
                    show: true,
                });
            }
        }
    }
}

/// How long after the last news of a plug the screens are looked at.
const SETTLE: Duration = Duration::from_millis(400);

/// Seconds this PC has spent asleep since it was switched on.
fn time_asleep() -> i64 {
    let read = |c| unsafe {
        let mut t = std::mem::zeroed::<libc::timespec>();
        libc::clock_gettime(c, &mut t);
        t.tv_sec * 1000 + t.tv_nsec / 1_000_000
    };
    (read(libc::CLOCK_BOOTTIME) - read(libc::CLOCK_MONOTONIC) + 500) / 1000
}

/// Orders for the headless desktop, one per line: `move X Y`, `down`, `up`,
/// `click X Y`, `right X Y`, `scroll N`, `key CODE`, `press CODE`, `release CODE`,
/// `type TEXT`, `open APP [ARG]`, `steward JSON`, `shot FILE`, `wait MS`, `quit`,
/// and `plug NAME WxH[,WxH]` or `plug NAME` for screens that come and go.
/// The one called "laptop" is part of the PC, and `lid shut` closes that.
/// `push X Y` moves the mouse by so much.
fn order(d: &mut Desktop, line: &str) {
    let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
    let n: Vec<f32> = rest.split(' ').filter_map(|v| v.parse().ok()).collect();
    let go = |d: &mut Desktop, n: &[f32]| d.input(Input::MoveTo(n[0] / d.w as f32, n[1] / d.h as f32));
    match verb {
        "move" => go(d, &n),
        "down" => d.input(Input::Button(0x110, true)),
        "up" => d.input(Input::Button(0x110, false)),
        "click" | "double" | "right" => {
            go(d, &n);
            let b = if verb == "right" { 0x111 } else { 0x110 };
            for _ in 0..if verb == "double" { 2 } else { 1 } {
                d.input(Input::Button(b, true));
                d.input(Input::Button(b, false));
            }
        }
        "push" => d.input(Input::Move((n[0], n[1]), (n[0], n[1]))),
        "scroll" => d.input(Input::Scroll(n[0])),
        "press" => d.input(Input::Key(n[0] as u16, 1)),
        "release" => d.input(Input::Key(n[0] as u16, 0)),
        "key" => {
            d.input(Input::Key(n[0] as u16, 1));
            d.input(Input::Key(n[0] as u16, 0));
        }
        "type" => {
            for c in rest.chars() {
                let code = (1..128).find(|k| {
                    let mut kb = candor_core::keys::Keyboard::new("us");
                    kb.press(*k, false).text.as_deref() == Some(c.encode_utf8(&mut [0; 4]))
                });
                if let Some(k) = code {
                    d.input(Input::Key(k, 1));
                    d.input(Input::Key(k, 0));
                }
            }
        }
        "open" => {
            let mut p = rest.split(' ').map(String::from);
            let app = p.next().unwrap_or_default();
            d.launch(&app, &p.collect::<Vec<_>>());
        }
        "steward" => match serde_json::from_str(rest) {
            Ok(m) => d.hear(m),
            Err(e) => eprintln!("order: {e}"),
        },
        "lid" => d.input(Input::Lid(rest == "shut")),
        "shot" => d.shots.push(rest.into()),
        "quit" => d.quit = true,
        "" => {}
        _ => eprintln!("order: what is {verb:?}?"),
    }
}

/// What is on the desktop, and what programs there are in the Start menu.
fn watch_folders() -> i32 {
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
    for dir in [home().join("Desktop"), candor_core::installed::folder()] {
        let _ = std::fs::create_dir_all(&dir);
        let c = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).unwrap();
        unsafe { libc::inotify_add_watch(fd, c.as_ptr(), libc::IN_CREATE | libc::IN_CLOSE_WRITE | libc::IN_DELETE | libc::IN_MOVE | libc::IN_ONLYDIR) };
    }
    fd
}
