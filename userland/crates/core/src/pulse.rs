//! The language programs speak to the sound server: PulseAudio's, which
//! nearly everything knows. Only the wire is here - packets, values, the
//! shape of sound - and a small client for Candor's own apps. The server
//! itself is in the `sound` crate.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;

pub const SOCKET: &str = "/run/user/pulse/native";
/// The version we speak. Later ones only add things nobody misses here.
pub const VERSION: u32 = 32;
/// Full volume, in PulseAudio's numbers.
pub const NORM: u32 = 0x10000;
pub const NONE: u32 = u32::MAX;

pub mod command {
    pub const ERROR: u32 = 0;
    pub const REPLY: u32 = 2;
    pub const CREATE_PLAYBACK_STREAM: u32 = 3;
    pub const DELETE_PLAYBACK_STREAM: u32 = 4;
    pub const CREATE_RECORD_STREAM: u32 = 5;
    pub const DELETE_RECORD_STREAM: u32 = 6;
    pub const EXIT: u32 = 7;
    pub const AUTH: u32 = 8;
    pub const SET_CLIENT_NAME: u32 = 9;
    pub const LOOKUP_SINK: u32 = 10;
    pub const LOOKUP_SOURCE: u32 = 11;
    pub const DRAIN_PLAYBACK_STREAM: u32 = 12;
    pub const STAT: u32 = 13;
    pub const GET_PLAYBACK_LATENCY: u32 = 14;
    pub const GET_SERVER_INFO: u32 = 20;
    pub const GET_SINK_INFO: u32 = 21;
    pub const GET_SINK_INFO_LIST: u32 = 22;
    pub const GET_SOURCE_INFO: u32 = 23;
    pub const GET_SOURCE_INFO_LIST: u32 = 24;
    pub const GET_MODULE_INFO_LIST: u32 = 26;
    pub const GET_CLIENT_INFO: u32 = 27;
    pub const GET_CLIENT_INFO_LIST: u32 = 28;
    pub const GET_SINK_INPUT_INFO: u32 = 29;
    pub const GET_SINK_INPUT_INFO_LIST: u32 = 30;
    pub const GET_SOURCE_OUTPUT_INFO: u32 = 31;
    pub const GET_SOURCE_OUTPUT_INFO_LIST: u32 = 32;
    pub const GET_SAMPLE_INFO_LIST: u32 = 34;
    pub const SUBSCRIBE: u32 = 35;
    pub const SET_SINK_VOLUME: u32 = 36;
    pub const SET_SINK_INPUT_VOLUME: u32 = 37;
    pub const SET_SOURCE_VOLUME: u32 = 38;
    pub const SET_SINK_MUTE: u32 = 39;
    pub const SET_SOURCE_MUTE: u32 = 40;
    pub const CORK_PLAYBACK_STREAM: u32 = 41;
    pub const FLUSH_PLAYBACK_STREAM: u32 = 42;
    pub const TRIGGER_PLAYBACK_STREAM: u32 = 43;
    pub const SET_DEFAULT_SINK: u32 = 44;
    pub const SET_DEFAULT_SOURCE: u32 = 45;
    pub const SET_PLAYBACK_STREAM_NAME: u32 = 46;
    pub const SET_RECORD_STREAM_NAME: u32 = 47;
    pub const KILL_CLIENT: u32 = 48;
    pub const KILL_SINK_INPUT: u32 = 49;
    pub const KILL_SOURCE_OUTPUT: u32 = 50;
    pub const LOAD_MODULE: u32 = 51;
    pub const UNLOAD_MODULE: u32 = 52;
    pub const GET_RECORD_LATENCY: u32 = 57;
    pub const CORK_RECORD_STREAM: u32 = 58;
    pub const FLUSH_RECORD_STREAM: u32 = 59;
    pub const PREBUF_PLAYBACK_STREAM: u32 = 60;
    pub const REQUEST: u32 = 61;
    pub const OVERFLOW: u32 = 62;
    pub const UNDERFLOW: u32 = 63;
    pub const PLAYBACK_STREAM_KILLED: u32 = 64;
    pub const RECORD_STREAM_KILLED: u32 = 65;
    pub const SUBSCRIBE_EVENT: u32 = 66;
    pub const MOVE_SINK_INPUT: u32 = 67;
    pub const MOVE_SOURCE_OUTPUT: u32 = 68;
    pub const SET_SINK_INPUT_MUTE: u32 = 69;
    pub const SET_PLAYBACK_STREAM_BUFFER_ATTR: u32 = 72;
    pub const SET_RECORD_STREAM_BUFFER_ATTR: u32 = 73;
    pub const UPDATE_PLAYBACK_STREAM_SAMPLE_RATE: u32 = 74;
    pub const UPDATE_RECORD_STREAM_SAMPLE_RATE: u32 = 75;
    pub const UPDATE_RECORD_STREAM_PROPLIST: u32 = 80;
    pub const UPDATE_PLAYBACK_STREAM_PROPLIST: u32 = 81;
    pub const UPDATE_CLIENT_PROPLIST: u32 = 82;
    pub const REMOVE_RECORD_STREAM_PROPLIST: u32 = 83;
    pub const REMOVE_PLAYBACK_STREAM_PROPLIST: u32 = 84;
    pub const REMOVE_CLIENT_PROPLIST: u32 = 85;
    pub const STARTED: u32 = 86;
    pub const EXTENSION: u32 = 87;
    pub const GET_CARD_INFO_LIST: u32 = 89;
    pub const SET_SOURCE_OUTPUT_VOLUME: u32 = 98;
    pub const SET_SOURCE_OUTPUT_MUTE: u32 = 99;
}

