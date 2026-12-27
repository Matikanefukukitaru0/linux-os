//! Copy and paste between programs that speak X11 and all others.
//!
//! In X11, what was copied stays with the program that it was copied in, and
//! whoever wants it asks that program, through the server. So towards the
//! programs of a server we act as one that has copied something, and towards
//! the desktop as one that would like to paste.

use crate::xwm::{latin1, FromX, Res, ToX, Wm};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use x11rb::protocol::xfixes::{self, SelectionEventMask, SelectionNotifyEvent as Hands};
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

x11rb::atom_manager! {
    Names: NamesCookie {
        CLIPBOARD, TARGETS, TIMESTAMP, INCR, UTF8_STRING, TEXT,
        PLAIN: b"text/plain",
        PLAIN_UTF8: b"text/plain;charset=utf-8",
        KINDS: b"CANDOR_CLIPBOARD_KINDS",
    }
}

pub const TEXT: &str = "text/plain;charset=utf-8";
/// Nobody copies more than this on purpose.
const MOST: usize = 64 << 20;
/// Larger things travel in pieces of this size.
const PIECE: usize = 200_000;

/// Something on its way from a program to the desktop.
struct Fetch {
    target: Atom,
    to: OwnedFd,
    data: Vec<u8>,
    in_pieces: bool,
}

/// Something on its way to a program, in pieces.
struct Send {
    window: Window,
    property: Atom,
    kind: Atom,
    data: Vec<u8>,
    at: usize,
}

pub struct Clips {
    a: Names,
    /// What others have copied, while we stand in for them. And since when.
    ours: Option<(Vec<String>, u32)>,
    /// What a program of this server has copied: formats, and how it calls them.
    theirs: Vec<(String, Atom)>,
    since: u32,
    fetches: HashMap<Atom, Fetch>,
    /// Who waits for what the desktop is about to bring.
    waiting: HashMap<u32, SelectionRequestEvent>,
    count: u32,
    sends: Vec<Send>,
}

impl Clips {
    pub fn new(c: &RustConnection, me: Window) -> Res<Clips> {
        let a = Names::new(c)?.reply()?;
        let when = SelectionEventMask::SET_SELECTION_OWNER | SelectionEventMask::SELECTION_WINDOW_DESTROY | SelectionEventMask::SELECTION_CLIENT_CLOSE;
        xfixes::select_selection_input(c, me, a.CLIPBOARD, when)?;
        Ok(Clips { a, ours: None, theirs: vec![], since: CURRENT_TIME, fetches: HashMap::new(), waiting: HashMap::new(), count: 0, sends: vec![] })
    }

    // ---- from a program to the desktop ----

    /// Somebody copied something.
    pub fn changed_hands(&mut self, w: &Wm, e: &Hands) -> Res<()> {
        if e.selection != self.a.CLIPBOARD {
            return Ok(());
        }
        self.since = e.selection_timestamp;
        if e.owner == w.me {
            if let Some(o) = &mut self.ours {
                o.1 = e.selection_timestamp;
            }
            return Ok(());
        }
        self.ours = None;
        if e.owner == NONE {
            if !std::mem::take(&mut self.theirs).is_empty() {
                w.out.send(FromX::Copied(vec![]));
            }
            return Ok(());
        }
        w.c.convert_selection(w.me, self.a.CLIPBOARD, self.a.TARGETS, self.a.KINDS, self.since)?;
        Ok(())
    }

    /// The desktop would like to have it, in this format.
    pub fn fetch(&mut self, w: &Wm, kind: &str, to: OwnedFd) -> Res<()> {
        let Some((_, target)) = self.theirs.iter().find(|t| t.0 == kind) else { return Ok(()) };
        // several may be on their way at once, each through a property of its own
        for n in 0..16 {
            let p = w.c.intern_atom(false, format!("CANDOR_CLIPBOARD_{n}").as_bytes())?.reply()?.atom;
            if let std::collections::hash_map::Entry::Vacant(v) = self.fetches.entry(p) {
                v.insert(Fetch { target: *target, to, data: vec![], in_pieces: false });
                w.c.convert_selection(w.me, self.a.CLIPBOARD, *target, p, self.since)?;
                break;
            }
        }
        Ok(())
    }

