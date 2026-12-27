//! Music: plays a folder of songs, and says so if nobody can hear it.

use crate::files::natural;
use crate::pick::{Pick, Picked};
use crate::song::{About, Song, KINDS};
use candor_core::keys::Key;
use candor_core::proto::{Act, FromSteward, Link, ToSteward};
use candor_core::pulse::Player;
use candor_core::settings::home;
use candor_core::sound::{Key as Pressed, Sound, Step};
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::image::{from_bytes, Picture};
use candor_ui::text::{self, Font};
use candor_ui::ui::{app_tile, id_of, Align, Button, Ev, Kind, Ui};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Seconds of sound that the server keeps in hand. We sleep in between.
const AHEAD: f32 = 4.0;
/// Where the copy that is running already can be told of another song.
const DOOR: &str = "/run/user/music";
const COVER: i32 = 104;
const ROW: i32 = 40;

struct Entry {
    path: PathBuf,
    /// What it says about itself, or why it cannot be played. Read bit by bit.
    about: Option<Result<About, String>>,
}

impl Entry {
    fn title(&self) -> String {
        match &self.about {
            Some(Ok(About { title: Some(t), .. })) => t.clone(),
            _ => self.path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        }
    }
}

/// From this frame on, it is this song that is heard, starting at `at` seconds.
struct Part {
    from: i64,
    song: usize,
    at: f64,
}

pub struct Music {
    dir: PathBuf,
    list: Vec<Entry>,
    /// The one that is heard, or was last.
    now: Option<usize>,
    /// Seconds into it.
    pos: f64,
    playing: bool,
    player: Option<Player>,
    /// The one that is being decoded. It may be ahead of what is heard.
    song: Option<(usize, Song)>,
    /// It has another rate and begins when the last one was heard to the end.
    later: Option<(usize, Song)>,
    parts: VecDeque<Part>,
    cover: Option<Picture>,
    /// While the position is being dragged.
    drag: Option<f64>,
    shuffle: bool,
    repeat: bool,
    /// Songs in the order they are played.
    order: Vec<usize>,
    said: Option<String>,
    show_now: bool,
    pick: Option<Pick>,
    link: Option<Link>,
    sound: Option<Sound>,
    door: Option<UnixListener>,
    next: Instant,
}

fn songs(dir: &Path) -> Vec<Entry> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    v.retain(|p| p.extension().is_some_and(|e| KINDS.contains(&e.to_string_lossy().to_lowercase().as_str())));
    v.sort_by_cached_key(|p| natural(&p.file_name().unwrap_or_default().to_string_lossy()));
    v.into_iter().map(|path| Entry { path, about: None }).collect()
}

/// 3:05, or 1:02:09
fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn door() -> String {
    std::env::var("CANDOR_MUSIC").unwrap_or(DOOR.into())
}

impl Music {
    /// Two songs at once are no music: a copy that is running plays it.
    pub fn passed_on(args: &[String]) -> bool {
        let Ok(mut s) = UnixStream::connect(door()) else { return false };
        let path = args.first().map(|a| std::path::absolute(a).unwrap_or(a.into())).unwrap_or_default();
        s.write_all(path.as_os_str().as_encoded_bytes()).is_ok()
    }

    pub fn new(args: &[String]) -> Self {
        let _ = std::fs::remove_file(door());
        let door = UnixListener::bind(door()).ok();
        if let Some(d) = &door {
            let _ = d.set_nonblocking(true);
        }
        let mut m = Music {
            dir: PathBuf::new(),
            list: vec![],
            now: None,
            pos: 0.0,
            playing: false,
            player: None,
            song: None,
            later: None,
            parts: VecDeque::new(),
            cover: None,
            drag: None,
            shuffle: false,
            repeat: false,
            order: vec![],
            said: None,
            show_now: true,
            pick: None,
            link: Link::connect().ok(),
            sound: None,
            door,
            next: Instant::now(),
        };
        match args.first() {
            Some(a) => m.open(Path::new(a)),
            None => m.enter(&home().join("Music")),
        }
        m
    }