pub mod error {
    pub const ACCESS: u32 = 1;
    pub const COMMAND: u32 = 2;
    pub const INVALID: u32 = 3;
    pub const NOENTITY: u32 = 5;
    pub const PROTOCOL: u32 = 7;
    pub const TOOLARGE: u32 = 18;
    pub const NOTSUPPORTED: u32 = 19;
    pub const NOEXTENSION: u32 = 21;
}

// ---- the shape of sound ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    U8,
    Alaw,
    Ulaw,
    S16(End),
    F32(End),
    S32(End),
    S24(End),
    /// 24 bits in the lower part of 32
    S24In32(End),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Little,
    Big,
}

impl Format {
    const ALL: [Format; 13] = {
        use {End::*, Format::*};
        [U8, Alaw, Ulaw, S16(Little), S16(Big), F32(Little), F32(Big), S32(Little), S32(Big), S24(Little), S24(Big), S24In32(Little), S24In32(Big)]
    };

    pub fn from_code(c: u8) -> Option<Format> {
        Self::ALL.get(c as usize).copied()
    }

    pub fn code(self) -> u8 {
        Self::ALL.iter().position(|f| *f == self).unwrap() as u8
    }

    /// As it is called in the properties of a format.
    pub fn from_name(name: &str) -> Option<Format> {
        const NAMES: [&str; 13] =
            ["u8", "aLaw", "uLaw", "s16le", "s16be", "float32le", "float32be", "s32le", "s32be", "s24le", "s24be", "s24-32le", "s24-32be"];
        NAMES.iter().position(|n| n.eq_ignore_ascii_case(name)).map(|i| Self::ALL[i])
    }

    pub fn bytes(self) -> usize {
        match self {
            Format::U8 | Format::Alaw | Format::Ulaw => 1,
            Format::S16(_) => 2,
            Format::S24(_) => 3,
            _ => 4,
        }
    }

    /// The byte that silence is made of.
    pub fn silence(self) -> u8 {
        match self {
            Format::U8 => 0x80,
            Format::Alaw => 0xD5,
            Format::Ulaw => 0xFF,
            _ => 0,
        }
    }

    /// One sample, given its bytes.
    #[inline]
    pub fn read(self, b: &[u8]) -> f32 {
        let two = |e| if e == End::Little { i16::from_le_bytes([b[0], b[1]]) } else { i16::from_be_bytes([b[0], b[1]]) };
        let four = |e| {
            let b = [b[0], b[1], b[2], b[3]];
            if e == End::Little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
        };
        match self {
            Format::U8 => (b[0] as f32 - 128.0) / 128.0,
            Format::Alaw => alaw(b[0]) as f32 / 32768.0,
            Format::Ulaw => ulaw(b[0]) as f32 / 32768.0,
            Format::S16(e) => two(e) as f32 / 32768.0,
            Format::F32(e) => {
                let v = f32::from_bits(four(e));
                // anything can arrive here, and one of these would spoil the whole mix
                if v.is_finite() { v.clamp(-8.0, 8.0) } else { 0.0 }
            }
            Format::S32(e) => four(e) as i32 as f32 / 2_147_483_648.0,
            Format::S24(e) => {
                let v = if e == End::Little { [0, b[0], b[1], b[2]] } else { [0, b[2], b[1], b[0]] };
                i32::from_le_bytes(v) as f32 / 2_147_483_648.0
            }
            Format::S24In32(e) => ((four(e) << 8) as i32) as f32 / 2_147_483_648.0,
        }
    }

