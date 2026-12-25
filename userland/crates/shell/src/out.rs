//! Getting finished pictures onto the screen.

use candor_ui::geom::{rect, Rect};
use drm::buffer::{Buffer, DrmFourcc};
use drm::control::{connector, crtc, dumbbuffer::DumbBuffer, framebuffer, ClipRect, Device as _, Mode, ModeTypeFlags, PageFlipFlags};
use std::fs::File;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};

pub trait Screen {
    fn size(&self) -> (i32, i32);
    /// Show the parts of `px` inside `rects`, which are all that changed.
    fn present(&mut self, px: &[u32], rects: &[Rect]);
    /// False while the last picture is still on its way.
    fn ready(&self) -> bool {
        true
    }
    fn fd(&self) -> Option<RawFd> {
        None
    }
    fn event(&mut self) {}
    /// The screen forgot what it showed, for example after sleep.
    fn restore(&mut self) {}
}

/// No screen at all: for tests and for working on the desktop.
pub struct Headless(pub i32, pub i32);

impl Screen for Headless {
    fn size(&self) -> (i32, i32) {
        (self.0, self.1)
    }
    fn present(&mut self, _: &[u32], _: &[Rect]) {}
}

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Card {}
impl drm::control::Device for Card {}

struct Page {
    fb: framebuffer::Handle,
    px: &'static mut [u8],
    pitch: usize,
    /// Changes shown on the other page but not here yet.
    behind: Vec<Rect>,
}

pub struct Kms {
    card: Card,
    crtc: crtc::Handle,
    conn: connector::Handle,
    mode: Mode,
    w: i32,
    h: i32,
    pages: [Page; 2],
    front: usize,
    flipping: bool,
    /// The driver cannot flip; draw straight onto the visible page.
    single: bool,
}

impl Kms {
    pub fn open() -> Result<Kms, String> {
        let mut last = "no graphics device was found".to_string();
        let mut cards: Vec<_> = std::fs::read_dir("/dev/dri")
            .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains("card")).collect())
            .unwrap_or_default();
        cards.sort();
        for path in cards {
            match File::options().read(true).write(true).open(&path) {
                Ok(f) => match Kms::start(Card(f)) {
                    Ok(k) => return Ok(k),
                    Err(e) => last = format!("{}: {e}", path.display()),
                },
                Err(e) => last = format!("{}: {e}", path.display()),
            }
        }
        Err(last)
    }

    fn start(card: Card) -> Result<Kms, String> {
        let say = |what: &str| {
            let what = what.to_string();
            move |e: std::io::Error| format!("{what}: {e}")
        };
        let res = card.resource_handles().map_err(say("resources"))?;
        for c in res.connectors() {
            let Ok(info) = card.get_connector(*c, true) else { continue };
            if info.state() != connector::State::Connected || info.modes().is_empty() {
                continue;
            }
            let mode = *info
                .modes()
                .iter()
                .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
                .unwrap_or(&info.modes()[0]);
            let crtc = info
                .encoders()
                .iter()
                .filter_map(|e| card.get_encoder(*e).ok())
                .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
                .next()
                .ok_or("nothing can drive the screen")?;
            let (w, h) = mode.size();
            let mut pages = Vec::new();
            for _ in 0..2 {
                let db = card.create_dumb_buffer((w as u32, h as u32), DrmFourcc::Xrgb8888, 32).map_err(say("buffer"))?;
                let fb = card.add_framebuffer(&db, 24, 32).map_err(say("framebuffer"))?;
                let pitch = db.pitch() as usize;
                // Kept for as long as the desktop runs.
                let db: &'static mut DumbBuffer = Box::leak(Box::new(db));
                let map = card.map_dumb_buffer(db).map_err(say("map"))?;
                let map = Box::leak(Box::new(map));
                map.as_mut().fill(0);
                pages.push(Page { fb, px: map.as_mut(), pitch, behind: vec![rect(0, 0, w as i32, h as i32)] });
            }
            let pages: [Page; 2] = pages.try_into().ok().unwrap();
            card.set_crtc(crtc, Some(pages[0].fb), (0, 0), &[*c], Some(mode)).map_err(say("mode"))?;
            return Ok(Kms { card, crtc, conn: *c, mode, w: w as i32, h: h as i32, pages, front: 0, flipping: false, single: false });
        }
        Err("no screen is connected".into())
    }
}

impl Screen for Kms {
    fn size(&self) -> (i32, i32) {
        (self.w, self.h)
    }

    fn present(&mut self, px: &[u32], rects: &[Rect]) {
        let back = if self.single { self.front } else { 1 - self.front };
        for p in &mut self.pages {
            p.behind.extend_from_slice(rects);
        }
        let all = rect(0, 0, self.w, self.h);
        let page = &mut self.pages[back];
        let list = std::mem::take(&mut page.behind);
        for r in &list {
            let r = r.intersect(&all);
            for y in r.y..r.bottom() {
                let s = &px[(y * self.w + r.x) as usize..(y * self.w + r.right()) as usize];
                let d = y as usize * page.pitch + r.x as usize * 4;
                let bytes = unsafe { std::slice::from_raw_parts(s.as_ptr().cast::<u8>(), s.len() * 4) };
                page.px[d..d + bytes.len()].copy_from_slice(bytes);
            }
        }
        let fb = page.fb;
        if !self.single {
            match self.card.page_flip(self.crtc, fb, PageFlipFlags::EVENT, None) {
                Ok(()) => {
                    self.flipping = true;
                    self.front = back;
                    return;
                }
                Err(e) => {
                    eprintln!("desktop: page flips do not work here ({e}); drawing directly");
                    self.single = true;
                    self.front = back;
                    let _ = self.card.set_crtc(self.crtc, Some(fb), (0, 0), &[self.conn], Some(self.mode));
                }
            }
        }
        let clips: Vec<ClipRect> = list
            .iter()
            .map(|r| r.intersect(&all))
            .filter(|r| !r.is_empty())
            .take(200)
            .map(|r| ClipRect::new(r.x as u16, r.y as u16, r.right() as u16, r.bottom() as u16))
            .collect();
        let _ = self.card.dirty_framebuffer(fb, &clips);
    }

    fn ready(&self) -> bool {
        !self.flipping
    }

    fn fd(&self) -> Option<RawFd> {
        Some(self.card.0.as_raw_fd())
    }

    fn event(&mut self) {
        if let Ok(events) = self.card.receive_events() {
            for e in events {
                if matches!(e, drm::control::Event::PageFlip(_)) {
                    self.flipping = false;
                }
            }
        }
    }

    fn restore(&mut self) {
        self.flipping = false;
        for p in &mut self.pages {
            p.behind = vec![rect(0, 0, self.w, self.h)];
        }
        let _ = self.card.set_crtc(self.crtc, Some(self.pages[self.front].fb), (0, 0), &[self.conn], Some(self.mode));
    }
}
