//! Getting finished pictures onto the screens: finding out which there are,
//! switching them on, and showing on each its part of the desktop.

use candor_core::screens::{port, About, Mode};
use candor_ui::geom::{rect, Rect};
use drm::buffer::{Buffer, DrmFourcc};
use drm::control::dumbbuffer::{DumbBuffer, DumbMapping};
use drm::control::{connector, crtc, framebuffer, ClipRect, Device as _, ModeFlags, ModeTypeFlags, PageFlipFlags};
use std::fs::File;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A screen that is connected, on or off.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub port: String,
    pub built_in: bool,
    /// What it can show over this connection.
    pub modes: Vec<Mode>,
    /// Which of these it asks for.
    pub own: Mode,
    /// What it shows best, whatever the connection allows. None: it does not say.
    pub best: Option<Mode>,
}

pub trait Output {
    /// All screens that are connected now.
    fn look(&mut self) -> Vec<Found>;
    /// Switch these on and all others off. What each shows then, or why it stays dark.
    fn light(&mut self, want: &[(String, Mode)]) -> Vec<Result<Mode, String>>;
    /// Which part of the whole picture each screen shows.
    fn show(&mut self, what: &[(String, Rect)]);
    /// Show the parts of `px`, `w` wide, inside `rects`, which are all that changed.
    fn present(&mut self, px: &[u32], w: i32, rects: &[Rect]);
    /// False while the last picture is still on its way.
    fn ready(&self) -> bool {
        true
    }
    fn fds(&self) -> Vec<RawFd> {
        vec![]
    }
    /// True if a screen may have come or gone.
    fn event(&mut self) -> bool {
        false
    }
    /// The screens forgot what they showed, for example after sleep.
    fn restore(&mut self) {}
}

/// No screens at all: for tests and for working on the desktop.
#[derive(Clone, Default)]
pub struct Headless(pub Vec<Found>);

impl Headless {
    pub fn plug(&mut self, id: &str, sizes: &str) {
        let modes: Vec<Mode> = sizes
            .split(',')
            .filter_map(|s| s.split_once('x'))
            .filter_map(|(w, h)| Some(Mode { w: w.parse().ok()?, h: h.parse().ok()?, mhz: 60_000 }))
            .collect();
        self.unplug(id);
        let Some(own) = modes.first().copied() else { return };
        let built_in = id == "laptop";
        let (name, port) = if built_in { ("This PC's own screen".into(), "built in") } else { (id.replace('_', " "), "HDMI") };
        self.0.push(Found { id: id.into(), name, port: port.into(), built_in, modes, own, best: Some(own) });
    }

    pub fn unplug(&mut self, id: &str) {
        self.0.retain(|f| f.id != id);
    }
}

impl Output for Headless {
    fn look(&mut self) -> Vec<Found> {
        self.0.clone()
    }
    fn light(&mut self, want: &[(String, Mode)]) -> Vec<Result<Mode, String>> {
        want.iter().map(|w| Ok(w.1)).collect()
    }
    fn show(&mut self, _: &[(String, Rect)]) {}
    fn present(&mut self, _: &[u32], _: i32, _: &[Rect]) {}
}

struct Card(File, PathBuf);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Card {}
impl drm::control::Device for Card {}

/// A picture that a graphics card can show.
struct Page {
    card: Rc<Card>,
    fb: framebuffer::Handle,
    /// Both come from a `Box`, and go back into one.
    db: *mut DumbBuffer,
    map: *mut DumbMapping<'static>,
    pitch: usize,
    /// Changes shown on the other page but not here yet.
    behind: Vec<Rect>,
}

