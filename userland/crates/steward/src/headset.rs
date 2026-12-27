//! A headset's microphone. Bluetooth only knows it as part of a telephone
//! call, so the PC pretends to be a telephone: the two talk in the words that
//! modems used, and when a program listens, there is a call in progress.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Instant;

pub struct Headset {
    pub id: String,
    line: std::fs::File,
    inbox: Vec<u8>,
    outbox: Vec<u8>,
    /// They have introduced themselves, which old ones do not do at all.
    pub ready: bool,
    /// It understands better sound than a telephone's, and lets us choose.
    wide: bool,
    chooses: bool,
    call: bool,
    pub closed: bool,
}

#[derive(Debug, PartialEq)]
pub enum News {
    Battery(u8),
    /// From 0 to 127.
    Volume(u8),
    /// The way for the sound can be opened now, in this quality.
    Open { wide: bool },
}

/// What we can do: let it choose the quality, and hear about its battery.
const FEATURES: u32 = 1 << 9 | 1 << 10;
/// What a telephone shows: whether it has service, is in a call, or rings,
/// whether a call waits, its bars, whether it is abroad, and its battery.
const LAMPS: &str = "(\"service\",(0,1)),(\"call\",(0,1)),(\"callsetup\",(0-3)),(\"callheld\",(0-2)),(\"signal\",(0-5)),(\"roam\",(0,1)),(\"battchg\",(0-5))";

