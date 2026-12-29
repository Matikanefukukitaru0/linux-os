//! Terminal: a shell in a window.

use candor_core::keys::{Key, KeyPress};
use candor_core::program::{self, Run};
use candor_core::proto::Link;
use candor_core::settings::home;
use candor_core::why::Level;
use candor_core::windows;
use candor_ui::canvas::rgb;
use candor_ui::client::App;
use candor_ui::geom::{rect, Rect};
use candor_ui::text::{self, Font};
use candor_ui::ui::{entry, id_of, Button, Cursor, Ev, Kind, Ui};
use std::collections::VecDeque;
use std::ffi::CString;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use vte::{Params, Parser, Perform};

const SIZE: f32 = 15.0;
/// Around the text.
const EDGE: i32 = 8;
const HISTORY: usize = 5000;
const BACK: u32 = 0x151A23;
const FORE: u32 = 0xE4E8EF;
const PALETTE: [u32; 16] = [
    0x2A313D, 0xE5644E, 0x64C48B, 0xE9B44C, 0x6E9BFF, 0xC58AF0, 0x56C3CF, 0xC9D1DC, 0x64708A, 0xFF8C78, 0x8BE0AC, 0xFFD27F, 0x9DBBFF,
    0xDDB3FF, 0x85E3EC, 0xFFFFFF,
];

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fore: Option<u32>,
    back: Option<u32>,
    bold: bool,
    dim: bool,
    under: bool,
    invert: bool,
}
const PLAIN: Style = Style { fore: None, back: None, bold: false, dim: false, under: false, invert: false };

#[derive(Clone, Copy, PartialEq)]
struct Cell {
    c: char,
    s: Style,
}
const EMPTY: Cell = Cell { c: ' ', s: PLAIN };

/// The screen as programs see it.
struct Grid {
    w: usize,
    h: usize,
    lines: Vec<Vec<Cell>>,
    history: VecDeque<Vec<Cell>>,
    /// The other screen, while a full-screen program has this one.
    other: Option<(Vec<Vec<Cell>>, (usize, usize))>,
    x: usize,
    y: usize,
    saved: (usize, usize, Style),
    style: Style,
    region: (usize, usize),
    /// The next letter goes on the next line.
    wrap: bool,
    show_cursor: bool,
    app_keys: bool,
    bracketed: bool,
    line_drawing: bool,
    title: String,
    reply: Vec<u8>,
}

impl Grid {
    fn new(w: usize, h: usize) -> Grid {
        Grid {
            w,
            h,
            lines: vec![vec![EMPTY; w]; h],
            history: VecDeque::new(),
            other: None,
            x: 0,
            y: 0,
            saved: (0, 0, PLAIN),
            style: PLAIN,
            region: (0, h - 1),
            wrap: false,
            show_cursor: true,
            app_keys: false,
            bracketed: false,
            line_drawing: false,
            title: String::new(),
            reply: vec![],
        }
    }

    fn blank(&self) -> Cell {
        Cell { c: ' ', s: Style { back: self.style.back, ..PLAIN } }
    }

    fn resize(&mut self, w: usize, h: usize) {
        if (w, h) == (self.w, self.h) {
            return;
        }
        // lines leave at the top and come back from there
        while self.lines.len() > h {
            if self.y + 1 < self.lines.len() {
                self.lines.pop();
            } else {
                let l = self.lines.remove(0);
                if self.other.is_none() {
                    self.history.push_back(l);
                }
                self.y = self.y.saturating_sub(1);
            }
        }
        while self.lines.len() < h {
            match self.history.pop_back().filter(|_| self.other.is_none()) {
                Some(l) => {
                    self.lines.insert(0, l);
                    self.y += 1;
                }
                None => self.lines.push(vec![EMPTY; w]),
            }
        }
        for l in &mut self.lines {
            l.resize(w, EMPTY);
        }
        if let Some((o, _)) = &mut self.other {
            o.resize(h, vec![EMPTY; w]);
            o.iter_mut().for_each(|l| l.resize(w, EMPTY));
        }
        (self.w, self.h, self.region, self.wrap) = (w, h, (0, h - 1), false);
        self.x = self.x.min(w - 1);
        self.y = self.y.min(h - 1);
    }