impl Page {
    fn new(card: &Rc<Card>, w: i32, h: i32) -> std::io::Result<Page> {
        let buf = card.create_dumb_buffer((w as u32, h as u32), DrmFourcc::Xrgb8888, 32)?;
        let fb = match card.add_framebuffer(&buf, 24, 32) {
            Ok(fb) => fb,
            Err(e) => {
                let _ = card.destroy_dumb_buffer(buf);
                return Err(e);
            }
        };
        let pitch = buf.pitch() as usize;
        let db = Box::into_raw(Box::new(buf));
        match card.map_dumb_buffer(unsafe { &mut *db }) {
            Ok(mut m) => {
                m.as_mut().fill(0);
                Ok(Page { card: card.clone(), fb, db, map: Box::into_raw(Box::new(m)), pitch, behind: vec![rect(0, 0, w, h)] })
            }
            Err(e) => {
                let _ = card.destroy_framebuffer(fb);
                let _ = card.destroy_dumb_buffer(*unsafe { Box::from_raw(db) });
                Err(e)
            }
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        // the mapping first, as it borrows from the buffer
        drop(unsafe { Box::from_raw(self.map) });
        let _ = self.card.destroy_framebuffer(self.fb);
        let _ = self.card.destroy_dumb_buffer(*unsafe { Box::from_raw(self.db) });
    }
}

/// A screen that is on.
struct Head {
    id: String,
    card: Rc<Card>,
    crtc: crtc::Handle,
    conn: connector::Handle,
    mode: drm::control::Mode,
    w: i32,
    h: i32,
    /// The part of the desktop it shows. If that has another size, it is made to fit.
    source: Rect,
    /// Two if there is memory for them, or else one that is drawn on while it is seen.
    pages: Vec<Page>,
    front: usize,
    /// The last picture is not to be seen yet, and since when.
    flipping: Option<Instant>,
    /// The screen was away or lost the signal, and needs a new one even if
    /// nothing else changes.
    lost: bool,
}

/// A connector with a screen at its end.
struct End {
    /// What the kernel calls it, such as HDMI-A-1.
    plug: String,
    card: Rc<Card>,
    conn: connector::Handle,
    found: Found,
    modes: Vec<(Mode, drm::control::Mode)>,
    /// Which parts of the graphics card can feed it, the present one first.
    crtcs: Vec<crtc::Handle>,
}

pub struct Kms {
    cards: Vec<Rc<Card>>,
    ends: Vec<End>,
    heads: Vec<Head>,
    /// Where the kernel says that something was plugged in.
    news: Option<OwnedFd>,
}

impl Kms {
    pub fn open() -> Result<Kms, String> {
        let mut k = Kms { cards: vec![], ends: vec![], heads: vec![], news: hear_kernel() };
        k.find_cards()?;
        Ok(k)
    }

    fn find_cards(&mut self) -> Result<(), String> {
        let mut last = "no graphics device was found".to_string();
        let mut paths: Vec<_> = std::fs::read_dir("/dev/dri")
            .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains("card")).collect())
            .unwrap_or_default();
        paths.sort();
        for path in paths {
            if self.cards.iter().any(|c| c.1 == path) {
                continue;
            }
            match File::options().read(true).write(true).open(&path) {
                Ok(f) => {
                    let c = Card(f, path);
                    // some only compute, and have no screens
                    match c.resource_handles() {
                        Ok(r) if !r.crtcs().is_empty() => self.cards.push(Rc::new(c)),
                        Ok(_) => {}
                        Err(e) => last = format!("{}: {e}", c.1.display()),
                    }
                }
                Err(e) => last = format!("{}: {e}", path.display()),
            }
        }
        if self.cards.is_empty() { Err(last) } else { Ok(()) }
    }

    fn ends_of(card: &Rc<Card>) -> Vec<End> {
        let Ok(res) = card.resource_handles() else { return vec![] };
        let node = card.1.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut v = vec![];
        for c in res.connectors() {
            let Ok(info) = card.get_connector(*c, true) else { continue };
            if info.state() != connector::State::Connected || info.modes().is_empty() {
                continue;
            }
            let plug = format!("{}-{}", info.interface().as_str(), info.interface_id());
            let about = std::fs::read(format!("/sys/class/drm/{node}-{plug}/edid")).ok().and_then(|b| About::read(&b));
            let (port, built_in) = port(&plug);
            let mut modes: Vec<(Mode, drm::control::Mode)> = vec![];
            for m in info.modes() {
                // half pictures flicker, and nobody has to have them
                if m.flags().contains(ModeFlags::INTERLACE) {
                    continue;
                }
                let k = plain(m);
                if !modes.iter().any(|(o, _)| (o.w, o.h, o.hz()) == (k.w, k.h, k.hz())) {
                    modes.push((k, *m));
                }
            }
            let own = info.modes().iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED)).unwrap_or(&info.modes()[0]);
            let own = modes.iter().map(|m| m.0).find(|k| *k == plain(own)).or(modes.first().map(|m| m.0));
            let Some(own) = own else { continue };
            let encoders: Vec<_> = info.encoders().iter().filter_map(|e| card.get_encoder(*e).ok()).collect();
            let now = info.current_encoder().and_then(|e| card.get_encoder(e).ok()).and_then(|e| e.crtc());
            let mut crtcs: Vec<_> = now.into_iter().collect();
            for c in encoders.iter().flat_map(|e| res.filter_crtcs(e.possible_crtcs())) {
                if !crtcs.contains(&c) {
                    crtcs.push(c);
                }
            }
            v.push(End {
                plug: plug.clone(),
                card: card.clone(),
                conn: *c,
                found: Found {
                    id: about.as_ref().map_or(plug.clone(), |a| a.id.clone()),
                    name: match &about {
                        _ if built_in => "This PC's own screen".into(),
                        Some(a) => a.name.clone(),
                        None => format!("Screen at {port}"),
                    },
                    port: port.into(),
                    built_in,
                    modes: modes.iter().map(|m| m.0).collect(),
                    own,
                    best: about.and_then(|a| a.best),
                },
                modes,
                crtcs,
            });
        }
        v
    }

    /// Try to switch one on. What it shows then may be less than was asked for.
    fn start(end: &End, crtc: crtc::Handle, want: Mode) -> Result<Head, String> {
        // if the card cannot do as much, then with less
        let mut list: Vec<_> = end.modes.iter().filter(|m| (m.0.w * m.0.h, m.0.mhz) <= (want.w * want.h, want.mhz)).copied().collect();
        list.sort_by_key(|m| std::cmp::Reverse((m.0 == want, m.0.w * m.0.h, m.0.mhz)));
        let mut last = "it has nothing to show".to_string();
        for (m, mode) in list.into_iter().take(12) {
            let first = match Page::new(&end.card, m.w, m.h) {
                Ok(p) => p,
                Err(e) => {
                    last = format!("the graphics card has no memory for it ({e})");
                    continue;
                }
            };
            if let Err(e) = end.card.set_crtc(crtc, Some(first.fb), (0, 0), &[end.conn], Some(mode)) {
                last = e.to_string();
                continue;
            }
            let mut pages = vec![first];
            pages.extend(Page::new(&end.card, m.w, m.h));
            let source = rect(0, 0, m.w, m.h);
            return Ok(Head { id: end.found.id.clone(), card: end.card.clone(), crtc, conn: end.conn, mode, w: m.w, h: m.h, source, pages, front: 0, flipping: None, lost: false });
        }
        Err(last)
    }
}