    /// Append one sample.
    #[inline]
    pub fn write(self, v: f32, out: &mut Vec<u8>) {
        let v = v.clamp(-1.0, 1.0);
        // f32 cannot hold 2^31 - 1, so go through f64 there
        let wide = || (v as f64 * 2_147_483_647.0) as i32;
        let put4 = |out: &mut Vec<u8>, e, x: u32| out.extend_from_slice(&if e == End::Little { x.to_le_bytes() } else { x.to_be_bytes() });
        match self {
            Format::U8 => out.push(((v * 127.0).round() + 128.0) as u8),
            Format::Alaw => out.push(to_alaw((v * 32767.0) as i16)),
            Format::Ulaw => out.push(to_ulaw((v * 32767.0) as i16)),
            Format::S16(e) => {
                let x = (v * 32767.0).round() as i16;
                out.extend_from_slice(&if e == End::Little { x.to_le_bytes() } else { x.to_be_bytes() });
            }
            Format::F32(e) => put4(out, e, v.to_bits()),
            Format::S32(e) => put4(out, e, wide() as u32),
            Format::S24(e) => {
                let b = (wide() >> 8).to_le_bytes();
                out.extend_from_slice(&if e == End::Little { [b[0], b[1], b[2]] } else { [b[2], b[1], b[0]] });
            }
            Format::S24In32(e) => put4(out, e, (wide() >> 8) as u32 & 0xFF_FFFF),
        }
    }
}

// The two ways telephones squeeze sound into 8 bits (G.711).

fn alaw(b: u8) -> i16 {
    let b = b ^ 0x55;
    let (e, m) = ((b >> 4) & 7, (b & 15) as i16);
    let v = if e == 0 { (m << 4) + 8 } else { ((m << 4) + 0x108) << (e - 1) };
    if b & 0x80 != 0 { v } else { -v }
}

fn ulaw(b: u8) -> i16 {
    let b = !b;
    let v = ((((b & 15) as i32) << 3) + 0x84 << ((b >> 4) & 7)) - 0x84;
    (if b & 0x80 != 0 { -v } else { v }) as i16
}

fn to_alaw(v: i16) -> u8 {
    let sign = if v >= 0 { 0x80 } else { 0 };
    let a = (v as i32).abs().min(32767) >> 4;
    let e = (a >> 4).checked_ilog2().unwrap_or(0) as i32 + (a >= 16) as i32;
    let m = if e < 2 { a & 15 } else { (a >> (e - 1)) & 15 };
    (sign | (e.min(7) << 4) as u8 | m as u8) ^ 0x55
}

fn to_ulaw(v: i16) -> u8 {
    let sign = if v < 0 { 0x80 } else { 0 };
    let a = (v as i32).abs().min(32635) + 0x84;
    let e = (a >> 7).checked_ilog2().unwrap_or(0) as i32;
    !(sign | (e << 4) as u8 | ((a >> (e + 3)) & 15) as u8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub format: Format,
    pub channels: u8,
    pub rate: u32,
}

impl Spec {
    pub fn frame(&self) -> usize {
        self.format.bytes() * self.channels as usize
    }

    pub fn per_second(&self) -> usize {
        self.frame() * self.rate as usize
    }

    pub fn valid(&self) -> bool {
        (1..=32).contains(&self.channels) && (100..=768_000).contains(&self.rate)
    }

    /// Whole frames that last this long.
    pub fn bytes_for(&self, ms: f64) -> usize {
        (ms * self.rate as f64 / 1000.0) as usize * self.frame()
    }

    pub fn usec(&self, bytes: i64) -> u64 {
        (bytes.max(0) as u128 * 1_000_000 / self.per_second().max(1) as u128) as u64
    }
}

/// Where each channel is meant to be heard: PulseAudio's position numbers.
pub type Map = Vec<u8>;

pub fn usual_map(channels: u8) -> Map {
    match channels {
        1 => vec![0],
        2 => vec![1, 2],
        3 => vec![1, 2, 7],
        4 => vec![1, 2, 5, 6],
        5 => vec![1, 2, 5, 6, 3],
        6 => vec![1, 2, 5, 6, 3, 7],
        8 => vec![1, 2, 5, 6, 3, 7, 10, 11],
        n => (0..n).map(|i| if i < 2 { i + 1 } else { 12 + i - 2 }).collect(),
    }
}

/// How much of a channel goes to the left and to the right ear.
pub fn sides(position: u8) -> (f32, f32) {
    const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match position {
        0 => (1.0, 1.0),
        1 | 8 | 10 | 45 => (1.0, 0.0),
        2 | 9 | 11 | 46 => (0.0, 1.0),
        3 | 4 | 44 | 47..=50 => (HALF, HALF),
        5 => (HALF, 0.0),
        6 => (0.0, HALF),
        // small speakers cannot play it, and the rest suffers when they try
        7 => (0.25, 0.25),
        // numbered channels: the even ones are left
        n => if n % 2 == 0 { (1.0, 0.0) } else { (0.0, 1.0) },
    }
}

pub type Props = Vec<(String, Vec<u8>)>;

/// The text behind a property.
pub fn prop<'a>(p: &'a Props, key: &str) -> Option<&'a str> {
    let v = &p.iter().find(|x| x.0 == key)?.1;
    std::str::from_utf8(v).ok().map(|s| s.trim_end_matches('\0')).filter(|s| !s.is_empty())
}

