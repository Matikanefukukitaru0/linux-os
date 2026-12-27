//! D-Bus, the way system services on Linux are talked to: values, messages,
//! and the side of the conversation that a bus has. Candor's own parts do not
//! need it. But the program that knows Bluetooth speaks nothing else, and for
//! a single program it takes no bus in between: we are the bus.

use std::collections::VecDeque;
use std::io::{ErrorKind, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Path(String),
    Sig(String),
    /// Which of the files that came along with the message.
    Fd(u32),
    /// What it is an array of, as it may be empty.
    Array(String, Vec<Value>),
    Struct(Vec<Value>),
    Entry(Box<Value>, Box<Value>),
    Variant(Box<Value>),
}

use Value::*;

impl Value {
    pub fn signature(&self) -> String {
        match self {
            Byte(_) => "y".into(),
            Bool(_) => "b".into(),
            I16(_) => "n".into(),
            U16(_) => "q".into(),
            I32(_) => "i".into(),
            U32(_) => "u".into(),
            I64(_) => "x".into(),
            U64(_) => "t".into(),
            F64(_) => "d".into(),
            Str(_) => "s".into(),
            Path(_) => "o".into(),
            Sig(_) => "g".into(),
            Fd(_) => "h".into(),
            Array(of, _) => format!("a{of}"),
            Struct(v) => format!("({})", v.iter().map(Value::signature).collect::<String>()),
            Entry(k, v) => format!("{{{}{}}}", k.signature(), v.signature()),
            Variant(_) => "v".into(),
        }
    }

    pub fn str(s: impl Into<String>) -> Value {
        Str(s.into())
    }

    pub fn path(s: impl Into<String>) -> Value {
        Path(s.into())
    }

    pub fn bytes(b: &[u8]) -> Value {
        Array("y".into(), b.iter().map(|b| Byte(*b)).collect())
    }