fn plain(m: &drm::control::Mode) -> Mode {
    let (w, h) = m.size();
    let (_, _, all_w) = m.hsync();
    let (_, _, all_h) = m.vsync();
    let all = all_w as u64 * all_h as u64;
    let mhz = if all == 0 { m.vrefresh() * 1000 } else { (m.clock() as u64 * 1_000_000 / all) as u32 };
    Mode { w: w as i32, h: h as i32, mhz }
}

/// The kernel says that this screen gets no signal any more, which happens
/// with DisplayPort, and leaves it to us to begin again.
fn broken(card: &Card, conn: connector::Handle) -> bool {
    let Ok(all) = card.get_properties(conn) else { return false };
    let (names, values) = all.as_props_and_values();
    names.iter().zip(values).any(|(n, v)| *v == 1 && card.get_property(*n).is_ok_and(|p| p.name().to_bytes() == b"link-status"))
}

/// The kernel's messages about devices.
fn hear_kernel() -> Option<OwnedFd> {
    unsafe {
        let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, libc::NETLINK_KOBJECT_UEVENT);
        if fd < 0 {
            return None;
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let mut a: libc::sockaddr_nl = std::mem::zeroed();
        (a.nl_family, a.nl_groups) = (libc::AF_NETLINK as _, 1);
        let ok = libc::bind(fd.as_raw_fd(), (&raw const a).cast(), std::mem::size_of_val(&a) as _) == 0;
        ok.then_some(fd)
    }
}

/// Give each end a feeder of its own, if there are enough. The order counts:
/// those that come first go first.
fn feed(ends: &[&[crtc::Handle]]) -> Vec<Option<crtc::Handle>> {
    fn give(ends: &[&[crtc::Handle]], i: usize, tried: &mut Vec<crtc::Handle>, of: &mut Vec<Option<crtc::Handle>>) -> bool {
        // one that nobody has, so that no other screen has to blink
        if let Some(c) = ends[i].iter().find(|c| !of.contains(&Some(**c))) {
            of[i] = Some(*c);
            return true;
        }
        for c in ends[i] {
            if tried.contains(c) {
                continue;
            }
            tried.push(*c);
            let holder = of.iter().position(|o| o.as_ref() == Some(c));
            if holder.is_none_or(|h| give(ends, h, tried, of)) {
                of[i] = Some(*c);
                return true;
            }
        }
        false
    }
    let mut of = vec![None; ends.len()];
    for i in 0..ends.len() {
        // whoever moves to another feeder leaves the first one free
        give(ends, i, &mut vec![], &mut of);
    }
    of
}