pub fn props(list: &[(&str, &str)]) -> Props {
    list.iter().map(|(k, v)| (k.to_string(), format!("{v}\0").into_bytes())).collect()
}

// ---- values on the wire ----

/// Puts a message together.
pub struct Out(pub Vec<u8>);

impl Out {
    pub fn new(command: u32, tag: u32) -> Out {
        Out(Vec::with_capacity(128)).u32(command).u32(tag)
    }

    fn put(mut self, tag: u8, b: &[u8]) -> Out {
        self.0.push(tag);
        self.0.extend_from_slice(b);
        self
    }

    pub fn u32(self, v: u32) -> Out {
        self.put(b'L', &v.to_be_bytes())
    }

    pub fn u8(self, v: u8) -> Out {
        self.put(b'B', &[v])
    }

    pub fn u64(self, v: u64) -> Out {
        self.put(b'R', &v.to_be_bytes())
    }

    pub fn s64(self, v: i64) -> Out {
        self.put(b'r', &v.to_be_bytes())
    }

    pub fn usec(self, v: u64) -> Out {
        self.put(b'U', &v.to_be_bytes())
    }

    pub fn bool(self, v: bool) -> Out {
        self.put(if v { b'1' } else { b'0' }, &[])
    }

    pub fn str(self, v: &str) -> Out {
        let mut o = self.put(b't', v.as_bytes());
        o.0.push(0);
        o
    }

    pub fn no_str(self) -> Out {
        self.put(b'N', &[])
    }

    pub fn opt_str(self, v: Option<&str>) -> Out {
        match v {
            Some(v) => self.str(v),
            None => self.no_str(),
        }
    }

    pub fn time(self, (s, us): (u32, u32)) -> Out {
        let mut o = self.put(b'T', &s.to_be_bytes());
        o.0.extend_from_slice(&us.to_be_bytes());
        o
    }

    pub fn arbitrary(self, v: &[u8]) -> Out {
        let mut o = self.put(b'x', &(v.len() as u32).to_be_bytes());
        o.0.extend_from_slice(v);
        o
    }

    pub fn spec(self, s: &Spec) -> Out {
        let mut o = self.put(b'a', &[s.format.code(), s.channels]);
        o.0.extend_from_slice(&s.rate.to_be_bytes());
        o
    }

    pub fn map(self, m: &[u8]) -> Out {
        let mut o = self.put(b'm', &[m.len() as u8]);
        o.0.extend_from_slice(m);
        o
    }

    pub fn volumes(self, v: &[u32]) -> Out {
        let mut o = self.put(b'v', &[v.len() as u8]);
        v.iter().for_each(|v| o.0.extend_from_slice(&v.to_be_bytes()));
        o
    }

    pub fn volume(self, v: u32) -> Out {
        self.put(b'V', &v.to_be_bytes())
    }

    pub fn props(self, p: &Props) -> Out {
        let mut o = self.put(b'P', &[]);
        for (k, v) in p {
            o = o.str(k).u32(v.len() as u32).arbitrary(v);
        }
        o.no_str()
    }

    /// Plain samples, which is the only thing we take.
    pub fn pcm(self) -> Out {
        self.put(b'f', &[]).u8(1).props(&Vec::new())
    }
}