impl Headset {
    /// `old`: from before there was much to agree on.
    pub fn new(id: String, line: OwnedFd, old: bool) -> Headset {
        unsafe {
            let f = libc::fcntl(line.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(line.as_raw_fd(), libc::F_SETFL, f | libc::O_NONBLOCK);
        }
        Headset { id, line: line.into(), inbox: vec![], outbox: vec![], ready: old, wide: false, chooses: false, call: false, closed: false }
    }

    pub fn fd(&self) -> i32 {
        self.line.as_raw_fd()
    }

    pub fn wants_write(&self) -> bool {
        !self.outbox.is_empty()
    }

    fn say(&mut self, what: &str) {
        self.outbox.extend(format!("\r\n{what}\r\n").as_bytes());
        self.flush();
    }

    pub fn flush(&mut self) {
        while !self.outbox.is_empty() && !self.closed {
            match self.line.write(&self.outbox) {
                Ok(0) => self.closed = true,
                Ok(n) => drop(self.outbox.drain(..n)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(_) => self.closed = true,
            }
        }
    }

    pub fn receive(&mut self) -> Vec<News> {
        let mut b = [0; 1024];
        loop {
            match self.line.read(&mut b) {
                Ok(n) if n > 0 && self.inbox.len() < 8192 => self.inbox.extend(&b[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                _ => {
                    self.closed = true;
                    break;
                }
            }
        }
        let mut news = vec![];
        while let Some(end) = self.inbox.iter().position(|c| matches!(c, b'\r' | b'\n')) {
            let l: Vec<u8> = self.inbox.drain(..=end).collect();
            let l = String::from_utf8_lossy(&l).trim_matches(|c: char| c.is_whitespace() || c == '\0').to_uppercase();
            if !l.is_empty() {
                news.extend(self.heard(&l));
            }
        }
        news
    }

    fn heard(&mut self, l: &str) -> Option<News> {
        let l = l.strip_prefix("AT").unwrap_or(l);
        let (what, how) = l.split_once('=').unwrap_or((l, ""));
        let numbers: Vec<u32> = how.split(',').map(|n| n.trim().parse().unwrap_or(0)).collect();
        let mut news = None;
        match what {
            "+BRSF" => {
                self.chooses = numbers[0] & 1 << 7 != 0;
                self.say(&format!("+BRSF: {FEATURES}"));
            }
            "+BAC" => self.wide = numbers.contains(&2),
            "+CIND" if how == "?" => self.say(&format!("+CIND: {LAMPS}")),
            "+CIND?" => self.say(&format!("+CIND: 1,{},0,0,5,0,5", self.call as u8)),
            "+CHLD" if how == "?" => self.say("+CHLD: (0,1,2,3)"),
            // 2 is how full the battery is, and 1 whether it is being worn
            "+BIND" if how == "?" => self.say("+BIND: (2)"),
            "+BIND?" => self.say("+BIND: 2,1"),
            "+BIEV" if numbers.len() == 2 && numbers[0] == 2 => news = Some(News::Battery(numbers[1].min(100) as u8)),
            // that is how it was done for a certain telephone before
            "+XAPL" => self.say("+XAPL=iPhone,2"),
            "+IPHONEACCEV" => {
                let level = numbers[1..].chunks_exact(2).find(|p| p[0] == 1).map(|p| (p[1].min(9) as u8 + 1) * 10);
                news = level.map(News::Battery);
            }
            "+VGS" => news = Some(News::Volume((numbers[0].min(15) * 127).div_ceil(15) as u8)),
            "+CLCC" if self.call => self.say("+CLCC: 1,0,0,0,0"),
            "+COPS?" => self.say("+COPS: 0,0,\"Candor\""),
            "+BCS" => {
                self.say("OK");
                return Some(News::Open { wide: numbers[0] == 2 });
            }
            // Settings that make no difference to us. Buttons as well: there
            // is nobody to call.
            "+CMER" | "+BIND" | "+CHLD" | "+CLIP" | "+CCWA" | "+CMEE" | "+NREC" | "+VGM" | "+COPS" | "+BCC" | "+CKPD" | "+CLCC" | "+CHUP" | "A" | "+BIA" | "+BTRH?" | "+CNUM" => {}
            _ => {
                self.say("ERROR");
                return None;
            }
        }
        self.say("OK");
        // the last thing that belongs to the introduction
        self.ready |= what == "+CMER";
        news
    }

    /// A program wants to hear something. `plain`: the better quality did
    /// not work out.
    pub fn begin(&mut self, plain: bool) -> Option<News> {
        if !self.call {
            self.call = true;
            // some keep their microphone off as long as there is no call
            self.say("+CIEV: 3,2");
            self.say("+CIEV: 2,1");
            self.say("+CIEV: 3,0");
        }
        if !self.chooses {
            return Some(News::Open { wide: false });
        }
        self.say(if self.wide && !plain { "+BCS: 2" } else { "+BCS: 1" });
        None
    }

    pub fn end(&mut self) {
        if std::mem::take(&mut self.call) {
            self.say("+CIEV: 2,0");
        }
    }
}

/// The way for the sound of a call, while it is being opened.
pub struct Opening {
    pub id: String,
    pub fd: OwnedFd,
    pub wide: bool,
    pub since: Instant,
}

const BTPROTO_SCO: i32 = 2;
const SOL_BLUETOOTH: i32 = 274;
const BT_VOICE: i32 = 11;

/// Address as the kernel wants it.
fn address(id: &str) -> [u8; 6] {
    let mut a = [0; 6];
    a.iter_mut().rev().zip(id.split(':')).for_each(|(a, p)| *a = u8::from_str_radix(p, 16).unwrap_or(0));
    a
}

pub fn open(from: &str, to: &str, wide: bool) -> std::io::Result<Opening> {
    let sco = |id: &str| {
        let mut b = [0u8; 8];
        b[..2].copy_from_slice(&(libc::AF_BLUETOOTH as u16).to_ne_bytes());
        b[2..].copy_from_slice(&address(id));
        b
    };
    let ok = |r: i32| if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(r) };
    let fd = unsafe {
        let fd = ok(libc::socket(libc::AF_BLUETOOTH, libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, BTPROTO_SCO))?;
        let fd = OwnedFd::from_raw_fd(fd);
        ok(libc::bind(fd.as_raw_fd(), sco(from).as_ptr().cast(), 8))?;
        // as it comes, or bare samples of 16 bits that the chip packs
        let voice: u16 = if wide { 0x0003 } else { 0x0060 };
        ok(libc::setsockopt(fd.as_raw_fd(), SOL_BLUETOOTH, BT_VOICE, (&raw const voice).cast(), 2))?;
        match ok(libc::connect(fd.as_raw_fd(), sco(to).as_ptr().cast(), 8)) {
            Err(e) if e.raw_os_error() != Some(libc::EINPROGRESS) => return Err(e),
            _ => fd,
        }
    };
    Ok(Opening { id: to.into(), fd, wide, since: Instant::now() })
}

impl Opening {
    /// How it went, once something has happened to it.
    pub fn result(&self) -> std::io::Result<()> {
        let (mut e, mut n) = (0i32, 4u32);
        unsafe { libc::getsockopt(self.fd.as_raw_fd(), libc::SOL_SOCKET, libc::SO_ERROR, (&raw mut e).cast(), &mut n) };
        if e == 0 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(e)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn a_headset_introduces_itself() {
        let (a, mut b) = UnixStream::pair().unwrap();
        let mut h = Headset::new("x".into(), a.into(), false);
        let mut ask = |h: &mut Headset, what: &str| {
            b.write_all(what.as_bytes()).unwrap();
            let news = h.receive();
            let mut buf = [0; 1024];
            let _ = b.set_nonblocking(true);
            let n = b.read(&mut buf).unwrap_or(0);
            (news, String::from_utf8_lossy(&buf[..n]).split("\r\n").filter(|l| !l.is_empty()).map(String::from).collect::<Vec<_>>())
        };
        assert_eq!(ask(&mut h, "AT+BRSF=191\r"), (vec![], vec!["+BRSF: 1536".into(), "OK".into()]));
        assert_eq!(ask(&mut h, "AT+BAC=1,2\r").1, ["OK"]);
        assert_eq!(ask(&mut h, "AT+CIND=?\r").1.len(), 2);
        assert_eq!(ask(&mut h, "AT+CIND?\r").1, ["+CIND: 1,0,0,0,5,0,5", "OK"]);
        assert!(!h.ready);
        // two at once, and one in pieces
        assert_eq!(ask(&mut h, "AT+CMER=3,0,0,1\rAT+BIE").1, ["OK"]);
        assert!(h.ready);
        assert_eq!(ask(&mut h, "V=2,85\r"), (vec![News::Battery(85)], vec!["OK".into()]));
        assert_eq!(ask(&mut h, "AT+IPHONEACCEV=2,1,3,2,0\r").0, [News::Battery(40)]);
        assert_eq!(ask(&mut h, "AT+VGS=15\r").0, [News::Volume(127)]);
        assert_eq!(ask(&mut h, "AT+SOMETHING\r").1, ["ERROR"]);
        assert_eq!(ask(&mut h, "AT+IPHONEACCEV=\r").0, []);

        assert_eq!(h.begin(false), None);
        assert_eq!(ask(&mut h, "").1, ["+CIEV: 3,2", "+CIEV: 2,1", "+CIEV: 3,0", "+BCS: 2"]);
        assert_eq!(ask(&mut h, "AT+BCS=2\r"), (vec![News::Open { wide: true }], vec!["OK".into()]));
        assert_eq!(h.begin(true), None);
        assert_eq!(ask(&mut h, "").1, ["+BCS: 1"]);
        h.end();
        assert_eq!(ask(&mut h, "").1, ["+CIEV: 2,0"]);
        // (only dropping it leaves a copy for a moment if another test starts a program just now)
        b.shutdown(std::net::Shutdown::Both).unwrap();
        h.receive();
        assert!(h.closed);
    }

    #[test]
    fn addresses_are_turned_around() {
        assert_eq!(address("AA:BB:CC:DD:EE:0F"), [0x0f, 0xee, 0xdd, 0xcc, 0xbb, 0xaa]);
    }
}