/// Where a picture of this size goes on a screen of that size.
fn fit(source: Rect, w: i32, h: i32) -> Rect {
    if (source.w, source.h) == (w, h) {
        return rect(0, 0, w, h);
    }
    let k = (w as f32 / source.w as f32).min(h as f32 / source.h as f32);
    rect(0, 0, w, h).centered(((source.w as f32 * k).round() as i32).min(w), ((source.h as f32 * k).round() as i32).min(h))
}

impl Head {
    /// What changed on the desktop, on this screen.
    fn mine(&self, rects: &[Rect]) -> Vec<Rect> {
        let to = fit(self.source, self.w, self.h);
        let same = (to.w, to.h) == (self.source.w, self.source.h);
        let part = |r: &Rect| {
            let r = r.intersect(&self.source).translate(-self.source.x, -self.source.y);
            if r.is_empty() || same {
                return r.translate(to.x, to.y);
            }
            // rounded away from the middle, so that nothing old stays at the edge
            let x = |v: i32, up: i32| to.x + ((v as i64 * to.w as i64 + up as i64) / self.source.w as i64) as i32;
            let y = |v: i32, up: i32| to.y + ((v as i64 * to.h as i64 + up as i64) / self.source.h as i64) as i32;
            let (x0, y0) = (x(r.x, 0) - 1, y(r.y, 0) - 1);
            let (x1, y1) = (x(r.right(), self.source.w - 1) + 1, y(r.bottom(), self.source.h - 1) + 1);
            rect(x0, y0, x1 - x0, y1 - y0).intersect(&to)
        };
        rects.iter().map(part).filter(|r| !r.is_empty()).collect()
    }

    fn present(&mut self, px: &[u32], stride: i32, rects: &[Rect]) {
        let mine = self.mine(rects);
        if mine.is_empty() && self.pages[self.front].behind.is_empty() {
            return;
        }
        for p in &mut self.pages {
            p.behind.extend_from_slice(&mine);
        }
        let back = (self.front + 1) % self.pages.len();
        let list = std::mem::take(&mut self.pages[back].behind);
        for r in &list {
            self.draw(back, px, stride, *r);
        }
        let fb = self.pages[back].fb;
        if self.pages.len() > 1 {
            match self.card.page_flip(self.crtc, fb, PageFlipFlags::EVENT, None) {
                Ok(()) => {
                    self.flipping = Some(Instant::now());
                    self.front = back;
                    return;
                }
                Err(e) => {
                    eprintln!("desktop: page flips do not work on {} ({e}); drawing directly", self.id);
                    self.pages.swap(0, back);
                    self.front = 0;
                    let _ = self.card.set_crtc(self.crtc, Some(fb), (0, 0), &[self.conn], Some(self.mode));
                    self.pages.truncate(1);
                }
            }
        }
        let clips: Vec<ClipRect> =
            list.iter().take(200).map(|r| ClipRect::new(r.x as u16, r.y as u16, r.right() as u16, r.bottom() as u16)).collect();
        let _ = self.card.dirty_framebuffer(fb, &clips);
    }

    fn draw(&mut self, page: usize, px: &[u32], stride: i32, r: Rect) {
        let to = fit(self.source, self.w, self.h);
        let (s, p) = (self.source, &self.pages[page]);
        let bytes = unsafe { &mut *p.map }.as_mut();
        let mut line = |x: i32, y: i32, from: &[u32]| {
            let d = y as usize * p.pitch + x as usize * 4;
            let from = unsafe { std::slice::from_raw_parts(from.as_ptr().cast::<u8>(), from.len() * 4) };
            bytes[d..d + from.len()].copy_from_slice(from);
        };
        // at the sides of a picture that has another shape
        if !to.covers(&r) {
            let black = vec![0u32; r.w as usize];
            (r.y..r.bottom()).for_each(|y| line(r.x, y, &black));
        }
        let r = r.intersect(&to);
        if r.is_empty() {
            return;
        }
        if (to.w, to.h) == (s.w, s.h) {
            for y in r.y..r.bottom() {
                let at = ((y - to.y + s.y) * stride + r.x - to.x + s.x) as usize;
                line(r.x, y, &px[at..at + r.w as usize]);
            }
            return;
        }
        let across = steps(to.x, to.w, s.w, r.x, r.w);
        let down = steps(to.y, to.h, s.h, r.y, r.h);
        let mut row = vec![0u32; r.w as usize];
        for (y, (y0, y1, fy)) in (r.y..).zip(&down) {
            let at = |y: i32| &px[((y + s.y) * stride + s.x) as usize..][..s.w as usize];
            let (a, b) = (at(*y0), at(*y1));
            for (o, (x0, x1, fx)) in row.iter_mut().zip(&across) {
                let (x0, x1) = (*x0 as usize, *x1 as usize);
                *o = blend(blend(a[x0], a[x1], *fx), blend(b[x0], b[x1], *fx), *fy);
            }
            line(r.x, y, &row);
        }
    }
}