/// Takes a message apart. Every step can find that the message is not what
/// it should be; `None` then.
pub struct In<'a>(pub &'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }

    fn tag(&mut self, t: u8) -> Option<()> {
        (self.take(1)?[0] == t).then_some(())
    }

    fn be32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn be64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.tag(b'L')?;
        self.be32()
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.tag(b'B')?;
        Some(self.take(1)?[0])
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.tag(b'R')?;
        self.be64()
    }

    pub fn s64(&mut self) -> Option<i64> {
        self.tag(b'r')?;
        self.be64().map(|v| v as i64)
    }

    pub fn usec(&mut self) -> Option<u64> {
        self.tag(b'U')?;
        self.be64()
    }

    pub fn bool(&mut self) -> Option<bool> {
        match self.take(1)?[0] {
            b'1' => Some(true),
            b'0' => Some(false),
            _ => None,
        }
    }

    /// The inner `None` is a string that is not there.
    pub fn str(&mut self) -> Option<Option<String>> {
        match self.take(1)?[0] {
            b'N' => Some(None),
            b't' => {
                let n = self.0.iter().position(|b| *b == 0)?;
                let s = String::from_utf8_lossy(self.take(n)?).into_owned();
                self.take(1)?;
                Some(Some(s))
            }
            _ => None,
        }
    }

    pub fn time(&mut self) -> Option<(u32, u32)> {
        self.tag(b'T')?;
        Some((self.be32()?, self.be32()?))
    }

    pub fn arbitrary(&mut self) -> Option<&'a [u8]> {
        self.tag(b'x')?;
        let n = self.be32()? as usize;
        self.take(n)
    }

    pub fn spec(&mut self) -> Option<Spec> {
        self.tag(b'a')?;
        let b = self.take(2)?;
        Some(Spec { format: Format::from_code(b[0])?, channels: b[1], rate: self.be32()? })
    }

    pub fn map(&mut self) -> Option<Map> {
        self.tag(b'm')?;
        let n = self.take(1)?[0] as usize;
        (n <= 32).then(|| self.take(n).map(|m| m.to_vec()))?
    }

    pub fn volumes(&mut self) -> Option<Vec<u32>> {
        self.tag(b'v')?;
        let n = self.take(1)?[0];
        (n <= 32).then(|| (0..n).map(|_| self.be32()).collect())?
    }

    pub fn volume(&mut self) -> Option<u32> {
        self.tag(b'V')?;
        self.be32()
    }

    pub fn props(&mut self) -> Option<Props> {
        self.tag(b'P')?;
        let mut p = Props::new();
        while let Some(k) = self.str()? {
            let n = self.u32()?;
            let v = self.arbitrary()?;
            if v.len() != n as usize || p.len() > 200 {
                return None;
            }
            p.push((k, v.to_vec()));
        }
        Some(p)
    }

    /// What kind of sound: plain samples (1) or something squeezed, and more
    /// about it.
    pub fn format(&mut self) -> Option<(u8, Props)> {
        self.tag(b'f')?;
        Some((self.u8()?, self.props()?))
    }

    pub fn end(&self) -> bool {
        self.0.is_empty()
    }
}

// ---- packets ----

const HEAD: usize = 20;
/// No packet is longer; whoever sends one is not speaking this language.
const LONGEST: usize = 16 << 20;

/// What arrives.
#[derive(Debug, PartialEq)]
pub enum Packet {
    Message(Vec<u8>),
    /// Sound for a stream, and where in it that belongs.
    Sound { stream: u32, offset: i64, seek: u8, data: Vec<u8> },
}

/// One end of a connection. Never waits, neither for reading nor for writing.
pub struct Wire {
    pub stream: UnixStream,
    inbox: Vec<u8>,
    /// How much of it has been handled already.
    done: usize,
    outbox: Vec<u8>,
    sent: usize,
    pub closed: bool,
}

impl Wire {
    pub fn new(stream: UnixStream) -> std::io::Result<Wire> {
        stream.set_nonblocking(true)?;
        Ok(Wire { stream, inbox: Vec::new(), done: 0, outbox: Vec::new(), sent: 0, closed: false })
    }

    pub fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    /// Bytes the other end has not taken yet.
    pub fn waiting(&self) -> usize {
        self.outbox.len() - self.sent
    }

    fn head(&mut self, len: usize, stream: u32, offset: i64, flags: u32) {
        let o = offset as u64;
        for v in [len as u32, stream, (o >> 32) as u32, o as u32, flags] {
            self.outbox.extend_from_slice(&v.to_be_bytes());
        }
    }