    /// Names and what they stand for: the usual way to hand over settings.
    pub fn settings<'a>(v: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
        Array("{sv}".into(), v.into_iter().map(|(k, v)| Entry(Box::new(Value::str(k)), Box::new(Variant(Box::new(v))))).collect())
    }

    /// Without the wrapping that says what kind of value it is.
    pub fn plain(&self) -> &Value {
        match self {
            Variant(v) => v.plain(),
            v => v,
        }
    }

    /// Any kind of text.
    pub fn text(&self) -> Option<&str> {
        match self.plain() {
            Str(s) | Path(s) | Sig(s) => Some(s),
            _ => None,
        }
    }

    pub fn truth(&self) -> Option<bool> {
        match self.plain() {
            Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn number(&self) -> Option<i64> {
        Some(match self.plain() {
            Byte(n) => *n as i64,
            I16(n) => *n as i64,
            U16(n) => *n as i64,
            I32(n) => *n as i64,
            U32(n) | Fd(n) => *n as i64,
            I64(n) => *n,
            U64(n) => i64::try_from(*n).ok()?,
            _ => return None,
        })
    }

    pub fn list(&self) -> &[Value] {
        match self.plain() {
            Array(_, v) | Struct(v) => v,
            _ => &[],
        }
    }

    pub fn blob(&self) -> Vec<u8> {
        self.list().iter().filter_map(|v| if let Byte(b) = v { Some(*b) } else { None }).collect()
    }

    /// Pairs of a dictionary.
    pub fn pairs(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.list().iter().filter_map(|e| if let Entry(k, v) = e { Some((k.text()?, v.plain())) } else { None })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.pairs().find(|p| p.0 == key).map(|p| p.1)
    }
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

fn alignment(sig: u8) -> usize {
    match sig {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 4,
    }
}

fn put(out: &mut Vec<u8>, v: &Value) {
    let text = |out: &mut Vec<u8>, s: &str| {
        pad(out, 4);
        out.extend((s.len() as u32).to_le_bytes());
        out.extend(s.as_bytes());
        out.push(0);
    };
    let short = |out: &mut Vec<u8>, s: &str| {
        out.push(s.len() as u8);
        out.extend(s.as_bytes());
        out.push(0);
    };
    pad(out, alignment(v.signature().as_bytes()[0]));
    match v {
        Byte(n) => out.push(*n),
        Bool(b) => out.extend((*b as u32).to_le_bytes()),
        I16(n) => out.extend(n.to_le_bytes()),
        U16(n) => out.extend(n.to_le_bytes()),
        I32(n) => out.extend(n.to_le_bytes()),
        U32(n) | Fd(n) => out.extend(n.to_le_bytes()),
        I64(n) => out.extend(n.to_le_bytes()),
        U64(n) => out.extend(n.to_le_bytes()),
        F64(n) => out.extend(n.to_le_bytes()),
        Str(s) | Path(s) => text(out, s),
        Sig(s) => short(out, s),
        Array(of, v) => {
            let at = out.len();
            out.extend([0; 4]);
            // the gap before the first one does not count
            pad(out, alignment(of.as_bytes()[0]));
            let from = out.len();
            v.iter().for_each(|v| put(out, v));
            let n = (out.len() - from) as u32;
            out[at..at + 4].copy_from_slice(&n.to_le_bytes());
        }
        Struct(v) => v.iter().for_each(|v| put(out, v)),
        Entry(k, v) => {
            put(out, k);
            put(out, v);
        }
        Variant(v) => {
            short(out, &v.signature());
            put(out, v);
        }
    }
}

/// The length of the first complete type in a signature.
fn first(sig: &[u8]) -> Option<usize> {
    let ends = |open: u8, close: u8| {
        let mut depth = 0;
        sig.iter().position(|c| {
            depth += (*c == open) as i32 - (*c == close) as i32;
            depth == 0
        })
    };
    match sig.first()? {
        b'a' => first(&sig[1..]).map(|n| n + 1),
        b'(' => ends(b'(', b')').map(|n| n + 1),
        b'{' => ends(b'{', b'}').map(|n| n + 1),
        _ => Some(1),
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn skip(&mut self, to: usize) {
        self.at = self.at.next_multiple_of(to);
    }

    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.skip(N);
        let b = self.b.get(self.at..self.at + N)?;
        self.at += N;
        b.try_into().ok()
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn string(&mut self, n: usize) -> Option<String> {
        let b = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n + 1;
        String::from_utf8(b.to_vec()).ok()
    }

    fn short(&mut self) -> Option<String> {
        let n = *self.b.get(self.at)? as usize;
        self.at += 1;
        self.string(n)
    }

    fn value(&mut self, sig: &[u8], depth: usize) -> Option<Value> {
        if depth > 32 {
            return None;
        }
        Some(match *sig.first()? {
            b'y' => Byte(self.take::<1>()?[0]),
            b'b' => Bool(self.u32()? != 0),
            b'n' => I16(i16::from_le_bytes(self.take()?)),
            b'q' => U16(u16::from_le_bytes(self.take()?)),
            b'i' => I32(i32::from_le_bytes(self.take()?)),
            b'u' => U32(self.u32()?),
            b'h' => Fd(self.u32()?),
            b'x' => I64(i64::from_le_bytes(self.take()?)),
            b't' => U64(u64::from_le_bytes(self.take()?)),
            b'd' => F64(f64::from_le_bytes(self.take()?)),
            c @ (b's' | b'o') => {
                let n = self.u32()? as usize;
                let s = self.string(n)?;
                if c == b's' { Str(s) } else { Path(s) }
            }
            b'g' => Sig(self.short()?),
            b'v' => {
                let s = self.short()?;
                if first(s.as_bytes())? != s.len() {
                    return None;
                }
                Variant(Box::new(self.value(s.as_bytes(), depth + 1)?))
            }
            b'a' => {
                let of = &sig[1..];
                let n = self.u32()? as usize;
                self.skip(alignment(*of.first()?));
                let end = self.at.checked_add(n).filter(|e| *e <= self.b.len())?;
                let mut v = vec![];
                while self.at < end {
                    v.push(self.value(of, depth + 1)?);
                }
                Array(String::from_utf8(of.to_vec()).ok()?, v)
            }
            b'(' => {
                self.skip(8);
                Struct(self.values(&sig[1..sig.len() - 1], depth + 1)?)
            }
            b'{' => {
                self.skip(8);
                let mut v = self.values(&sig[1..sig.len() - 1], depth + 1)?;
                let value = v.pop()?;
                Entry(Box::new(v.pop()?), Box::new(value))
            }
            _ => return None,
        })
    }

    fn values(&mut self, mut sig: &[u8], depth: usize) -> Option<Vec<Value>> {
        let mut v = vec![];
        while !sig.is_empty() {
            let n = first(sig)?;
            v.push(self.value(&sig[..n], depth)?);
            sig = &sig[n..];
        }
        Some(v)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum What {
    #[default]
    Call = 1,
    Reply = 2,
    Error = 3,
    Signal = 4,
}

#[derive(Debug, Default)]
pub struct Message {
    pub what: What,
    /// Nobody waits for an answer.
    pub no_reply: bool,
    pub serial: u32,
    /// Which call this answers.
    pub answers: u32,
    pub path: String,
    pub interface: String,
    /// The method or signal, or the name of the error.
    pub member: String,
    pub sender: String,
    pub to: String,
    pub body: Vec<Value>,
    pub fds: Vec<OwnedFd>,
}

const LARGEST: usize = 16 << 20;

impl Message {
    pub fn call(to: &str, path: &str, interface: &str, member: &str, body: Vec<Value>) -> Message {
        Message { to: to.into(), path: path.into(), interface: interface.into(), member: member.into(), body, ..Default::default() }
    }

    pub fn reply(&self, body: Vec<Value>) -> Message {
        Message { what: What::Reply, answers: self.serial, to: self.sender.clone(), body, no_reply: true, ..Default::default() }
    }

    pub fn error(&self, name: &str, text: &str) -> Message {
        Message { what: What::Error, answers: self.serial, to: self.sender.clone(), member: name.into(), body: vec![Value::str(text)], no_reply: true, ..Default::default() }
    }

    pub fn arg(&self, n: usize) -> Option<&Value> {
        self.body.get(n)
    }

    pub fn text(&self, n: usize) -> &str {
        self.arg(n).and_then(|v| v.text()).unwrap_or("")
    }

    fn pack(&self) -> Vec<u8> {
        let mut body = vec![];
        self.body.iter().for_each(|v| put(&mut body, v));
        let mut fields = vec![];
        let mut field = |n: u8, v: Value| fields.push(Struct(vec![Byte(n), Variant(Box::new(v))]));
        if !self.path.is_empty() {
            field(1, Value::path(&*self.path));
        }
        if !self.interface.is_empty() {
            field(2, Value::str(&*self.interface));
        }
        if !self.member.is_empty() {
            field(if self.what == What::Error { 4 } else { 3 }, Value::str(&*self.member));
        }
        if self.answers > 0 {
            field(5, U32(self.answers));
        }
        if !self.to.is_empty() {
            field(6, Value::str(&*self.to));
        }
        if !self.sender.is_empty() {
            field(7, Value::str(&*self.sender));
        }
        if !self.body.is_empty() {
            field(8, Sig(self.body.iter().map(Value::signature).collect()));
        }
        if !self.fds.is_empty() {
            field(9, U32(self.fds.len() as u32));
        }
        let mut out = vec![b'l', self.what as u8, self.no_reply as u8, 1];
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(self.serial.to_le_bytes());
        put(&mut out, &Array("(yv)".into(), fields));
        pad(&mut out, 8);
        out.extend(body);
        out
    }

    /// How long the message at the beginning is: None if that is not known
    /// yet, an error if it cannot be one.
    fn length(b: &[u8]) -> Result<Option<usize>> {
        let Some(head) = b.get(..16) else { return Ok(None) };
        let n = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap()) as usize;
        let all = (16 + n(12)).next_multiple_of(8) + n(4);
        if head[0] != b'l' || head[3] != 1 || all > LARGEST {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Some(all))
    }

    fn unpack(b: &[u8]) -> Option<(Message, usize)> {
        let body = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        let mut r = Reader { b, at: 12 };
        let fields = r.value(b"a(yv)", 0)?;
        let mut m = Message {
            what: match b[1] {
                1 => What::Call,
                2 => What::Reply,
                3 => What::Error,
                4 => What::Signal,
                _ => return None,
            },
            no_reply: b[2] & 1 != 0,
            serial: u32::from_le_bytes(b[8..12].try_into().unwrap()),
            ..Default::default()
        };
        let (mut sig, mut fds) = (String::new(), 0);
        for f in fields.list() {
            let [Byte(n), v] = f.list() else { return None };
            let text = || v.text().unwrap_or("").to_string();
            match n {
                1 => m.path = text(),
                2 => m.interface = text(),
                3 | 4 => m.member = text(),
                5 => m.answers = v.number()? as u32,
                6 => m.to = text(),
                7 => m.sender = text(),
                8 => sig = text(),
                9 => fds = v.number()? as usize,
                _ => {}
            }
        }
        m.body = Reader { b: b.get(b.len() - body..)?, at: 0 }.values(sig.as_bytes(), 0)?;
        Some((m, fds))
    }
}

/// The bus's end of the line to one program.
pub struct Peer {
    stream: UnixStream,
    inbox: Vec<u8>,
    outbox: Vec<u8>,
    fds: VecDeque<OwnedFd>,
    /// It has said who it is, and speaks in messages now.
    greeted: bool,
    serial: u32,
    /// It has taken its name, and so is ready to be spoken to.
    pub named: bool,
    pub closed: bool,
}

/// What the only guest of this bus is called, and what we are.
pub const GUEST: &str = ":1.1";
pub const US: &str = ":1.0";
const BUS: &str = "org.freedesktop.DBus";

impl Peer {
    pub fn new(stream: UnixStream) -> Result<Peer> {
        stream.set_nonblocking(true)?;
        Ok(Peer { stream, inbox: vec![], outbox: vec![], fds: VecDeque::new(), greeted: false, serial: 0, named: false, closed: false })
    }

    pub fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    pub fn wants_write(&self) -> bool {
        !self.outbox.is_empty()
    }

    pub fn ready(&self) -> bool {
        self.greeted && !self.closed
    }

    /// Returns the number that the answer will carry.
    pub fn send(&mut self, mut m: Message) -> u32 {
        if m.sender.is_empty() {
            m.sender = US.into();
        }
        self.serial += 1;
        m.serial = self.serial;
        let b = m.pack();
        if !self.closed && self.outbox.len() + b.len() <= LARGEST {
            self.outbox.extend(b);
            self.flush();
        }
        self.serial
    }

    pub fn flush(&mut self) {
        while !self.outbox.is_empty() {
            match self.stream.write(&self.outbox) {
                Ok(0) => return self.closed = true,
                Ok(n) => drop(self.outbox.drain(..n)),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(_) => return self.closed = true,
            }
        }
    }

    /// Messages for us. What it asks of the bus itself is dealt with here.
    pub fn receive(&mut self) -> Vec<Message> {
        self.fill();
        if !self.greeted {
            self.greet();
        }
        let mut news = vec![];
        while self.greeted {
            let n = match Message::length(&self.inbox) {
                Ok(Some(n)) if n <= self.inbox.len() => n,
                Ok(_) => break,
                Err(_) => {
                    self.closed = true;
                    break;
                }
            };
            let b: Vec<u8> = self.inbox.drain(..n).collect();
            // a message that makes no sense is skipped, and the next one read
            let Some((mut m, fds)) = Message::unpack(&b) else { continue };
            m.fds = self.fds.drain(..fds.min(self.fds.len())).collect();
            m.sender = GUEST.into();
            if m.what == What::Call && m.to == BUS {
                self.bus(m);
            } else {
                news.push(m);
            }
        }
        news
    }

    fn fill(&mut self) {
        loop {
            let mut data = [0u8; 16384];
            let mut control = [0u64; 32];
            let mut iov = libc::iovec { iov_base: data.as_mut_ptr().cast(), iov_len: data.len() };
            let mut h: libc::msghdr = unsafe { std::mem::zeroed() };
            (h.msg_iov, h.msg_iovlen) = (&mut iov, 1);
            (h.msg_control, h.msg_controllen) = (control.as_mut_ptr().cast(), std::mem::size_of_val(&control) as _);
            let n = unsafe { libc::recvmsg(self.stream.as_raw_fd(), &mut h, libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                match e.kind() {
                    ErrorKind::Interrupted => continue,
                    ErrorKind::WouldBlock => return,
                    _ => return self.closed = true,
                }
            }
            unsafe {
                let mut c = libc::CMSG_FIRSTHDR(&h);
                while !c.is_null() {
                    if ((*c).cmsg_level, (*c).cmsg_type) == (libc::SOL_SOCKET, libc::SCM_RIGHTS) {
                        let count = ((*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / 4;
                        let from = libc::CMSG_DATA(c).cast::<i32>();
                        self.fds.extend((0..count).map(|i| OwnedFd::from_raw_fd(from.add(i).read_unaligned())));
                    }
                    c = libc::CMSG_NXTHDR(&h, c);
                }
            }
            if n == 0 {
                return self.closed = true;
            }
            self.inbox.extend(&data[..n as usize]);
            if self.inbox.len() > LARGEST {
                return self.closed = true;
            }
        }
    }

    /// Lines of text come first, to settle who it is. That is known already:
    /// only one user can open this socket.
    fn greet(&mut self) {
        while !self.greeted {
            let Some(end) = self.inbox.windows(2).position(|w| w == b"\r\n") else { return };
            let line: Vec<u8> = self.inbox.drain(..end + 2).collect();
            let line = String::from_utf8_lossy(&line).trim_matches(['\0', '\r', '\n']).to_string();
            let answer = match line.split(' ').next().unwrap_or("") {
                "AUTH" if line.starts_with("AUTH EXTERNAL") => "OK 63616e646f7220736179732068692e2e\r\n",
                "AUTH" => "REJECTED EXTERNAL\r\n",
                "NEGOTIATE_UNIX_FD" => "AGREE_UNIX_FD\r\n",
                "BEGIN" => {
                    self.greeted = true;
                    return;
                }
                _ => "ERROR\r\n",
            };
            self.outbox.extend(answer.as_bytes());
            self.flush();
        }
    }

    fn bus(&mut self, m: Message) {
        let mut r = match m.member.as_str() {
            "Hello" => m.reply(vec![Value::str(GUEST)]),
            // it is the first and only owner of whatever it wants to be called
            "RequestName" | "ReleaseName" => {
                self.named = m.member == "RequestName";
                m.reply(vec![U32(1)])
            }
            "AddMatch" | "RemoveMatch" => m.reply(vec![]),
            "NameHasOwner" => m.reply(vec![Bool(m.text(0) == US)]),
            "GetNameOwner" if m.text(0) == US => m.reply(vec![Value::str(US)]),
            "GetNameOwner" => m.error("org.freedesktop.DBus.Error.NameHasNoOwner", "There is nobody of that name"),
            "GetConnectionUnixUser" => m.reply(vec![U32(0)]),
            _ => m.error("org.freedesktop.DBus.Error.UnknownMethod", "This bus is a small one"),
        };
        if !m.no_reply {
            r.sender = BUS.into();
            self.send(r);
        }
    }
}

/// Another program's end, for tests: enough to say hello and exchange
/// messages.
#[cfg(test)]
pub fn guest(mut s: UnixStream) -> Peer {
    s.write_all(b"\0AUTH EXTERNAL 393032\r\nNEGOTIATE_UNIX_FD\r\nBEGIN\r\n").unwrap();
    Peer { greeted: true, ..Peer::new(s).unwrap() }
}

/// Read what is there, for as long as something may still come.
#[cfg(test)]
fn drain(p: &mut Peer) {
    let mut b = [0; 1];
    while std::io::Read::read(&mut p.stream, &mut b).is_ok_and(|n| n > 0) {
        p.inbox.push(b[0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_survive_the_way() {
        let v = vec![
            Byte(7),
            Value::settings([("Name", Value::str("Kopfhörer")), ("Battery", Byte(80)), ("Codecs", Value::bytes(&[1, 2, 3]))]),
            Array("(yv)".into(), vec![]),
            Struct(vec![Bool(true), I16(-60), Array("s".into(), vec![Value::str("a"), Value::str("")])]),
            U64(u64::MAX),
            Array("{oa{sa{sv}}}".into(), vec![Entry(Box::new(Value::path("/org/bluez")), Box::new(Array("{sa{sv}}".into(), vec![])))]),
            F64(0.5),
            Sig("a{sv}".into()),
        ];
        let m = Message { serial: 5, path: "/a".into(), member: "Test".into(), body: v.clone(), ..Default::default() };
        let b = m.pack();
        assert_eq!(Message::length(&b).unwrap(), Some(b.len()));
        let (back, _) = Message::unpack(&b).unwrap();
        assert_eq!(back.body, v);
        assert_eq!((back.path.as_str(), back.member.as_str(), back.serial), ("/a", "Test", 5));
        assert_eq!(back.arg(1).unwrap().get("Name").unwrap().text(), Some("Kopfhörer"));
        assert_eq!(back.arg(1).unwrap().get("Codecs").unwrap().blob(), [1, 2, 3]);
        // cut short anywhere, it is refused instead of crashing
        for n in 16..b.len() {
            let _ = Message::unpack(&b[..n]);
        }
    }

    #[test]
    fn as_the_reference_writes_it() {
        // a call of Hello, as libdbus sends it
        let m = Message { serial: 1, ..Message::call(BUS, "/org/freedesktop/DBus", BUS, "Hello", vec![]) };
        let b = m.pack();
        let want = b"l\x01\0\x01\0\0\0\0\x01\0\0\0\x6d\0\0\0\x01\x01o\0\x15\0\0\0/org/freedesktop/DBus\0\0\0\x02\x01s\0\x14\0\0\0org.freedesktop.DBus\0\0\0\0\x03\x01s\0\x05\0\0\0Hello\0\0\0\x06\x01s\0\x14\0\0\0org.freedesktop.DBus\0\0\0\0";
        assert_eq!(b, want);
    }

    #[test]
    fn a_program_finds_a_bus() {
        let (a, b) = UnixStream::pair().unwrap();
        let mut bus = Peer::new(a).unwrap();
        let mut it = guest(b);
        it.send(Message::call(BUS, "/", BUS, "Hello", vec![]));
        it.send(Message { no_reply: true, ..Message::call(US, "/x", "a.b", "Do", vec![Value::str("this")]) });
        let news = bus.receive();
        assert!(bus.ready());
        assert_eq!(news.len(), 1);
        assert_eq!((news[0].member.as_str(), news[0].text(0), news[0].sender.as_str()), ("Do", "this", GUEST));
        drain(&mut it);
        let text = String::from_utf8_lossy(&it.inbox).into_owned();
        assert!(text.starts_with("OK ") && text.contains("AGREE_UNIX_FD\r\n") && text.contains(GUEST), "{text}");
    }
}