    fn enter(&mut self, dir: &Path) {
        self.dir = dir.into();
        self.list = songs(dir);
        self.now = None;
        self.cover = None;
        self.shuffled();
    }

    /// Play this file, and then the others in its folder.
    fn open(&mut self, path: &Path) {
        self.silence();
        if path.is_dir() {
            self.enter(path);
        } else {
            self.enter(path.parent().unwrap_or(Path::new("/")));
            if !self.list.iter().any(|e| e.path == path) {
                // whatever it is called
                self.list.insert(0, Entry { path: path.into(), about: None });
                self.shuffled();
            }
            if let Some(i) = self.list.iter().position(|e| e.path == path) {
                self.start(i, 0.0);
            }
        }
        self.show_now = true;
    }

    fn shuffled(&mut self) {
        self.order = (0..self.list.len()).collect();
        if self.shuffle {
            let mut seed = candor_core::clock::now() as u64 ^ (std::process::id() as u64) << 32 | 1;
            for i in (1..self.order.len()).rev() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                self.order.swap(i, (seed % (i as u64 + 1)) as usize);
            }
            // from here on, all the others come first
            if let Some(at) = self.now.and_then(|n| self.order.iter().position(|o| *o == n)) {
                self.order.swap(0, at);
            }
        }
    }

    fn after(&self, i: usize, by: i32) -> Option<usize> {
        let at = self.order.iter().position(|o| *o == i)? as i32 + by;
        let n = self.order.len() as i32;
        let at = if self.repeat { at.rem_euclid(n) } else { at };
        self.order.get(usize::try_from(at).ok()?).copied()
    }

    /// The next one that can be played.
    fn following(&mut self, mut i: usize, by: i32) -> Option<(usize, Song)> {
        for _ in 0..self.list.len() {
            i = self.after(i, by)?;
            if let Ok(s) = self.load(i) {
                return Some((i, s));
            }
        }
        None
    }

    fn load(&mut self, i: usize) -> Result<Song, String> {
        let s = Song::open(&self.list[i].path);
        self.list[i].about = Some(s.as_ref().map(|s| s.about.clone()).map_err(|e| e.clone()));
        s
    }

    // ---- playing ----

    fn silence(&mut self) {
        self.player = None;
        self.song = None;
        self.later = None;
        self.parts.clear();
        self.playing = false;
    }

    fn start(&mut self, i: usize, at: f64) {
        self.said = None;
        match self.load(i) {
            Ok(s) => self.begin(i, s, at),
            Err(e) => {
                self.silence();
                (self.now, self.pos) = (Some(i), 0.0);
                self.cover = None;
                self.said = Some(e);
            }
        }
    }

    fn begin(&mut self, i: usize, mut song: Song, at: f64) {
        let at = if at > 0.0 { song.jump(Duration::from_secs_f64(at)) } else { 0.0 };
        self.later = None;
        match &mut self.player {
            Some(p) if p.rate == song.rate && !p.gone() => p.flush(),
            _ => match Player::new("Music", &self.list[i].title(), song.rate, AHEAD) {
                Ok(p) => self.player = Some(p),
                Err(e) => {
                    self.silence();
                    (self.now, self.pos) = (Some(i), at);
                    self.said = Some(format!("Candor's sound server cannot be reached: {e}."));
                    return;
                }
            },
        }
        let p = self.player.as_mut().unwrap();
        if p.corked {
            p.cork(false);
        }
        self.parts = VecDeque::from([Part { from: p.written(), song: i, at }]);
        self.playing = true;
        self.pos = at;
        self.heard(i, &song);
        self.song = Some((i, song));
        self.feed();
        self.next = Instant::now() + Duration::from_millis(100);
    }

    /// This song can be heard from now on.
    fn heard(&mut self, i: usize, song: &Song) {
        self.now = Some(i);
        self.show_now = true;
        self.cover = song.cover.as_ref().and_then(|c| from_bytes(c).ok()).map(small);
        let title = match &song.about {
            About { artist: Some(a), title: Some(t), .. } => format!("{a} - {t}"),
            _ => self.list[i].title(),
        };
        if let Some(p) = &mut self.player {
            p.title(&title);
        }
    }

    /// Ask for the state of the sound while it matters. Otherwise there is only
    /// a line open for the music keys, and nobody is woken up every second.
    fn attend(&mut self) {
        if self.link.is_some() && self.playing == self.sound.is_some() {
            return;
        }
        self.link = Link::connect().ok();
        self.sound = None;
        if let Some(l) = self.link.as_mut().filter(|_| self.playing) {
            l.send(&ToSteward::Watch);
            self.sound = Some(Sound::default());
        }
    }

    /// Hand over as much as the server wants, but not all at once: somebody
    /// may be clicking.
    fn feed(&mut self) {
        let Some(p) = &mut self.player else { return };
        let Some((i, song)) = &mut self.song else { return };
        let n = p.room().min(p.rate as usize);
        if n > 0 {
            let data = song.read(n);
            p.write(&data);
        }
        if song.over() {
            let i = *i;
            self.song = None;
            let next = self.following(i, 1);
            let p = self.player.as_mut().unwrap();
            match next {
                Some((i, s)) if s.rate == p.rate => {
                    self.parts.push_back(Part { from: p.written(), song: i, at: 0.0 });
                    self.song = Some((i, s));
                }
                other => {
                    p.finish();
                    self.later = other;
                }
            }
        }
        if self.player.as_ref().is_some_and(|p| p.room() > 0) && self.song.is_some() {
            self.next = Instant::now();
        }
    }

    /// Where we are, by what the server says it has played.
    fn follow(&mut self) {
        let Some(p) = &mut self.player else { return };
        if !self.playing {
            return;
        }
        let pending = p.pending();
        p.ask_time();
        let Some(pending) = pending else { return };
        let at = p.written() as f64 - pending;
        let rate = p.rate as f64;
        let mut turned = false;
        while self.parts.len() > 1 && self.parts[1].from as f64 <= at {
            self.parts.pop_front();
            turned = true;
        }
        if let Some(part) = self.parts.front() {
            self.pos = part.at + ((at - part.from as f64) / rate).max(0.0);
            if turned {
                let i = part.song;
                match self.song.take() {
                    Some((j, s)) if i == j => {
                        self.heard(i, &s);
                        self.song = Some((j, s));
                    }
                    // a very short one, over already
                    other => {
                        self.song = other;
                        self.now = Some(i);
                        self.show_now = true;
                    }
                }
            }
        }
        if self.song.is_none() && pending < 1.0 {
            match self.later.take() {
                Some((i, s)) => {
                    self.player = None;
                    self.begin(i, s, 0.0);
                }
                None => {
                    self.silence();
                    self.pos = 0.0;
                }
            }
        }
    }

    fn pause(&mut self) {
        self.follow();
        self.playing = false;
        if let Some(p) = &mut self.player {
            p.cork(true);
        }
    }

    fn toggle(&mut self) {
        match (self.playing, self.now) {
            (true, _) => self.pause(),
            (false, Some(i)) => match &mut self.player {
                Some(p) if !p.gone() && !self.parts.is_empty() => {
                    p.cork(false);
                    p.ask_time();
                    self.playing = true;
                    self.next = Instant::now();
                }
                _ => self.start(i, self.pos),
            },
            (false, None) => {
                if let Some(i) = self.order.first().copied() {
                    self.start(i, 0.0);
                }
            }
        }
    }

    fn jump(&mut self, to: f64) {
        let Some(i) = self.now else { return };
        let to = to.max(0.0);
        if !self.playing {
            // from there when it goes on
            self.silence();
            self.pos = to.min(self.length().unwrap_or(to));
            return;
        }
        match self.song.take() {
            Some((j, s)) if i == j => self.begin(i, s, to),
            _ => self.start(i, to),
        }
    }

    fn step(&mut self, by: i32) {
        let Some(i) = self.now else { return self.toggle() };
        // back goes to the beginning first, as on every player there ever was
        if by < 0 && self.pos > 3.0 {
            return self.jump(0.0);
        }
        let playing = self.playing;
        if let Some((i, s)) = self.following(i, by) {
            if playing {
                self.begin(i, s, 0.0);
            } else {
                self.silence();
                self.pos = 0.0;
                self.heard(i, &s);
            }
        }
    }

    fn pressed(&mut self, k: Pressed) {
        match k {
            // Some headphones only ever say "play", and mean the button.
            Pressed::PlayPause | Pressed::Play => self.toggle(),
            // others say this by themselves when they are taken off
            Pressed::Pause if !self.playing => {}
            Pressed::Pause => self.pause(),
            Pressed::Next => self.step(1),
            Pressed::Previous => self.step(-1),
            Pressed::Stop => {
                self.silence();
                self.pos = 0.0;
            }
        }
    }

    fn length(&self) -> Option<f64> {
        match &self.list.get(self.now?)?.about {
            Some(Ok(a)) => a.seconds,
            _ => None,
        }
    }

    /// What keeps the song from being heard.
    fn obstacle(&self) -> Option<Step> {
        let s = self.sound.as_ref().filter(|s| self.playing && s.ready && self.pos > 0.5)?;
        let me = s.playing.iter().find(|p| p.key == "music")?;
        // Our own silence is part of the music.
        s.chain(me).into_iter().skip(1).find(|x| !x.ok)
    }

    // ---- the window ----

    fn seek_bar(&mut self, ui: &mut Ui, r: Rect) {
        let th = ui.th;
        let length = self.length();
        let mut line = r;
        let shown = self.drag.unwrap_or(self.pos);
        ui.text(line.cut_left(48), &clock(shown), Font::Ui, 13.0, th.dim, Align::Left);
        ui.text(line.cut_right(48), &length.map_or(String::new(), clock), Font::Ui, 13.0, th.dim, Align::Right);
        let track = rect(line.x, line.y + line.h / 2 - 3, line.w, 6);
        ui.cv.round_rect(track, 3, th.press);
        let Some(length) = length.filter(|_| self.now.is_some()) else { return };
        let id = id_of("position");
        let h = ui.hit(id, line);
        let there = ((ui.mouse.0 - track.x) as f64 / track.w.max(1) as f64).clamp(0.0, 1.0) * length;
        match ui.ev {
            Some(Ev::Down { button: Button::Left, .. }) if h.hover => self.drag = Some(there),
            Some(Ev::Move) if ui.mem.is_active(id) => self.drag = Some(there),
            Some(Ev::Up { button: Button::Left }) => {
                if let Some(to) = self.drag.take() {
                    self.jump(to);
                }
            }
            _ => {}
        }
        let x = (track.w as f64 * (self.drag.unwrap_or(self.pos) / length).clamp(0.0, 1.0)) as i32;
        ui.cv.round_rect(rect(track.x, track.y, x.max(6), 6), 3, th.accent);
        if h.hover || self.drag.is_some() {
            ui.cv.round_rect(rect(track.x + x - 7, track.y - 4, 14, 14), 7, th.accent);
        }
    }

    fn head(&mut self, ui: &mut Ui, mut r: Rect) {
        let th = ui.th;
        let c = r.cut_left(COVER).cut_top(COVER);
        match &self.cover {
            Some(p) => {
                let (w, h) = if p.w >= p.h { (COVER, COVER * p.h / p.w.max(1)) } else { (COVER * p.w / p.h.max(1), COVER) };
                ui.cv.image(c.centered(w.max(1), h.max(1)), &p.px, p.w, p.h);
            }
            None => app_tile(&mut ui.cv, c, "music"),
        }
        r.cut_left(16);
        r.cut_top(12);
        let (title, about) = match self.now.and_then(|i| self.list.get(i)) {
            Some(e) => (e.title(), e.about.clone().and_then(|a| a.ok()).unwrap_or_default()),
            None if self.list.is_empty() => ("No songs here".into(), About::default()),
            None => ("Ready to play".into(), About::default()),
        };
        for l in text::wrap(Font::Bold, 18.0, &title, r.w as f32).iter().take(2) {
            ui.text(r.cut_top(24), l, Font::Bold, 18.0, th.text, Align::Left);
        }
        r.cut_top(2);
        for l in [about.artist, about.album].into_iter().flatten() {
            ui.text(r.cut_top(20), &l, Font::Ui, 14.0, th.dim, Align::Left);
        }
    }

    fn buttons(&mut self, ui: &mut Ui, r: Rect) {
        let th = ui.th;
        let some = !self.list.is_empty();
        let mid = r.x + r.w / 2;
        let play = rect(mid - 23, r.y, 46, 46);
        let at = |x: i32| rect(mid + x - 18, r.y + 5, 36, 36);
        let id = id_of("play");
        let h = ui.row(id, play, true);
        ui.cv.round_rect(play, 23, if some { th.accent } else { th.press });
        if h.hover {
            ui.cv.round_rect(play, 23, th.hover);
        }
        ui.icon(play, if self.playing { "pause" } else { "play" }, 22, if some { th.on_accent } else { th.dim });
        if h.click && some {
            self.toggle();
        }
        if ui.icon_button(at(-56), "skip-back", "Previous", some) {
            self.step(-1);
        }
        if ui.icon_button(at(56), "skip-forward", "Next", some) {
            self.step(1);
        }
        for (x, ic, name, on) in [(-112, "shuffle", "In any order", self.shuffle), (112, "repeat", "Again and again", self.repeat)] {
            if on {
                ui.cv.round_rect(at(x), 8, th.soft);
            }
            if ui.icon_button(at(x), ic, name, some) {
                if x < 0 {
                    self.shuffle = !on;
                    self.shuffled();
                } else {
                    self.repeat = !on;
                }
            }
        }
    }

    fn songs(&mut self, ui: &mut Ui, r: Rect) {
        let th = ui.th;
        if let Some(i) = self.now.filter(|_| ui.drawing() && std::mem::take(&mut self.show_now)) {
            ui.scroll_to("songs", i as i32 * ROW, ROW, r.h);
        }
        let mut go = None;
        ui.scroll("songs", r, self.list.len() as i32 * ROW, |ui, a| {
            let first = ((r.y - a.y) / ROW).max(0) as usize;
            for (i, e) in self.list.iter().enumerate().skip(first).take((r.h / ROW + 2) as usize) {
                let c = rect(a.x, a.y + i as i32 * ROW, a.w, ROW).inset2(0, 1);
                let now = self.now == Some(i);
                if ui.item(id_of(("song", i)), c, now).click {
                    go = Some(i);
                }
                let mut w = c.inset2(12, 0);
                let mark = w.cut_left(28);
                if now {
                    ui.icon(mark.centered(18, 18), if self.playing { "volume-2" } else { "pause" }, 16, th.accent);
                } else {
                    ui.text(mark, &(i + 1).to_string(), Font::Ui, 13.0, th.dim, Align::Center);
                }
                w.cut_left(8);
                let about = e.about.as_ref().and_then(|a| a.as_ref().ok());
                let bad = matches!(e.about, Some(Err(_)));
                let length = if bad { "cannot play".into() } else { about.and_then(|a| a.seconds).map_or(String::new(), clock) };
                let lw = text::measure(Font::Ui, 13.0, &length).ceil() as i32;
                ui.text(w.cut_right(lw), &length, Font::Ui, 13.0, th.dim, Align::Right);
                w.cut_right(12);
                let title = e.title();
                if let Some(artist) = about.and_then(|a| a.artist.as_ref()) {
                    let tw = text::measure(if now { Font::Bold } else { Font::Ui }, 14.5, &title).ceil() as i32;
                    let room = (w.w - tw - 16).min(w.w / 3);
                    if room > 40 {
                        ui.text(w.cut_right(room), artist, Font::Ui, 13.0, th.dim, Align::Right);
                        w.cut_right(8);
                    }
                }
                ui.text(w, &title, if now { Font::Bold } else { Font::Ui }, 14.5, if bad { th.dim } else { th.text }, Align::Left);
            }
        });
        if let Some(i) = go {
            if self.now == Some(i) && self.player.is_some() {
                self.toggle();
            } else {
                self.start(i, 0.0);
            }
        }
    }
}