    pub fn send(&mut self, m: Out) {
        self.head(m.0.len(), NONE, 0, 0);
        self.outbox.extend_from_slice(&m.0);
        self.flush();
    }

    pub fn send_sound(&mut self, stream: u32, data: &[u8]) {
        // the other end may have a limit of its own per packet
        for d in data.chunks(64 << 10) {
            self.head(d.len(), stream, 0, 0);
            self.outbox.extend_from_slice(d);
        }
        self.flush();
    }

    pub fn flush(&mut self) {
        while self.waiting() > 0 && !self.closed {
            match self.stream.write(&self.outbox[self.sent..]) {
                Ok(0) => self.closed = true,
                Ok(n) => self.sent += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => self.closed = true,
            }
        }
        if self.waiting() == 0 {
            self.outbox.clear();
            self.sent = 0;
            self.outbox.shrink_to(64 << 10);
        } else if self.sent > 1 << 20 {
            self.outbox.drain(..self.sent);
            self.sent = 0;
        }
    }

    /// Read what has arrived, at most about `most` bytes.
    pub fn fill(&mut self, most: usize) {
        if self.done > 0 {
            self.inbox.drain(..self.done);
            self.done = 0;
        }
        if self.inbox.is_empty() {
            self.inbox.shrink_to(64 << 10);
        }
        let mut buf = [0u8; 32768];
        let mut got = 0;
        while got < most && !self.closed {
            match self.stream.read(&mut buf) {
                Ok(0) => self.closed = true,
                Ok(n) => {
                    self.inbox.extend_from_slice(&buf[..n]);
                    got += n;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => self.closed = true,
            }
        }
    }

    /// The next whole packet of those that were read.
    pub fn next(&mut self) -> Option<Packet> {
        let b = &self.inbox[self.done..];
        if b.len() < HEAD {
            return None;
        }
        let w = |i: usize| u32::from_be_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        let (len, stream, flags) = (w(0) as usize, w(1), w(4));
        // shared memory was never agreed on
        if len > LONGEST || flags & 0xFFFF_FF00 != 0 {
            self.closed = true;
            return None;
        }
        let data = b.get(HEAD..HEAD + len)?.to_vec();
        let offset = ((w(2) as u64) << 32 | w(3) as u64) as i64;
        self.done += HEAD + len;
        Some(if stream == NONE { Packet::Message(data) } else { Packet::Sound { stream, offset, seek: flags as u8, data } })
    }
}

// ---- a client ----

/// Plays sound, for Candor's own apps. Stereo, 32-bit floats.
pub struct Player {
    wire: Wire,
    stream: u32,
    pub rate: u32,
    /// Bytes the server would like to have.
    wanted: i64,
    tag: u32,
    written: i64,
    /// The last word from the server: how much was still to come (frames) of
    /// all that was written up to then (bytes), and when it said so.
    heard: Option<(f64, i64, std::time::Instant)>,
    /// The question it has not answered yet, and what was written before it.
    asked: Option<(u32, i64)>,
    pub corked: bool,
}

const FRAME: i64 = 8;

impl Player {
    /// `buffer`: seconds of sound the server keeps in hand. The more, the
    /// less often anyone has to wake up.
    pub fn new(app: &str, title: &str, rate: u32, buffer: f32) -> std::io::Result<Player> {
        let path = std::env::var("CANDOR_SOUND").unwrap_or_else(|_| SOCKET.into());
        let bad = || std::io::Error::other("The sound server says something unexpected");
        let mut wire = Wire::new(UnixStream::connect(path)?)?;
        wire.send(Out::new(command::AUTH, 0).u32(VERSION).arbitrary(&[0; 256]));
        wire.send(Out::new(command::SET_CLIENT_NAME, 1).props(&props(&[("application.name", app)])));
        let spec = Spec { format: Format::F32(End::Little), channels: 2, rate };
        let most = (rate as f32 * buffer) as u32 * FRAME as u32;
        let mut o = Out::new(command::CREATE_PLAYBACK_STREAM, 2).spec(&spec).map(&[1, 2]).u32(NONE).no_str();
        o = o.u32(NONE).bool(false).u32(most).u32(FRAME as u32 * rate / 20).u32(most / 4).u32(0).volumes(&[NORM, NORM]);
        for _ in 0..7 {
            o = o.bool(false);
        }
        o = o.bool(false).bool(false).props(&props(&[("media.name", title), ("media.role", "music")]));
        o = o.bool(false).bool(false).bool(false).bool(false).bool(false).bool(false).bool(false).u8(1).pcm();
        wire.send(o);
        let mut p = Player { wire, stream: NONE, rate, wanted: 0, tag: 3, written: 0, heard: None, asked: None, corked: false };
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while p.stream == NONE {
            let mut f = libc::pollfd { fd: p.wire.fd(), events: libc::POLLIN, revents: 0 };
            unsafe { libc::poll(&mut f, 1, 200) };
            p.wire.fill(1 << 20);
            while let Some(Packet::Message(m)) = p.wire.next() {
                let mut i = In(&m);
                match (i.u32(), i.u32()) {
                    (Some(command::REPLY), Some(2)) => {
                        p.stream = i.u32().ok_or_else(bad)?;
                        i.u32().ok_or_else(bad)?;
                        p.wanted = i.u32().ok_or_else(bad)? as i64;
                        break;
                    }
                    (Some(command::REPLY), _) => {}
                    _ => return Err(bad()),
                }
            }
            if p.wire.closed || std::time::Instant::now() > end {
                return Err(std::io::Error::other("The sound server does not answer"));
            }
        }
        Ok(p)
    }