    /// The program has answered.
    pub fn arrived(&mut self, w: &Wm, e: &SelectionNotifyEvent) -> Res<()> {
        if e.requestor != w.me || e.selection != self.a.CLIPBOARD {
            return Ok(());
        }
        if e.target == self.a.TARGETS {
            let mut list: Vec<Atom> = vec![];
            if e.property != NONE {
                let r = w.c.get_property(true, w.me, e.property, AtomEnum::ANY, 0, 4096)?.reply()?;
                list = r.value32().map(Iterator::collect).unwrap_or_default();
            }
            let ask: Vec<_> = list.iter().map(|t| w.c.get_atom_name(*t)).collect::<Result<_, _>>()?;
            let names = ask.into_iter().map(|a| a.reply().map(|r| latin1(&r.name)).unwrap_or_default());
            self.theirs = formats(names.zip(list).collect());
            w.out.send(FromX::Copied(self.theirs.iter().map(|t| t.0.clone()).collect()));
            return Ok(());
        }
        if e.property == NONE {
            // it cannot after all
            if let Some(p) = self.fetches.iter().find(|(_, f)| f.target == e.target && !f.in_pieces).map(|(p, _)| *p) {
                self.fetches.remove(&p);
            }
            return Ok(());
        }
        let Some(f) = self.fetches.get_mut(&e.property) else { return Ok(()) };
        let r = w.c.get_property(true, w.me, e.property, AtomEnum::ANY, 0, MOST as u32 / 4)?.reply()?;
        if r.type_ == self.a.INCR {
            f.in_pieces = true;
        } else {
            f.data = r.value;
            self.deliver(e.property);
        }
        Ok(())
    }

    fn deliver(&mut self, property: Atom) {
        let Some(f) = self.fetches.remove(&property) else { return };
        let data = if f.target == u32::from(AtomEnum::STRING) { latin1(&f.data).into_bytes() } else { f.data };
        std::thread::spawn(move || drop(std::fs::File::from(f.to).write_all(&data)));
    }

    /// Pieces are announced by a property coming, or going.
    pub fn property(&mut self, w: &Wm, e: &PropertyNotifyEvent) -> Res<()> {
        if e.window == w.me && e.state == Property::NEW_VALUE {
            let Some(f) = self.fetches.get_mut(&e.atom).filter(|f| f.in_pieces) else { return Ok(()) };
            let r = w.c.get_property(true, w.me, e.atom, AtomEnum::ANY, 0, MOST as u32 / 4)?.reply()?;
            if !r.value.is_empty() && f.data.len() < MOST {
                f.data.extend(r.value);
            } else {
                self.deliver(e.atom);
            }
        } else if e.state == Property::DELETE {
            let Some(i) = self.sends.iter().position(|s| (s.window, s.property) == (e.window, e.atom)) else { return Ok(()) };
            let s = &mut self.sends[i];
            let end = (s.at + PIECE).min(s.data.len());
            // the last piece is empty
            w.c.change_property8(PropMode::REPLACE, s.window, s.property, s.kind, &s.data[s.at..end])?;
            if s.at == end {
                self.sends.swap_remove(i);
            } else {
                s.at = end;
            }
        }
        Ok(())
    }

    // ---- from the desktop to a program ----

    /// Something from elsewhere can be pasted.
    pub fn offer(&mut self, w: &Wm, kinds: Vec<String>) -> Res<()> {
        self.theirs.clear();
        self.ours = Some((kinds, self.since));
        w.c.set_selection_owner(w.me, self.a.CLIPBOARD, CURRENT_TIME)?;
        Ok(())
    }