    fn scroll_up(&mut self, n: usize) {
        let (a, b) = self.region;
        for _ in 0..n.min(b - a + 1) {
            let l = self.lines.remove(a);
            if a == 0 && self.other.is_none() {
                self.history.push_back(l);
                if self.history.len() > HISTORY {
                    self.history.pop_front();
                }
            }
            self.lines.insert(b, vec![self.blank(); self.w]);
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let (a, b) = self.region;
        for _ in 0..n.min(b - a + 1) {
            self.lines.remove(b);
            self.lines.insert(a, vec![self.blank(); self.w]);
        }
    }

    fn down(&mut self) {
        if self.y == self.region.1 {
            self.scroll_up(1);
        } else if self.y + 1 < self.h {
            self.y += 1;
        }
        self.wrap = false;
    }

    fn go(&mut self, x: usize, y: usize) {
        self.x = x.min(self.w - 1);
        self.y = y.min(self.h - 1);
        self.wrap = false;
    }

    fn alternate(&mut self, on: bool) {
        if on && self.other.is_none() {
            let fresh = vec![vec![EMPTY; self.w]; self.h];
            self.other = Some((std::mem::replace(&mut self.lines, fresh), (self.x, self.y)));
        } else if !on {
            if let Some((l, at)) = self.other.take() {
                self.lines = l;
                self.go(at.0, at.1);
            }
        }
    }

    fn colours(&mut self, p: &[u16]) {
        let mut i = 0;
        let palette = |n: u16| -> u32 {
            match n {
                0..=15 => PALETTE[n as usize],
                16..=231 => {
                    let n = n as u32 - 16;
                    let v = |k: u32| if k == 0 { 0 } else { 55 + k * 40 };
                    v(n / 36) << 16 | v(n / 6 % 6) << 8 | v(n % 6)
                }
                _ => (8 + (n.min(255) as u32 - 232) * 10) * 0x010101,
            }
        };
        if p.is_empty() {
            self.style = PLAIN;
        }
        while i < p.len() {
            let s = &mut self.style;
            match p[i] {
                0 => *s = PLAIN,
                1 => s.bold = true,
                2 => s.dim = true,
                4 => s.under = true,
                7 => s.invert = true,
                22 => (s.bold, s.dim) = (false, false),
                24 => s.under = false,
                27 => s.invert = false,
                n @ 30..=37 => s.fore = Some(PALETTE[n as usize - 30]),
                39 => s.fore = None,
                n @ 40..=47 => s.back = Some(PALETTE[n as usize - 40]),
                49 => s.back = None,
                n @ 90..=97 => s.fore = Some(PALETTE[n as usize - 82]),
                n @ 100..=107 => s.back = Some(PALETTE[n as usize - 92]),
                n @ (38 | 48) => {
                    let c = match p.get(i + 1) {
                        Some(5) => {
                            let c = p.get(i + 2).map(|c| palette(*c));
                            i += 2;
                            c
                        }
                        Some(2) if p.len() > i + 4 => {
                            let c = p[i + 2..i + 5].iter().fold(0, |a, v| a << 8 | (*v as u32 & 255));
                            i += 4;
                            Some(c)
                        }
                        _ => None,
                    };
                    if n == 38 {
                        s.fore = c;
                    } else {
                        s.back = c;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

impl Perform for Grid {
    fn print(&mut self, c: char) {
        let c = if self.line_drawing {
            match c {
                'q' => '─', 'x' => '│', 'l' => '┌', 'k' => '┐', 'm' => '└', 'j' => '┘', 't' => '├', 'u' => '┤', 'n' => '┼', 'w' => '┬', 'v' => '┴',
                c => c,
            }
        } else {
            c
        };
        if self.wrap {
            self.x = 0;
            self.down();
        }
        self.lines[self.y][self.x] = Cell { c, s: self.style };
        if self.x + 1 < self.w {
            self.x += 1;
        } else {
            self.wrap = true;
        }
    }

    fn execute(&mut self, b: u8) {
        match b {
            8 => {
                self.x = self.x.saturating_sub(1);
                self.wrap = false;
            }
            9 => self.go((self.x / 8 + 1) * 8, self.y),
            10..=12 => self.down(),
            13 => self.go(0, self.y),
            14 => self.line_drawing = true,
            15 => self.line_drawing = false,
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, inter: &[u8], _: bool, action: char) {
        let p: Vec<u16> = params.iter().flat_map(|s| s.iter().copied()).collect();
        let n = |i: usize| p.get(i).copied().unwrap_or(0).max(1) as usize;
        let raw = p.first().copied().unwrap_or(0);
        let (x, y) = (self.x, self.y);
        match (inter, action) {
            ([], 'A') => self.go(x, y.saturating_sub(n(0))),
            ([], 'B' | 'e') => self.go(x, y + n(0)),
            ([], 'C' | 'a') => self.go(x + n(0), y),
            ([], 'D') => self.go(x.saturating_sub(n(0)), y),
            ([], 'E') => self.go(0, y + n(0)),
            ([], 'F') => self.go(0, y.saturating_sub(n(0))),
            ([], 'G' | '`') => self.go(n(0) - 1, y),
            ([], 'd') => self.go(x, n(0) - 1),
            ([], 'H' | 'f') => self.go(n(1) - 1, n(0) - 1),
            ([], 'J') => {
                let b = self.blank();
                match raw {
                    0 => {
                        self.lines[y][x..].fill(b);
                        self.lines[y + 1..].iter_mut().for_each(|l| l.fill(b));
                    }
                    1 => {
                        self.lines[..y].iter_mut().for_each(|l| l.fill(b));
                        self.lines[y][..=x].fill(b);
                    }
                    2 => self.lines.iter_mut().for_each(|l| l.fill(b)),
                    3 => self.history.clear(),
                    _ => {}
                }
            }
            ([], 'K') => {
                let b = self.blank();
                match raw {
                    0 => self.lines[y][x..].fill(b),
                    1 => self.lines[y][..=x].fill(b),
                    _ => self.lines[y].fill(b),
                }
            }
            ([], 'L' | 'M') if (self.region.0..=self.region.1).contains(&y) => {
                let old = std::mem::replace(&mut self.region.0, y);
                if action == 'L' {
                    self.scroll_down(n(0));
                } else {
                    // lines deleted here do not belong in the history
                    for _ in 0..n(0).min(self.region.1 - y + 1) {
                        self.lines.remove(y);
                        self.lines.insert(self.region.1, vec![self.blank(); self.w]);
                    }
                }
                self.region.0 = old;
            }
            ([], 'P') => {
                let k = n(0).min(self.w - x);
                let b = self.blank();
                self.lines[y].drain(x..x + k);
                self.lines[y].resize(self.w, b);
            }
            ([], '@') => {
                let b = self.blank();
                for _ in 0..n(0).min(self.w - x) {
                    self.lines[y].insert(x, b);
                }
                self.lines[y].truncate(self.w);
            }
            ([], 'X') => {
                let (b, end) = (self.blank(), (x + n(0)).min(self.w));
                self.lines[y][x..end].fill(b);
            }
            ([], 'S') => self.scroll_up(n(0)),
            ([], 'T') => self.scroll_down(n(0)),
            ([], 'm') => self.colours(&p),
            ([], 'r') => {
                let bottom = if p.len() > 1 && p[1] > 0 { p[1] as usize } else { self.h }.min(self.h);
                if n(0) < bottom {
                    self.region = (n(0) - 1, bottom - 1);
                }
                self.go(0, 0);
            }
            ([], 's') => self.saved = (x, y, self.style),
            ([], 'u') => {
                let s = self.saved;
                self.go(s.0, s.1);
                self.style = s.2;
            }
            ([], 'n') if raw == 6 => self.reply.extend(format!("\x1b[{};{}R", y + 1, x + 1).bytes()),
            ([], 'n') if raw == 5 => self.reply.extend(b"\x1b[0n"),
            ([], 'c') => self.reply.extend(b"\x1b[?6c"),
            ([b'?'], 'h' | 'l') => {
                let on = action == 'h';
                for m in p {
                    match m {
                        1 => self.app_keys = on,
                        25 => self.show_cursor = on,
                        47 | 1047 | 1049 => self.alternate(on),
                        2004 => self.bracketed = on,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, inter: &[u8], _: bool, b: u8) {
        match (inter, b) {
            ([], b'7') => self.saved = (self.x, self.y, self.style),
            ([], b'8') => {
                let s = self.saved;
                self.go(s.0, s.1);
                self.style = s.2;
            }
            ([], b'D') => self.down(),
            ([], b'E') => {
                self.x = 0;
                self.down();
            }
            ([], b'M') => {
                if self.y == self.region.0 {
                    self.scroll_down(1);
                } else {
                    self.go(self.x, self.y.saturating_sub(1));
                }
            }
            ([], b'c') => {
                let h = std::mem::take(&mut self.history);
                *self = Grid::new(self.w, self.h);
                self.history = h;
            }
            ([b'('], b'0') => self.line_drawing = true,
            ([b'('], _) => self.line_drawing = false,
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, p: &[&[u8]], _: bool) {
        if p.len() > 1 && matches!(p[0], b"0" | b"2") {
            self.title = String::from_utf8_lossy(p[1]).chars().take(200).collect();
        }
    }
}

pub struct Terminal {
    g: Grid,
    parser: Parser,
    fd: RawFd,
    pid: i32,
    ended: bool,
    /// Lines scrolled back.
    back: usize,
    /// Selection: from and to, as absolute line and column.
    mark: Option<((usize, usize), (usize, usize))>,
    menu: Option<(i32, i32)>,
    out: Vec<u8>,
    /// It is here for one program from a file, not for a shell.
    once: Option<Once>,
}

const HERE: &str = "Open a terminal here";

struct Once {
    name: String,
    path: PathBuf,
    how: Run,
    /// What else is on its command line.
    more: Vec<String>,
    /// Tells how it ended, which its output does not.
    watch: RawFd,
    /// Tells when nothing that it started is left either.
    rest: RawFd,
    /// Stay with what it started after its own end.
    stay: bool,
    spoke: bool,
    /// How it ended: signal and code, in words, and how bad that is.
    end: Option<(Option<i32>, i32, String, Level)>,
}

/// Stand between a terminal and the program in it. Linux tells everything in a
/// terminal to end as soon as the program that opened it does. But some
/// programs start themselves anew, for example after an update, and others only
/// start the real one. So this holds on to the terminal until all are gone.
/// Returns in the process that is to become the program, or false if there is no
/// room for it. For between fork and exec.
unsafe fn hold(end: RawFd) -> bool {
    let keys = [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM];
    unsafe {
        keys.iter().for_each(|s| _ = libc::signal(*s, libc::SIG_IGN));
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1);
        let program = libc::fork();
        if program < 0 {
            return false;
        }
        if program == 0 {
            keys.iter().for_each(|s| _ = libc::signal(*s, libc::SIG_DFL));
            return true;
        }
        libc::dup2(end, 3);
        libc::syscall(libc::SYS_close_range, 4, u32::MAX, 0);
        let mut over = false;
        loop {
            let mut s = 0i32;
            let pid = libc::waitpid(-1, &mut s, 0);
            over |= pid == program;
            if over && pid > 0 {
                libc::write(3, (&raw const s).cast(), 4);
            } else if pid < 0 && *libc::__errno_location() == libc::ECHILD {
                libc::_exit(0);
            }
        }
    }
}

impl Terminal {
    pub fn new(args: &[String]) -> Self {
        let dir = args.first().cloned().unwrap_or(home().to_string_lossy().into_owned());
        Self::start("/bin/sh", &["-sh".into()], &dir, &[], None).0
    }

    /// Run a program in the folder that it is in.
    pub fn program(path: &Path, how: &Run, more: &[String]) -> Self {
        let mut args = program::command(path, how);
        args.extend(more.iter().cloned());
        let dir = program::folder(path, how).to_string_lossy().into_owned();
        let mut env = vec![];
        if let Run::Windows(_) = how {
            env = windows::environment();
        }
        if let Run::Inside(folder) = how {
            // what an AppImage is told about itself
            let file = path.to_string_lossy().into_owned();
            env = vec![("APPIMAGE", file.clone()), ("ARGV0", file), ("APPDIR", folder.clone()), ("OWD", dir.clone())];
        }
        let mut end_of = [-1; 2];
        unsafe { libc::pipe2(end_of.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
        let (mut t, errno) = Self::start(&args[0], &args, &dir, &env, Some(end_of[1]));
        unsafe { libc::close(end_of[1]) };
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let rest = unsafe { libc::syscall(libc::SYS_pidfd_open, t.pid, 0) } as RawFd;
        let end = (errno != 0).then(|| (None, 127, format!("“{name}” could not be started. {}", program::refused(errno)), Level::Trouble));
        if errno != 0 {
            unsafe { libc::waitpid(t.pid, std::ptr::null_mut(), 0) };
        }
        t.once = Some(Once { name, path: path.into(), how: how.clone(), more: more.to_vec(), watch: end_of[0], rest, stay: false, spoke: false, end });
        t
    }

    /// Also returns why the program could not be started, or 0. With `end`,
    /// that is where to write how it ended, see `hold`.
    fn start(file: &str, args: &[String], dir: &str, more: &[(&str, String)], end: Option<RawFd>) -> (Self, i32) {
        let c = |s: &str| CString::new(s).unwrap_or_default();
        let mut fd = -1;
        let size = libc::winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 };
        let (file, dir) = (c(file), c(dir));
        let args: Vec<CString> = args.iter().map(|a| c(a)).collect();
        let args: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).chain([std::ptr::null()]).collect();
        let env: Vec<CString> = std::env::vars()
            .filter(|(k, _)| k != "TERM" && !more.iter().any(|m| m.0 == k))
            .chain([("TERM".to_string(), "xterm-256color".to_string())])
            .chain(more.iter().map(|(k, v)| (k.to_string(), v.clone())))
            .filter_map(|(k, v)| CString::new(format!("{k}={v}")).ok())
            .collect();
        let env: Vec<*const libc::c_char> = env.iter().map(|e| e.as_ptr()).chain([std::ptr::null()]).collect();
        // closes by itself once the program runs, and otherwise says why not
        let mut trouble = [-1; 2];
        unsafe { libc::pipe2(trouble.as_mut_ptr(), libc::O_CLOEXEC) };
        let mut errno = 0i32;
        let pid = unsafe {
            let pid = libc::forkpty(&mut fd, std::ptr::null_mut(), std::ptr::null_mut(), &raw const size as *mut _);
            if pid == 0 {
                if end.is_none_or(|end| hold(end)) {
                    libc::chdir(dir.as_ptr());
                    libc::execve(file.as_ptr(), args.as_ptr(), env.as_ptr());
                }
                let e = *libc::__errno_location();
                libc::write(trouble[1], (&raw const e).cast(), 4);
                libc::_exit(127);
            }
            if pid < 0 {
                errno = *libc::__errno_location();
            }
            libc::close(trouble[1]);
            libc::read(trouble[0], (&raw mut errno).cast(), 4);
            libc::close(trouble[0]);
            libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            pid
        };
        (Terminal { g: Grid::new(80, 24), parser: Parser::new(), fd, pid, ended: pid < 0, back: 0, mark: None, menu: None, out: vec![], once: None }, errno)
    }

    /// The program has ended.
    pub fn over(&self) -> bool {
        self.once.as_ref().is_some_and(|o| o.end.is_some())
    }

    /// It has ended, and nothing was wrong.
    pub fn went_well(&self) -> bool {
        self.once.as_ref().is_some_and(|o| matches!(o.end, Some((None, 0, ..))))
    }

    /// The program has written something.
    pub fn spoke(&self) -> bool {
        self.once.as_ref().is_some_and(|o| o.spoke)
    }

    /// It reads the keyboard key by key, as text programs that fill the
    /// whole window do.
    pub fn wants_keys(&self) -> bool {
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        unsafe { libc::tcgetattr(self.fd, &mut t) == 0 && t.c_lflag & libc::ICANON == 0 }
    }

    /// The last lines on screen, without the breaks.
    fn last_words(&self) -> String {
        let l: Vec<String> = self.g.lines.iter().map(|l| l.iter().map(|c| c.c).collect::<String>()).filter(|l| !l.trim().is_empty()).collect();
        l[l.len().saturating_sub(12)..].iter().map(|l| if l.ends_with(' ') { format!("{} ", l.trim_end()) } else { l.clone() }).collect()
    }

    /// Everything it said that is still there.
    fn all_words(&self) -> String {
        let line = |l: &Vec<Cell>| {
            let l: String = l.iter().map(|c| c.c).collect();
            // one that is full goes on in the next
            if l.ends_with(' ') { l.trim_end().to_string() + "\n" } else { l }
        };
        self.g.history.iter().chain(&self.g.lines).map(line).collect()
    }

    /// What it started may crash long after its own end.
    fn collect_rest(&mut self) {
        let Some(o) = self.once.as_mut().filter(|o| o.stay) else { return };
        let Some((None, 0, ..)) = o.end else { return };
        let mut s = 0i32;
        while unsafe { libc::read(o.watch, (&raw mut s).cast(), 4) } == 4 {
            let signal = libc::WIFSIGNALED(s).then(|| libc::WTERMSIG(s));
            if matches!(signal, Some(libc::SIGSEGV | libc::SIGBUS | libc::SIGABRT | libc::SIGTRAP | libc::SIGILL | libc::SIGFPE)) {
                let (text, level) = program::ended(&o.name, &o.path, signal, 0, !o.spoke);
                o.end = Some((signal, 0, text, level));
                return;
            }
        }
    }

    fn collect(&mut self) {
        let Some(o) = self.once.as_mut().filter(|o| o.end.is_none()) else { return };
        let mut s = 0i32;
        match unsafe { libc::read(o.watch, (&raw mut s).cast(), 4) } {
            4 => {}
            // whoever should have said it has been ended itself
            0 => _ = unsafe { libc::waitpid(self.pid, &mut s, 0) },
            _ => return,
        }
        if !o.stay {
            unsafe { libc::kill(self.pid, libc::SIGKILL) };
        }
        let signal = libc::WIFSIGNALED(s).then(|| libc::WTERMSIG(s));
        let mut code = libc::WEXITSTATUS(s);
        let for_windows = matches!(o.how, Run::Windows(_));
        let mut hint = None;
        if signal.is_some() || code != 0 {
            hint = program::hint(&if for_windows { self.all_words() } else { self.last_words() });
        }
        let Some(o) = &self.once else { return };
        if hint.is_none() && matches!(o.how, Run::Windows(k) if !k.console) {
            // There, whoever has windows can end with any number, and nobody minds.
            code = 0;
        }
        let (mut text, level) = program::ended(&o.name, &o.path, signal, code, !o.spoke);
        if let Some(h) = hint {
            text = format!("“{}” could not go on. {h}", o.name);
        }
        if let Some(o) = &mut self.once {
            o.end = Some((signal, code, text, level));
        }
    }

    /// Whether to stay with what it started once it has ended itself. If not,
    /// all of that is told that the terminal is gone, as when one is closed.
    pub fn stay(&mut self, stay: bool) {
        let over = self.over();
        if let Some(o) = &mut self.once {
            o.stay = stay;
            if over && !stay {
                unsafe { libc::kill(self.pid, libc::SIGKILL) };
            }
        }
    }

    /// It ended, but something that it started has not.
    pub fn left_something(&self) -> bool {
        let Some(Once { end: Some(_), rest, .. }) = &self.once else { return false };
        let mut p = libc::pollfd { fd: *rest, events: libc::POLLIN, revents: 0 };
        unsafe { libc::poll(&mut p, 1, 0) == 0 }
    }

    /// End the way the program did, for the steward to see and explain.
    pub fn leave_likewise(&mut self) -> ! {
        let Some(Once { path, end: Some((signal, code, text, level)), .. }) = &self.once else { std::process::exit(0) };
        // a Windows program is followed by pages of numbers when it fails
        let all = self.all_words();
        let known = all.lines().find(|l| program::hint(l).is_some()).filter(|_| *code != 0);
        let said = self.g.lines.iter().rev().map(|l| l.iter().map(|c| c.c).collect::<String>()).find(|l| !l.trim().is_empty());
        if !path.exists() && *level == Level::Trouble {
            eprintln!("{text}");
        } else if let Some(l) = known {
            eprintln!("{l}");
        } else if let Some(l) = said {
            eprintln!("{}", l.trim());
        }
        if let Some(s) = signal {
            unsafe {
                libc::signal(*s, libc::SIG_DFL);
                libc::raise(*s);
            }
        }
        std::process::exit(*code)
    }

    /// The strip that says how the program ended.
    fn verdict(&mut self, ui: &mut Ui, r: Rect) {
        let th = ui.th;
        let Some(Once { path, how, more, end: Some((_, _, text, level)), .. }) = &self.once else { return };
        let fine = *level == Level::Good;
        ui.cv.fill(r, if fine { th.back } else { th.level_soft(*level) });
        let mut r = r.inset2(12, 10);
        let mut b = r.cut_right(Ui::button_width("Close"));
        if ui.button(b.cut_top(34), "Close", Kind::Main) || ui.shortcut(Key::Escape, false, false) {
            ui.close();
        }
        r.cut_right(8);
        let mut b = r.cut_right(Ui::button_width("Run again"));
        let again = ui.button(b.cut_top(34), "Run again", Kind::Normal);
        if *level == Level::Busy {
            // most of these want to be told what to do, and that takes a terminal
            r.cut_right(8);
            let mut b = r.cut_right(Ui::button_width(HERE));
            if ui.button(b.cut_top(34), HERE, Kind::Normal) {
                let dir = path.parent().unwrap_or(Path::new("/")).to_string_lossy().into_owned();
                crate::files::launch(&mut Link::connect().ok(), "terminal", &[dir]);
            }
        }
        r.cut_right(12);
        let i = r.cut_left(28);
        ui.icon(rect(i.x, i.y, 20, 34), if fine { "circle-check" } else { "triangle-alert" }, 18, th.level(*level));
        let lines = text::wrap(Font::Ui, 14.0, text, r.w as f32).len() as i32;
        r.cut_top(((34 - lines * text::line_height(14.0)) / 2).max(0));
        ui.para(r, text, 14.0, th.text);
        if again {
            let (path, how, more) = (path.clone(), how.clone(), more.clone());
            let (w, h) = (self.g.w, self.g.h);
            let (watch, rest) = self.once.as_ref().map_or((-1, -1), |o| (o.watch, o.rest));
            for fd in [self.fd, watch, rest] {
                unsafe { libc::close(fd) };
            }
            *self = Terminal::program(&path, &how, &more);
            self.g.resize(w, h);
            self.tell_size();
        }
    }

    fn tell_size(&self) {
        let s = libc::winsize { ws_row: self.g.h as u16, ws_col: self.g.w as u16, ws_xpixel: 0, ws_ypixel: 0 };
        unsafe { libc::ioctl(self.fd, libc::TIOCSWINSZ as _, &s) };
    }

    fn send(&mut self, b: &[u8]) {
        // a paste can be larger than the kernel takes at once
        self.out.extend_from_slice(b);
        self.push();
    }

    fn push(&mut self) {
        while !self.out.is_empty() {
            let n = unsafe { libc::write(self.fd, self.out.as_ptr().cast(), self.out.len()) };
            if n <= 0 {
                return;
            }
            self.out.drain(..n as usize);
        }
    }

    fn line(&self, i: usize) -> &[Cell] {
        let h = self.g.history.len();
        if i < h { &self.g.history[i] } else { &self.g.lines[(i - h).min(self.g.h - 1)] }
    }

    fn picked(&self) -> Option<String> {
        let (a, b) = self.mark.map(|(a, b)| (a.min(b), a.max(b))).filter(|(a, b)| a != b)?;
        let mut out = String::new();
        for i in a.0..=b.0 {
            let l = self.line(i);
            let from = if i == a.0 { a.1 } else { 0 };
            let to = if i == b.0 { b.1 } else { l.len() };
            let t: String = l[from.min(l.len())..to.min(l.len())].iter().map(|c| c.c).collect();
            if i > a.0 {
                out.push('\n');
            }
            out += if i == b.0 { &t } else { t.trim_end() };
        }
        Some(out)
    }

    fn key(&mut self, k: &KeyPress) {
        let m = k.mods;
        let app = self.g.app_keys;
        let arrow = |c: char| {
            let code = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
            if code > 1 {
                format!("\x1b[1;{code}{c}")
            } else if app {
                format!("\x1bO{c}")
            } else {
                format!("\x1b[{c}")
            }
        };
        let s = match k.key {
            Key::Enter => "\r".into(),
            Key::Backspace => "\x7f".into(),
            Key::Tab => if m.shift { "\x1b[Z" } else { "\t" }.into(),
            Key::Escape => "\x1b".into(),
            Key::Up => arrow('A'),
            Key::Down => arrow('B'),
            Key::Right => arrow('C'),
            Key::Left => arrow('D'),
            Key::Home => arrow('H'),
            Key::End => arrow('F'),
            Key::Insert => "\x1b[2~".into(),
            Key::Delete => "\x1b[3~".into(),
            Key::PageUp => "\x1b[5~".into(),
            Key::PageDown => "\x1b[6~".into(),
            Key::F(n @ 1..=4) => format!("\x1bO{}", (b'P' + n - 1) as char),
            Key::F(n) => format!("\x1b[{}~", [15, 17, 18, 19, 20, 21, 23, 24].get(n as usize - 5).unwrap_or(&24)),
            Key::Char(c) if m.ctrl && !m.altgr && c.is_ascii() => ((c.to_ascii_lowercase() as u8 & 0x1f) as char).to_string(),
            _ => match &k.text {
                Some(t) if m.alt => format!("\x1b{t}"),
                Some(t) => t.clone(),
                None => return,
            },
        };
        self.back = 0;
        self.mark = None;
        self.send(s.as_bytes());
    }

    fn paste(&mut self, t: &str) {
        let t = t.replace("\r\n", "\r").replace('\n', "\r");
        // the shell can tell pasted text from typed, and must not be fooled
        let t = t.replace('\x1b', "");
        if self.g.bracketed {
            self.send(format!("\x1b[200~{t}\x1b[201~").as_bytes());
        } else {
            self.send(t.as_bytes());
        }
    }
}

impl App for Terminal {
    fn id(&self) -> &'static str {
        if self.once.is_some() { "program" } else { "terminal" }
    }
    fn title(&self) -> String {
        if let Some(o) = &self.once {
            return o.name.clone();
        }
        if self.g.title.is_empty() { "Terminal".into() } else { format!("{} - Terminal", self.g.title) }
    }
    fn size(&self) -> (i32, i32) {
        // room for the 80 letters a line that programs expect
        ((text::measure(Font::Mono, SIZE, "M") * 80.0).ceil() as i32 + 2 * EDGE, 460)
    }
    fn fds(&self) -> Vec<(RawFd, bool)> {
        let mut v = if self.ended { vec![] } else { vec![(self.fd, !self.out.is_empty())] };
        v.extend(self.once.iter().filter(|o| o.end.is_none() || o.stay).map(|o| (if o.end.is_none() { o.watch } else { o.rest }, false)));
        v
    }
    fn ready(&mut self) -> bool {
        self.push();
        let mut b = [0u8; 65536];
        let mut any = false;
        // a program that never stops talking must not keep the window from drawing
        for _ in 0..16 {
            let n = unsafe { libc::read(self.fd, b.as_mut_ptr().cast(), b.len()) };
            if n > 0 {
                if let Some(o) = &mut self.once {
                    o.spoke = true;
                }
                self.parser.advance(&mut self.g, &b[..n as usize]);
                any = true;
            } else {
                if n == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EIO) {
                    self.ended = true;
                    any = true;
                }
                break;
            }
        }
        let r = std::mem::take(&mut self.g.reply);
        if !r.is_empty() {
            self.send(&r);
        }
        if !self.over() {
            self.collect();
            any |= self.over();
        } else {
            self.collect_rest();
        }
        any
    }
    fn closing(&mut self) -> bool {
        if !self.over() {
            unsafe { libc::kill(-self.pid, libc::SIGHUP) };
        }
        true
    }

    fn ui(&mut self, ui: &mut Ui) {
        if self.ended && self.once.is_none() {
            ui.close();
        }
        let mut full = ui.full();
        if self.over() {
            let (end, more) = self.once.as_ref().and_then(|o| o.end.as_ref()).map_or(("", 0), |e| (&e.2, if e.3 == Level::Busy { Ui::button_width(HERE) + 8 } else { 0 }));
            let room = full.w - 24 - 40 - Ui::button_width("Close") - Ui::button_width("Run again") - 8 - more;
            let lines = text::wrap(Font::Ui, 14.0, end, room as f32).len() as i32;
            let strip = full.cut_bottom((lines * text::line_height(14.0)).max(34) + 20);
            self.verdict(ui, strip);
        }
        ui.cv.fill(full, rgb(BACK));
        let cw = text::measure(Font::Mono, SIZE, "M");
        let lh = text::line_height(SIZE) + 1;
        let r = full.inset(EDGE);
        let (w, h) = (((r.w as f32 / cw) as usize).max(4), ((r.h / lh) as usize).max(2));
        if (w, h) != (self.g.w, self.g.h) {
            self.g.resize(w, h);
            self.mark = None;
            self.tell_size();
        }
        let past = self.g.history.len();
        self.back = self.back.min(past);
        let top = past - self.back;

        if self.menu.is_none() {
            let id = id_of("screen");
            let hit = ui.hit(id, full);
            ui.cursor = Cursor::Text;
            let spot = (
                (top as i64 + ((ui.mouse.1 - r.y) as i64).div_euclid(lh as i64)).clamp(0, (past + h - 1) as i64) as usize,
                (((ui.mouse.0 - r.x) as f32 / cw).round().max(0.0) as usize).min(w),
            );
            match ui.ev.clone() {
                Some(Ev::Scroll(d)) => {
                    if self.g.other.is_some() {
                        // full-screen programs scroll by arrow keys
                        let k = if d < 0.0 { "\x1b[A" } else { "\x1b[B" };
                        self.send(k.repeat((d.abs() * 3.0).ceil() as usize).as_bytes());
                    } else {
                        self.back = (self.back as f32 - d * 3.0).clamp(0.0, past as f32) as usize;
                    }
                }
                Some(Ev::Down { button: Button::Left, count: 2 }) => {
                    let l: Vec<char> = self.line(spot.0).iter().map(|c| c.c).collect();
                    let at = spot.1.min(l.len().saturating_sub(1));
                    let from = l[..at].iter().rposition(|c| c.is_whitespace()).map_or(0, |i| i + 1);
                    let to = l[at..].iter().position(|c| c.is_whitespace()).map_or(l.len(), |i| at + i);
                    self.mark = Some(((spot.0, from), (spot.0, to)));
                }
                Some(Ev::Down { button: Button::Left, .. }) => self.mark = Some((spot, spot)),
                Some(Ev::Move) if ui.mem.is_active(id) => {
                    if let Some(m) = &mut self.mark {
                        m.1 = spot;
                    }
                }
                Some(Ev::Up { button: Button::Right }) if hit.hover => self.menu = Some(ui.mouse),
                Some(Ev::Paste(t)) => self.paste(&t),
                Some(Ev::Key(k)) => {
                    let picked = self.picked();
                    let c = Key::Char('c');
                    match (picked, k.key) {
                        // Ctrl+C copies when something is selected, as people expect, and interrupts otherwise
                        (Some(t), key) if key == c && k.mods.ctrl => {
                            ui.copy(t);
                            self.mark = None;
                        }
                        (_, Key::PageUp) if k.mods.shift => self.back = (self.back + h - 1).min(past),
                        (_, Key::PageDown) if k.mods.shift => self.back = self.back.saturating_sub(h - 1),
                        _ => self.key(&k),
                    }
                }
                _ => {}
            }
        }

        let mark = self.mark.map(|(a, b)| (a.min(b), a.max(b)));
        for row in 0..h {
            let i = past - self.back + row;
            let y = r.y + row as i32 * lh;
            // draw runs of the same style at once
            let l: Vec<Cell> = self.line(i).to_vec();
            for (col, c) in l.iter().enumerate().take(w) {
                let chosen = mark.is_some_and(|(a, b)| (i, col) >= a && (i, col) < b);
                let mut fore = c.s.fore.unwrap_or(FORE);
                let mut back = c.s.back;
                if c.s.invert {
                    (fore, back) = (back.unwrap_or(BACK), Some(fore));
                }
                if c.s.bold && c.s.fore.is_none() && !c.s.invert {
                    fore = 0xFFFFFF;
                }
                if chosen {
                    (fore, back) = (0xFFFFFF, Some(0x3B5BA9));
                }
                let x = r.x + (col as f32 * cw).round() as i32;
                let x2 = r.x + ((col + 1) as f32 * cw).round() as i32;
                let cell = rect(x, y, x2 - x, lh);
                if let Some(b) = back {
                    ui.cv.fill(cell, rgb(b));
                }
                let mut color = rgb(fore);
                if c.s.dim {
                    color = candor_ui::canvas::mix(rgb(BACK), color, 0.6);
                }
                if !box_drawing(ui, cell, c.c, color) && c.c != ' ' {
                    text::draw(&mut ui.cv, Font::Mono, SIZE, x as f32, y + text::ascent(SIZE), c.c.encode_utf8(&mut [0; 4]), color);
                }
                if c.s.under {
                    ui.cv.fill(rect(x, y + lh - 3, x2 - x, 1), color);
                }
            }
        }
        if self.g.show_cursor && self.back == 0 && !self.over() {
            let x = r.x + (self.g.x as f32 * cw).round() as i32;
            ui.cv.fill(rect(x, r.y + self.g.y as i32 * lh, 2, lh - 1), rgb(0x9DBBFF));
        }
        if self.back > 0 && past > 0 {
            let track = full.h - 8;
            let th = (track * h as i32 / (past + h) as i32).max(24);
            let y = 4 + ((track - th) as i64 * top as i64 / past as i64) as i32;
            ui.cv.round_rect(rect(full.w - 7, y, 5, th), 2, rgb(0x64708A));
        }

        if let Some(at) = self.menu {
            let picked = self.picked();
            let items = [entry("copy", "Copy", "Ctrl+C", picked.is_some()), entry("clipboard-paste", "Paste", "Ctrl+V", false), entry("eraser", "Clear", "", true)];
            if let Some(c) = ui.menu(at, &items) {
                self.menu = None;
                match c {
                    Some(0) => ui.copy(picked.unwrap_or_default()),
                    Some(2) => {
                        self.g.history.clear();
                        self.send(b"\x0c");
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Lines that have to meet exactly are drawn, not taken from the font.
fn box_drawing(ui: &mut Ui, c: candor_ui::geom::Rect, ch: char, color: u32) -> bool {
    let (l, r, u, d) = match ch {
        '─' => (1, 1, 0, 0), '│' => (0, 0, 1, 1), '┌' => (0, 1, 0, 1), '┐' => (1, 0, 0, 1), '└' => (0, 1, 1, 0), '┘' => (1, 0, 1, 0),
        '├' => (0, 1, 1, 1), '┤' => (1, 0, 1, 1), '┬' => (1, 1, 0, 1), '┴' => (1, 1, 1, 0), '┼' => (1, 1, 1, 1),
        '█' => {
            ui.cv.fill(c, color);
            return true;
        }
        _ => return false,
    };
    let (mx, my) = (c.x + c.w / 2, c.y + c.h / 2);
    for (on, r) in [
        (l, rect(c.x, my, mx - c.x + 1, 1)),
        (r, rect(mx, my, c.right() - mx, 1)),
        (u, rect(mx, c.y, 1, my - c.y + 1)),
        (d, rect(mx, my, 1, c.bottom() - my)),
    ] {
        if on == 1 {
            ui.cv.fill(r, color);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(g: &Grid) -> Vec<String> {
        g.lines.iter().map(|l| l.iter().map(|c| c.c).collect::<String>().trim_end().to_string()).collect()
    }

    fn feed(g: &mut Grid, s: &str) {
        Parser::new().advance(g, s.as_bytes());
    }

    #[test]
    fn programs_draw_what_they_mean_to() {
        let mut g = Grid::new(10, 4);
        feed(&mut g, "hello\r\n\x1b[31mred\x1b[0m\x1b[1;8Habcdef");
        assert_eq!(screen(&g), ["hello  abc", "def", "", ""]);
        assert_eq!(g.lines[1][0].s.fore, None);
        feed(&mut g, "\x1b[2J\x1b[H1\r\n2\r\n3\r\n4\r\n5");
        assert_eq!(screen(&g), ["2", "3", "4", "5"]);
        assert_eq!(g.history.len(), 1);
        feed(&mut g, "\x1b[?1049h\x1b[HX\x1b[?1049l");
        assert_eq!(screen(&g), ["2", "3", "4", "5"]);
        feed(&mut g, "\x1b[2;3r\x1b[3;1H\n");
        assert_eq!(screen(&g), ["2", "4", "", "5"]);
        feed(&mut g, "\x1b[r\x1b[1;1H\x1b[2P\x1b[4;1H\x1b[@z\x1b[6n");
        assert_eq!(g.reply, b"\x1b[4;2R");
    }

    #[test]
    fn rubbish_and_resizing_are_harmless() {
        let mut g = Grid::new(20, 6);
        let mut seed = 1u32;
        for round in 0..3000 {
            let mut s = Vec::new();
            for _ in 0..12 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let r = seed >> 8;
                match r % 5 {
                    0 => s.extend(format!("\x1b[{};{}{}", r % 40, r % 13, (b'@' + (r % 60) as u8) as char).bytes()),
                    1 => s.extend(format!("\x1b[?{}{}", [1, 25, 47, 1049][r as usize % 4], if r & 64 == 0 { 'h' } else { 'l' }).bytes()),
                    2 => s.push((r % 32) as u8),
                    3 => s.extend(format!("\x1b{}", (b'0' + (r % 70) as u8) as char).bytes()),
                    _ => s.extend("wörds and 日本語".bytes()),
                }
            }
            Parser::new().advance(&mut g, &s);
            if round % 7 == 0 {
                g.resize(2 + (seed >> 9) as usize % 40, 2 + (seed >> 15) as usize % 20);
            }
            assert_eq!(g.lines.len(), g.h);
            assert!(g.lines.iter().all(|l| l.len() == g.w));
        }
    }
}