    pub fn fd(&self) -> RawFd {
        self.wire.fd()
    }

    pub fn gone(&self) -> bool {
        self.wire.closed
    }

    /// See what the server has to say.
    pub fn listen(&mut self) {
        self.wire.flush();
        self.wire.fill(1 << 20);
        while let Some(p) = self.wire.next() {
            let Packet::Message(m) = p else { continue };
            let mut i = In(&m);
            match (i.u32(), i.u32()) {
                (Some(command::REQUEST), _) => {
                    i.u32();
                    self.wanted += i.u32().unwrap_or(0) as i64;
                }
                (Some(command::PLAYBACK_STREAM_KILLED), _) => self.wire.closed = true,
                (Some(command::REPLY), Some(t)) if self.asked.is_some_and(|a| a.0 == t) => {
                    let (_, before) = self.asked.take().unwrap();
                    let on_its_way = i.usec().unwrap_or(0) as f64 / 1e6 * self.rate as f64;
                    let _ = (i.usec(), i.bool(), i.time(), i.time());
                    if let (Some(write), Some(read)) = (i.s64(), i.s64()) {
                        let queued = (write - read).max(0) as f64 / FRAME as f64;
                        self.heard = Some((queued + on_its_way, before, std::time::Instant::now()));
                    }
                }
                _ => {}
            }
        }
    }

    /// Frames the server would take now.
    pub fn room(&self) -> usize {
        (self.wanted / FRAME).max(0) as usize
    }

    /// Left, right, left, right…
    pub fn write(&mut self, samples: &[f32]) {
        let b: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.wanted -= b.len() as i64;
        self.written += b.len() as i64;
        self.wire.send_sound(self.stream, &b);
    }

    fn say(&mut self, o: impl FnOnce(u32) -> Out) -> u32 {
        self.tag += 1;
        self.wire.send(o(self.tag));
        self.tag
    }

    pub fn cork(&mut self, on: bool) {
        // where it stands now still counts, but the clock stops
        self.corked = on;
        self.heard = None;
        let s = self.stream;
        self.say(|t| Out::new(command::CORK_PLAYBACK_STREAM, t).u32(s).bool(on));
    }

    /// Throw away what has not been played yet.
    pub fn flush(&mut self) {
        let s = self.stream;
        self.say(|t| Out::new(command::FLUSH_PLAYBACK_STREAM, t).u32(s));
        self.heard = None;
        self.asked = None;
    }

    /// Play what is there even if it is little, because no more will come.
    pub fn finish(&mut self) {
        let s = self.stream;
        self.say(|t| Out::new(command::DRAIN_PLAYBACK_STREAM, t).u32(s));
    }

    pub fn title(&mut self, title: &str) {
        let s = self.stream;
        self.say(|t| Out::new(command::SET_PLAYBACK_STREAM_NAME, t).u32(s).str(title));
    }

    /// Ask how far it is. The answer comes with `listen`.
    pub fn ask_time(&mut self) {
        if self.asked.is_none() {
            let s = self.stream;
            let tag = self.say(|t| Out::new(command::GET_PLAYBACK_LATENCY, t).u32(s).time((0, 0)));
            self.asked = Some((tag, self.written));
        }
    }