/// No larger than it is shown, or a few songs with large covers cost more
/// memory than everything else.
fn small(p: Picture) -> Picture {
    let most = COVER * 2;
    if p.w.max(p.h) <= most {
        return p;
    }
    let f = most as f32 / p.w.max(p.h) as f32;
    let (w, h) = (((p.w as f32 * f) as i32).max(1), ((p.h as f32 * f) as i32).max(1));
    let mut px = vec![0; (w * h) as usize];
    candor_ui::canvas::Canvas::new(&mut px, w, h).image(rect(0, 0, w, h), &p.px, p.w, p.h);
    Picture { px, w, h }
}

impl Drop for Music {
    fn drop(&mut self) {
        if self.door.is_some() {
            let _ = std::fs::remove_file(door());
        }
    }
}

impl App for Music {
    fn id(&self) -> &'static str {
        "music"
    }
    fn title(&self) -> String {
        match self.now.and_then(|i| self.list.get(i)) {
            Some(e) => format!("{} - Music", e.title()),
            None => "Music".into(),
        }
    }
    fn size(&self) -> (i32, i32) {
        (460, 600)
    }
    fn min_size(&self) -> (i32, i32) {
        (340, 340)
    }

    fn fds(&self) -> Vec<(RawFd, bool)> {
        let mut v = vec![];
        v.extend(self.player.as_ref().map(|p| (p.fd(), p.stuck())));
        v.extend(self.link.as_ref().map(|l| (l.fd(), false)));
        v.extend(self.door.as_ref().map(|d| (d.as_raw_fd(), false)));
        v
    }

    fn ready(&mut self) -> bool {
        let mut news = false;
        if let Some(p) = &mut self.player {
            p.listen();
            if p.gone() {
                let (at, playing) = (self.pos, self.playing);
                self.silence();
                self.pos = at;
                self.said = playing.then(|| "Candor's sound server stopped. Press play to go on.".into());
                return true;
            }
        }
        self.feed();
        let mut said = vec![];
        if let Some(l) = &mut self.link {
            l.flush();
            said = l.receive::<FromSteward>();
            if l.closed {
                self.link = None;
            }
        }
        for m in said {
            match m {
                FromSteward::State(s) => {
                    let before = self.obstacle();
                    self.sound = Some(s.sound);
                    news |= self.obstacle() != before;
                }
                FromSteward::Music(k) => {
                    self.pressed(k);
                    news = true;
                }
                _ => {}
            }
        }
        while let Some((mut s, _)) = self.door.as_ref().and_then(|d| d.accept().ok()) {
            let _ = s.set_nonblocking(false);
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            let mut path = String::new();
            let _ = s.read_to_string(&mut path);
            if !path.is_empty() {
                self.open(Path::new(&path));
            }
            // the steward knows who asks
            let me = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
            if let (Some(id), Some(l)) = (me.trim().rsplit('/').next(), &mut self.link) {
                l.send(&ToSteward::Do(Act::Show(id.into())));
            }
            news = true;
        }
        news
    }

    fn wait(&self) -> Option<Duration> {
        let unread = self.list.iter().any(|e| e.about.is_none());
        (self.playing || unread).then(|| if unread { Duration::ZERO } else { self.next.saturating_duration_since(Instant::now()) })
    }

    fn tick(&mut self) -> bool {
        let mut news = false;
        if self.playing && self.next <= Instant::now() {
            // twice a second is enough for a clock
            self.next = Instant::now() + Duration::from_millis(500);
            self.follow();
            self.feed();
            self.attend();
            news = true;
        }
        if let Some(i) = self.list.iter().position(|e| e.about.is_none()) {
            let _ = self.load(i);
            news |= i % 8 == 0 || i + 1 == self.list.len();
        }
        news
    }

    fn ui(&mut self, ui: &mut Ui) {
        let th = ui.th;
        self.attend();
        if self.pick.is_none() {
            let by = |k: &Key| match k {
                Key::Left => -5.0,
                Key::Right => 5.0,
                _ => 0.0,
            };
            match ui.key().filter(|k| !k.mods.alt && !k.mods.logo && !k.mods.ctrl).map(|k| k.key) {
                Some(Key::Char(' ')) if ui.mem.focus == 0 => self.toggle(),
                Some(k @ (Key::Left | Key::Right)) => self.jump(self.pos + by(&k)),
                Some(Key::PageDown) => self.step(1),
                Some(Key::PageUp) => self.step(-1),
                _ => {}
            }
            if ui.shortcut(Key::Char('o'), true, false) {
                self.pick = Some(Pick::open(&self.dir, KINDS));
            }
        }
        let mut r = ui.full();
        let top = r.cut_top(COVER + 32).inset(16);
        self.head(ui, top);
        self.seek_bar(ui, r.cut_top(28).inset2(16, 0));
        r.cut_top(6);
        self.buttons(ui, r.cut_top(46));
        r.cut_top(12);

        let stop = self.said.clone().map(|text| Step { ok: false, text, fix: None }).or_else(|| self.obstacle());
        if let Some(s) = stop {
            let label = s.fix.as_ref().map(|f| f.label.clone());
            let bw = label.as_ref().map_or(0, |l| Ui::button_width(l) + 12);
            let w = r.w - 32 - 28 - bw;
            let h = (text::wrap(Font::Ui, 13.5, &s.text, w as f32).len() as i32 * text::line_height(13.5) + 20).max(if bw > 0 { 48 } else { 0 });
            let c = r.cut_top(h).inset2(16, 0);
            ui.cv.round_rect(c, 10, th.busy_soft);
            ui.para(rect(c.x + 14, c.y + 10, w, h), &s.text, 13.5, th.text);
            if let (Some(l), Some(f)) = (label, s.fix) {
                if ui.button(rect(c.right() - bw, c.y + (h - 32) / 2, bw - 12, 32), &l, Kind::Main) {
                    if let Some(k) = &mut self.link {
                        k.send(&ToSteward::Do(f.act));
                        k.send(&ToSteward::Watch);
                    }
                }
            }
            r.cut_top(12);
        }

        ui.line(r.cut_top(1));
        let mut bar = r.cut_top(44).inset2(16, 6);
        if ui.button_with(bar.cut_right(90), Some("folder-open"), "Open", Kind::Quiet, true) {
            self.pick = Some(Pick::open(&self.dir, KINDS));
        }
        let name = self.dir.file_name().map_or("This PC".into(), |n| n.to_string_lossy().into_owned());
        let n = self.list.len();
        ui.text(bar, &format!("{name}, {n} {}", if n == 1 { "song" } else { "songs" }), Font::Bold, 13.5, th.dim, Align::Left);
        if self.list.is_empty() {
            ui.para(r.inset2(16, 8), "Put songs into the Music folder and they are here the next time. Or open one from anywhere: the others in its folder come along.", 14.0, th.dim);
        }
        self.songs(ui, r.inset2(4, 0));

        if let Some(p) = &mut self.pick {
            match p.ui(ui) {
                Some(Picked::Path(p)) => {
                    self.pick = None;
                    self.open(&p);
                }
                Some(Picked::Cancelled) => self.pick = None,
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_read_like_on_any_player() {
        assert_eq!([0.0, 65.9, 600.0, 3729.0].map(super::clock), ["0:00", "1:05", "10:00", "1:02:09"]);
    }
}