    /// A program wants to paste.
    pub fn asked(&mut self, w: &Wm, e: &SelectionRequestEvent) -> Res<()> {
        let mut e = *e;
        if e.property == NONE {
            e.property = e.target; // the custom of very old programs
        }
        let Some((kinds, since)) = self.ours.as_ref().filter(|_| e.selection == self.a.CLIPBOARD) else { return answer(w, &e, false) };
        let a = &self.a;
        let text = text_of(kinds);
        if e.target == a.TARGETS {
            let mut list = vec![a.TARGETS, a.TIMESTAMP];
            if text.is_some() {
                list.extend([a.PLAIN_UTF8, a.UTF8_STRING, a.PLAIN, a.TEXT, AtomEnum::STRING.into()]);
            }
            let ask: Vec<_> = kinds.iter().filter(|k| k.contains('/')).map(|k| w.c.intern_atom(false, k.as_bytes())).collect::<Result<_, _>>()?;
            for k in ask {
                let k = k.reply()?.atom;
                if !list.contains(&k) {
                    list.push(k);
                }
            }
            w.c.change_property32(PropMode::REPLACE, e.requestor, e.property, AtomEnum::ATOM, &list)?;
            return answer(w, &e, true);
        }
        if e.target == a.TIMESTAMP {
            w.c.change_property32(PropMode::REPLACE, e.requestor, e.property, AtomEnum::INTEGER, &[*since])?;
            return answer(w, &e, true);
        }
        let as_text = [a.UTF8_STRING, a.TEXT, a.PLAIN, a.PLAIN_UTF8, AtomEnum::STRING.into()].contains(&e.target);
        let kind = if as_text { text.map(String::from) } else { Some(latin1(&w.c.get_atom_name(e.target)?.reply()?.name)).filter(|k| kinds.contains(k)) };
        let mut ends = [0; 2];
        let (Some(kind), 0) = (kind, unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) }) else { return answer(w, &e, false) };
        let [from, to] = ends.map(|e| unsafe { OwnedFd::from_raw_fd(e) });
        self.count += 1;
        let (n, line) = (self.count, w.line.clone());
        self.waiting.insert(n, e);
        std::thread::spawn(move || {
            let mut all = vec![];
            let _ = std::fs::File::from(from).take(MOST as u64).read_to_end(&mut all);
            line.send(ToX::Got(n, all));
        });
        w.out.send(FromX::Paste(kind, to));
        Ok(())
    }

    /// Here is what it wanted to paste.
    pub fn got(&mut self, w: &Wm, n: u32, all: Vec<u8>) -> Res<()> {
        let Some(e) = self.waiting.remove(&n) else { return Ok(()) };
        let a = &self.a;
        let (kind, data) = if e.target == u32::from(AtomEnum::STRING) {
            (e.target, String::from_utf8_lossy(&all).chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect())
        } else {
            (if e.target == a.TEXT { a.UTF8_STRING } else { e.target }, all)
        };
        if data.len() > PIECE {
            // it might be a window that we manage, and listen to for that already
            let hears = EventMask::PROPERTY_CHANGE | EventMask::FOCUS_CHANGE;
            w.c.change_window_attributes(e.requestor, &ChangeWindowAttributesAux::new().event_mask(hears))?;
            w.c.change_property32(PropMode::REPLACE, e.requestor, e.property, a.INCR, &[data.len() as u32])?;
            self.sends.push(Send { window: e.requestor, property: e.property, kind, data, at: 0 });
        } else {
            w.c.change_property8(PropMode::REPLACE, e.requestor, e.property, kind, &data)?;
        }
        answer(w, &e, true)
    }
}

fn answer(w: &Wm, e: &SelectionRequestEvent, yes: bool) -> Res<()> {
    let property = if yes { e.property } else { NONE };
    let n = SelectionNotifyEvent { response_type: SELECTION_NOTIFY_EVENT, sequence: 0, time: e.time, requestor: e.requestor, selection: e.selection, target: e.target, property };
    w.c.send_event(false, e.requestor, EventMask::NO_EVENT, n)?;
    Ok(())
}

/// The best way to have text, of the ways there are.
fn text_of(kinds: &[String]) -> Option<&str> {
    [TEXT, "UTF8_STRING", "text/plain", "TEXT", "STRING"].into_iter().find(|t| kinds.iter().any(|k| k == t))
}

/// X11 programs name some formats in their own way.
fn formats(targets: Vec<(String, Atom)>) -> Vec<(String, Atom)> {
    let of = |n: &str| targets.iter().find(|t| t.0 == n).map(|t| t.1);
    let mut v = vec![];
    if let Some(t) = of(TEXT).or(of("UTF8_STRING")).or(of("STRING")) {
        v.extend([(TEXT.to_string(), t), ("text/plain".to_string(), t)]);
    }
    v.extend(targets.iter().filter(|t| t.0.contains('/') && t.0 != TEXT && t.0 != "text/plain").cloned());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_have_the_names_that_others_know() {
        let t = |v: &[&str]| formats(v.iter().enumerate().map(|(i, s)| (s.to_string(), i as u32 + 1)).collect());
        // xterm and other old ones
        assert_eq!(t(&["TARGETS", "STRING", "UTF8_STRING"]), [(TEXT.to_string(), 3), ("text/plain".to_string(), 3)]);
        // a picture has no text
        assert_eq!(t(&["TIMESTAMP", "image/png"]), [("image/png".to_string(), 2)]);
        assert!(t(&["TARGETS", "MULTIPLE"]).is_empty());
    }

    #[test]
    fn text_is_found_under_any_name() {
        let k = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(text_of(&k(&["text/html", "text/plain", TEXT])), Some(TEXT));
        assert_eq!(text_of(&k(&["image/png"])), None);
    }
}