/// For each place from `from` on: the two it lies between, and how near it is to the second.
fn steps(start: i32, len: i32, of: i32, from: i32, n: i32) -> Vec<(i32, i32, u32)> {
    let k = of as f32 / len as f32;
    (from..from + n)
        .map(|i| {
            let v = ((i - start) as f32 + 0.5) * k - 0.5;
            let a = v.floor();
            ((a as i32).clamp(0, of - 1), (a as i32 + 1).clamp(0, of - 1), ((v - a) * 256.0) as u32)
        })
        .collect()
}

/// `f` of 256 parts of `b`, the rest `a`.
fn blend(a: u32, b: u32, f: u32) -> u32 {
    let two = |m: u32, s: u32| ((a >> s & m) * (256 - f) + (b >> s & m) * f) >> 8 & m;
    two(0xff00ff, 0) | (two(0xff, 8) << 8)
}

impl Output for Kms {
    fn look(&mut self) -> Vec<Found> {
        let _ = self.find_cards();
        self.cards.retain(|c| c.1.exists());
        self.ends = self.cards.iter().flat_map(Kms::ends_of).collect();
        for h in &mut self.heads {
            h.lost |= !self.ends.iter().any(|e| Rc::ptr_eq(&e.card, &h.card) && e.conn == h.conn) || broken(&h.card, h.conn);
        }
        // two of the same kind that do not know their number
        for i in 1..self.ends.len() {
            if self.ends[..i].iter().any(|e| e.found.id == self.ends[i].found.id) {
                let e = &mut self.ends[i];
                e.found.id = format!("{}@{}", e.found.id, e.plug);
            }
        }
        self.ends.iter().map(|e| e.found.clone()).collect()
    }

    fn light(&mut self, want: &[(String, Mode)]) -> Vec<Result<Mode, String>> {
        let ends: Vec<Option<&End>> = want.iter().map(|w| self.ends.iter().find(|e| e.found.id == w.0)).collect();
        // each card has its own feeders
        let mut of = vec![None; want.len()];
        for c in &self.cards {
            let its: Vec<usize> = (0..want.len()).filter(|i| ends[*i].is_some_and(|e| Rc::ptr_eq(&e.card, c))).collect();
            let fed = feed(&its.iter().map(|i| &ends[*i].unwrap().crtcs[..]).collect::<Vec<_>>());
            for (i, f) in its.iter().zip(fed) {
                of[*i] = f;
            }
        }
        let stays = |h: &Head| {
            !h.lost && (0..want.len()).any(|i| ends[i].is_some_and(|e| Rc::ptr_eq(&e.card, &h.card) && e.conn == h.conn && of[i] == Some(h.crtc)) && plain(&h.mode) == want[i].1)
        };
        let (stay, go): (Vec<Head>, Vec<Head>) = std::mem::take(&mut self.heads).into_iter().partition(stays);
        self.heads = stay;
        for h in go {
            let _ = h.card.set_crtc(h.crtc, None, (0, 0), &[], None);
        }
        let mut out = vec![];
        for (i, (id, mode)) in want.iter().enumerate() {
            let Some(e) = ends[i] else {
                out.push(Err("it is not there any more".into()));
                continue;
            };
            if let Some(h) = self.heads.iter_mut().find(|h| Rc::ptr_eq(&h.card, &e.card) && h.conn == e.conn) {
                h.id.clone_from(id);
                out.push(Ok(*mode));
                continue;
            }
            let Some(crtc) = of[i] else {
                let n = e.card.resource_handles().map_or(0, |r| r.crtcs().len());
                out.push(Err(format!("The graphics card can feed {n} {} at a time.", if n == 1 { "screen" } else { "screens" })));
                continue;
            };
            out.push(match Kms::start(e, crtc, *mode) {
                Ok(h) => {
                    let m = plain(&h.mode);
                    self.heads.push(h);
                    Ok(m)
                }
                Err(e) => {
                    eprintln!("desktop: {id} stays dark: {e}");
                    Err(format!("The graphics card refuses to feed it: {e}."))
                }
            });
        }
        out
    }