    /// Frames that were written but cannot be heard yet.
    pub fn pending(&self) -> Option<f64> {
        let (behind, before, at) = self.heard?;
        let since = if self.corked { 0.0 } else { at.elapsed().as_secs_f64() * self.rate as f64 };
        Some((behind + (self.written - before) as f64 / FRAME as f64 - since).max(0.0))
    }

    /// Frames written since the beginning.
    pub fn written(&self) -> i64 {
        self.written / FRAME
    }

    /// The server has not taken everything yet.
    pub fn stuck(&self) -> bool {
        self.wire.waiting() > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_survive_the_wire() {
        let spec = Spec { format: Format::S24In32(End::Big), channels: 6, rate: 96_000 };
        let p = props(&[("media.name", "Käse"), ("x", "")]);
        let o = Out::new(3, 9).spec(&spec).map(&usual_map(6)).opt_str(None).str("hi").bool(true).volumes(&[1, NORM]);
        let o = o.props(&p).pcm().usec(5).s64(-7).u64(8).time((1, 2)).volume(3).u8(4).arbitrary(b"abc");
        let mut i = In(&o.0);
        assert_eq!((i.u32(), i.u32()), (Some(3), Some(9)));
        assert_eq!(i.spec(), Some(spec));
        assert_eq!(i.map(), Some(vec![1, 2, 5, 6, 3, 7]));
        assert_eq!((i.str(), i.str()), (Some(None), Some(Some("hi".into()))));
        assert_eq!((i.bool(), i.volumes()), (Some(true), Some(vec![1, NORM])));
        let q = i.props().unwrap();
        assert_eq!((prop(&q, "media.name"), prop(&q, "x"), prop(&q, "y")), (Some("Käse"), None, None));
        assert_eq!(i.format(), Some((1, vec![])));
        assert_eq!((i.usec(), i.s64(), i.u64(), i.time(), i.volume(), i.u8()), (Some(5), Some(-7), Some(8), Some((1, 2)), Some(3), Some(4)));
        assert_eq!(i.arbitrary(), Some(&b"abc"[..]));
        assert!(i.end());
    }

    #[test]
    fn nonsense_is_refused_without_panicking() {
        let o = Out::new(3, 9).props(&props(&[("a", "b")])).spec(&Spec { format: Format::U8, channels: 1, rate: 8000 });
        for cut in 0..o.0.len() {
            let mut i = In(&o.0[..cut]);
            let all = (|| {
                i.u32()?;
                i.u32()?;
                i.props()?;
                i.spec()
            })();
            assert!(all.is_none());
        }
        // a length that promises more than there is
        assert!(In(b"x\xff\xff\xff\xff12").arbitrary().is_none());
        assert!(In(b"a\x40\x02\0\0\0\0").spec().is_none());
        assert!(In(b"v\xff").volumes().is_none());
    }

    #[test]
    fn samples_keep_their_value() {
        for f in Format::ALL {
            let lossy = matches!(f, Format::U8 | Format::Alaw | Format::Ulaw);
            for v in [-1.0f32, -0.5, -0.013, 0.0, 0.25, 0.7, 1.0] {
                let mut b = vec![];
                f.write(v, &mut b);
                assert_eq!(b.len(), f.bytes());
                let got = f.read(&b);
                assert!((got - v).abs() < if lossy { 0.03 } else { 0.0001 }, "{f:?} {v} became {got}");
            }
            assert!(f.read(&[f.silence(); 4]).abs() < 0.001, "{f:?}");
            assert_eq!(Format::from_code(f.code()), Some(f));
        }
        assert_eq!(Format::F32(End::Little).read(&f32::NAN.to_le_bytes()), 0.0);
    }

    #[test]
    fn packets_cross_in_pieces() {
        let (a, b) = UnixStream::pair().unwrap();
        let (mut a, mut b) = (Wire::new(a).unwrap(), Wire::new(b).unwrap());
        let long = vec![7u8; 150_000];
        a.send(Out::new(command::STAT, 1));
        a.send_sound(4, &long);
        let mut got = vec![];
        let mut m = 0;
        for _ in 0..100 {
            a.flush();
            b.fill(10_000);
            while let Some(p) = b.next() {
                match p {
                    Packet::Message(_) => m += 1,
                    Packet::Sound { stream: 4, offset: 0, seek: 0, data } => got.extend(data),
                    p => panic!("{p:?}"),
                }
            }
        }
        assert_eq!((m, got), (1, long));
        // garbage closes the connection instead of filling the memory
        a.stream.write_all(&[0xff; 40]).unwrap();
        b.fill(1000);
        assert!(b.next().is_none() && b.closed);
    }
}