    fn show(&mut self, what: &[(String, Rect)]) {
        for h in &mut self.heads {
            if let Some((_, r)) = what.iter().find(|w| w.0 == h.id) {
                if h.source != *r {
                    h.source = *r;
                    let all = rect(0, 0, h.w, h.h);
                    h.pages.iter_mut().for_each(|p| p.behind = vec![all]);
                }
            }
        }
    }

    fn present(&mut self, px: &[u32], w: i32, rects: &[Rect]) {
        for h in &mut self.heads {
            h.present(px, w, rects);
        }
    }

    fn ready(&self) -> bool {
        // some never say that they are done, and nobody should wait for ever
        !self.heads.iter().any(|h| h.flipping.is_some_and(|t| t.elapsed() < Duration::from_millis(1000)))
    }

    fn fds(&self) -> Vec<RawFd> {
        self.cards.iter().map(|c| c.0.as_raw_fd()).chain(self.news.as_ref().map(|n| n.as_raw_fd())).collect()
    }

    fn event(&mut self) -> bool {
        for c in &self.cards {
            let mut p = libc::pollfd { fd: c.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut p, 1, 0) } < 1 || p.revents & libc::POLLIN == 0 {
                continue;
            }
            for e in c.receive_events().into_iter().flatten() {
                if let drm::control::Event::PageFlip(e) = e {
                    self.heads.iter_mut().filter(|h| Rc::ptr_eq(&h.card, c) && h.crtc == e.crtc).for_each(|h| h.flipping = None);
                }
            }
        }
        let Some(n) = &self.news else { return false };
        let (mut b, mut changed) = ([0u8; 8192], false);
        loop {
            let n = unsafe { libc::recv(n.as_raw_fd(), b.as_mut_ptr().cast(), b.len(), 0) };
            if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOBUFS) {
                changed = true; // some were lost: look, to be sure
                continue;
            }
            if n <= 0 {
                return changed;
            }
            changed |= b[..n as usize].split(|c| *c == 0).any(|l| l == b"SUBSYSTEM=drm");
        }
    }

    fn restore(&mut self) {
        for h in &mut self.heads {
            h.flipping = None;
            let all = rect(0, 0, h.w, h.h);
            h.pages.iter_mut().for_each(|p| p.behind = vec![all]);
            let _ = h.card.set_crtc(h.crtc, Some(h.pages[h.front].fb), (0, 0), &[h.conn], Some(h.mode));
            h.lost = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_gets_a_feeder_if_there_are_enough() {
        let c = |n: u32| crtc::Handle::from(std::num::NonZeroU32::new(n).unwrap());
        let (a, b) = (c(1), c(2));
        // the first could take either, the second only that one
        assert_eq!(feed(&[&[a, b], &[a]]), [Some(b), Some(a)]);
        assert_eq!(feed(&[&[a], &[a]]), [Some(a), None]);
        assert_eq!(feed(&[&[a, b], &[a, b], &[a, b]]), [Some(a), Some(b), None]);
    }

    #[test]
    fn the_same_picture_fits_on_another_screen() {
        assert_eq!(fit(rect(0, 0, 1366, 768), 1366, 768), rect(0, 0, 1366, 768));
        assert_eq!(fit(rect(40, 0, 1366, 768), 1024, 768), rect(0, 96, 1024, 576));
        assert_eq!(fit(rect(0, 0, 1280, 1024), 1920, 1080), rect(285, 0, 1350, 1080));
        // every dot of the source is asked for somewhere, and none outside it
        let s = steps(0, 1024, 1366, 0, 1024);
        assert!(s.iter().all(|(a, b, f)| *a >= 0 && *b < 1366 && *f < 256));
        assert_eq!((s[0].0, s[1023].1), (0, 1365));
    }

    #[test]
    fn mixing_two_dots() {
        assert_eq!(blend(0x102030, 0x102030, 77), 0x102030);
        assert_eq!(blend(0x000000, 0xffffff, 128), 0x7f7f7f);
        assert_eq!(blend(0x123456, 0xffffff, 0), 0x123456);
    }
}
