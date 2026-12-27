//! Headphones that are connected through the air. Music goes to them packed
//! as SBC, a packet at a time and never faster than it is played: what
//! arrives too early is lost as surely as what arrives too late. When their
//! microphone is needed as well, everything goes through a narrow line in
//! both directions, as on the phone.

use candor_core::sbc::{Decoder, Encoder, SPEECH, Setup};
use std::collections::VecDeque;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::{Duration, Instant};

fn send(fd: &OwnedFd, b: &[u8]) -> Result<()> {
    match unsafe { libc::send(fd.as_raw_fd(), b.as_ptr().cast(), b.len(), libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) } {
        -1 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}

fn dry() -> Error {
    Error::from_raw_os_error(libc::EPIPE)
}

fn gone(e: Error) -> Error {
    if e.kind() == ErrorKind::WouldBlock { e } else { Error::from_raw_os_error(libc::ENODEV) }
}

struct Packet {
    /// Which moment of the sound it begins with.
    at: u64,
    b: Vec<u8>,
}

pub struct Music {
    fd: OwnedFd,
    enc: Encoder,
    /// Frames that fit into a packet.
    fit: usize,
    held: Vec<f32>,
    began: Option<Instant>,
    /// Moments that were written, and that were packed.
    moved: u64,
    packed: u64,
    out: VecDeque<Packet>,
    number: u16,
    stamp: u32,
    /// How long the headphones themselves keep it.
    late: Duration,
    best: usize,
    /// When something had to be thrown away.
    lost: VecDeque<Instant>,
    eased: Instant,
}

/// Later than this, a packet is of no use any more.
const TOO_LATE: Duration = Duration::from_millis(150);
/// Below this, it sounds worse than a gap now and then.
const LEAST: usize = 28;

impl Music {
    pub fn new(fd: OwnedFd, setup: Setup, mtu: usize, late: u32) -> Music {
        // What the kernel holds back cannot be made smaller when the
        // connection turns bad, so it gets little.
        let room = (mtu as i32 * 3).max(4096);
        unsafe { libc::setsockopt(fd.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF, (&raw const room).cast(), 4) };
        // a head of 12 bytes, and one that counts frames up to 15
        let fit = (mtu.saturating_sub(13) / setup.bytes()).clamp(1, 15);
        Music {
            fd,
            enc: Encoder::new(setup),
            fit,
            held: vec![],
            began: None,
            moved: 0,
            packed: 0,
            out: VecDeque::new(),
            number: 0,
            stamp: 0,
            late: Duration::from_millis(late as u64),
            best: setup.pool,
            lost: VecDeque::new(),
            eased: Instant::now(),
        }
    }

    pub fn rate(&self) -> u32 {
        self.enc.setup.rate
    }

    fn played(&self) -> u64 {
        self.began.map_or(0, |b| (b.elapsed().as_secs_f64() * self.rate() as f64) as u64)
    }

    pub fn start(&mut self) {
        self.began = Some(Instant::now());
    }

    pub fn stop(&mut self) {
        self.held.clear();
        self.out.clear();
        (self.began, self.moved, self.packed) = (None, 0, 0);
    }

    pub fn queued(&self) -> Result<usize> {
        self.moved.checked_sub(self.played()).map(|n| n as usize).ok_or_else(dry)
    }

    pub fn delay(&self) -> usize {
        self.queued().unwrap_or(0) + (self.late.as_secs_f64() * self.rate() as f64) as usize
    }

    pub fn write(&mut self, pairs: &[f32]) {
        self.moved += pairs.len() as u64 / 2;
        self.held.extend(pairs);
        let one = self.enc.setup.moments() * 2;
        let whole = self.held.len() / one * one;
        for frames in self.held[..whole].chunks(one * self.fit) {
            let count = frames.len() / one;
            let mut b = Vec::with_capacity(13 + count * self.enc.setup.bytes());
            b.extend([0x80, 0x60]);
            b.extend(self.number.to_be_bytes());
            b.extend(self.stamp.to_be_bytes());
            b.extend([0, 0, 0, 1, count as u8]);
            frames.chunks_exact(one).for_each(|f| self.enc.frame(f, &mut b));
            self.out.push_back(Packet { at: self.packed, b });
            self.number = self.number.wrapping_add(1);
            self.stamp = self.stamp.wrapping_add((frames.len() / 2) as u32);
            self.packed += frames.len() as u64 / 2;
        }
        self.held.drain(..whole);
    }

    /// Send what is due. Returns when to come back.
    pub fn pump(&mut self) -> Result<Duration> {
        let long = Duration::from_secs(3600);
        if self.began.is_none() {
            return Ok(long);
        }
        let (now, played, rate) = (Instant::now(), self.played(), self.rate() as f64);
        let limit = (TOO_LATE.as_secs_f64() * rate) as u64;
        while let Some(p) = self.out.front() {
            if p.at > played {
                return Ok(Duration::from_secs_f64((p.at - played) as f64 / rate) + Duration::from_micros(200));
            }
            match send(&self.fd, &p.b) {
                Ok(()) => {
                    self.out.pop_front();
                    // back to better sound, a step at a time, once it is calm
                    if self.enc.setup.pool < self.best && self.eased.elapsed() > Duration::from_secs(15) {
                        self.enc.setup.pool = (self.enc.setup.pool + 4).min(self.best);
                        self.eased = now;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    let behind = played - p.at;
                    if behind > limit / 3 && self.enc.setup.pool > LEAST.min(self.best) && self.eased.elapsed() > Duration::from_millis(300) {
                        self.enc.setup.pool = (self.enc.setup.pool * 3 / 4).max(LEAST.min(self.best));
                        self.eased = now;
                    }
                    if behind > limit {
                        self.out.pop_front();
                        self.lost.push_back(now);
                        self.lost.truncate(100);
                        continue;
                    }
                    return Ok(Duration::from_millis(4));
                }
                Err(e) => return Err(gone(e)),
            }
        }
        Ok(long)
    }

    /// Sound got lost on the way, again and again, a moment ago.
    pub fn weak(&mut self) -> bool {
        while self.lost.front().is_some_and(|l| l.elapsed() > Duration::from_secs(30)) {
            self.lost.pop_front();
        }
        self.lost.len() >= 3
    }
}

pub struct Call {
    fd: OwnedFd,
    /// mSBC at 16 kHz, or bare samples at 8 kHz.
    wide: bool,
    /// Still to be said, and what was heard, as single samples.
    out: VecDeque<f32>,
    heard: Vec<f32>,
    /// Packed and not sent yet; arrived and not unpacked yet.
    ready: VecDeque<u8>,
    raw: Vec<u8>,
    enc: Encoder,
    dec: Decoder,
    number: usize,
    began: bool,
    /// When something last arrived.
    alive: Instant,
}

/// The second byte in front of every packed piece of speech: which one it is.
const NUMBERS: [u8; 4] = [0x08, 0x38, 0xc8, 0xf8];

impl Call {
    pub fn new(fd: OwnedFd, wide: bool) -> Call {
        Call {
            fd,
            wide,
            out: VecDeque::new(),
            heard: vec![],
            ready: VecDeque::new(),
            raw: vec![],
            enc: Encoder::new(SPEECH),
            dec: Decoder::new(),
            number: 0,
            began: false,
            alive: Instant::now(),
        }
    }

    pub fn fd(&self) -> i32 {
        self.fd.as_raw_fd()
    }

    pub fn rate(&self) -> u32 {
        if self.wide { 16_000 } else { 8_000 }
    }

    pub fn start(&mut self) {
        self.began = true;
    }

    pub fn stop(&mut self) {
        self.began = false;
        self.out.clear();
    }

    pub fn queued(&self) -> Result<usize> {
        if self.out.is_empty() && self.began { Err(dry()) } else { Ok(self.out.len()) }
    }

    pub fn write(&mut self, pairs: &[f32]) {
        self.out.extend(pairs.chunks_exact(2).map(|p| (p[0] + p[1]) / 2.0));
    }

    /// What was heard since the last time, as pairs.
    pub fn read(&mut self, out: &mut Vec<f32>) {
        out.extend(self.heard.drain(..).flat_map(|v| [v, v]));
    }

    /// The headset sets the pace: for every packet that arrives, one goes
    /// back, just as large.
    pub fn pump(&mut self) -> Result<()> {
        loop {
            let mut b = [0u8; 1024];
            let n = unsafe { libc::recv(self.fd.as_raw_fd(), b.as_mut_ptr().cast(), b.len(), libc::MSG_DONTWAIT) };
            if n < 0 {
                let e = Error::last_os_error();
                if e.kind() == ErrorKind::WouldBlock {
                    // one that never says anything is not there
                    return if self.alive.elapsed() > Duration::from_secs(5) { Err(Error::from_raw_os_error(libc::ENODEV)) } else { Ok(()) };
                }
                return Err(gone(e));
            }
            if n == 0 {
                return Err(Error::from_raw_os_error(libc::ENODEV));
            }
            self.alive = Instant::now();
            self.arrived(&b[..n as usize]);
            while self.ready.len() < n as usize {
                self.pack();
            }
            let back: Vec<u8> = self.ready.drain(..n as usize).collect();
            match send(&self.fd, &back) {
                Err(e) if e.kind() != ErrorKind::WouldBlock => return Err(gone(e)),
                _ => {}
            }
        }
    }

    fn arrived(&mut self, b: &[u8]) {
        if self.wide {
            self.raw.extend(b);
            // Packets need not begin where a piece begins.
            while let Some(at) = self.raw.windows(3).position(|w| w[0] == 1 && NUMBERS.contains(&w[1]) && w[2] == 0xad) {
                if self.raw.len() < at + 59 {
                    self.raw.drain(..at);
                    break;
                }
                let mut pairs = vec![];
                if self.dec.frame(&self.raw[at + 2..at + 59], &mut pairs).is_none() {
                    pairs = vec![0.0; 240]; // damaged on the way
                }
                self.heard.extend(pairs.iter().step_by(2));
                self.raw.drain(..at + 59);
            }
            if self.raw.len() > 512 {
                self.raw.clear();
            }
        } else {
            self.heard.extend(b.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0));
        }
        // nobody listens at the moment
        let most = self.rate() as usize / 4;
        if self.heard.len() > most {
            self.heard.drain(..self.heard.len() - most);
        }
    }

    fn pack(&mut self) {
        let mut take = |n: usize| -> Vec<f32> { (0..n).map(|_| self.out.pop_front().unwrap_or(0.0)).collect() };
        if self.wide {
            let pairs: Vec<f32> = take(120).into_iter().flat_map(|v| [v, v]).collect();
            let mut b = vec![1, NUMBERS[self.number % 4]];
            self.enc.frame(&pairs, &mut b);
            b.push(0);
            self.number += 1;
            self.ready.extend(b);
        } else {
            self.ready.extend(take(60).iter().flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(kind: i32) -> (OwnedFd, OwnedFd) {
        use std::os::fd::FromRawFd;
        let mut f = [0; 2];
        assert_eq!(unsafe { libc::socketpair(libc::AF_UNIX, kind, 0, f.as_mut_ptr()) }, 0);
        unsafe { (OwnedFd::from_raw_fd(f[0]), OwnedFd::from_raw_fd(f[1])) }
    }

    fn recv(fd: &OwnedFd) -> Option<Vec<u8>> {
        let mut b = vec![0; 2048];
        let n = unsafe { libc::recv(fd.as_raw_fd(), b.as_mut_ptr().cast(), b.len(), libc::MSG_DONTWAIT) };
        (n >= 0).then(|| b[..n as usize].to_vec())
    }

    #[test]
    fn music_goes_out_at_the_speed_it_is_played() {
        let (a, b) = pair(libc::SOCK_SEQPACKET);
        let setup = Setup::from_config(&Setup::choose(&[0xff, 0xff, 2, 53]).unwrap()).unwrap();
        let mut m = Music::new(a, setup, 672, 150);
        assert_eq!(m.fit, 5);
        m.write(&vec![0.1; 8820 * 2]); // a fifth of a second
        assert_eq!(m.pump().unwrap(), Duration::from_secs(3600));
        m.start();
        let (began, mut got) = (Instant::now(), vec![]);
        while m.queued().is_ok() {
            let wait = m.pump().unwrap().min(Duration::from_millis(20));
            while let Some(p) = recv(&b) {
                got.push((began.elapsed().as_millis(), p));
            }
            std::thread::sleep(wait);
        }
        let took = began.elapsed().as_millis();
        assert!((190..300).contains(&took), "{took}");
        // 68 whole frames, five to a packet
        assert_eq!(got.len(), 14);
        assert!(got[7].0 >= 90 && got[13].0 >= 170, "{:?}", got.iter().map(|g| g.0).collect::<Vec<_>>());
        for (i, (_, p)) in got.iter().enumerate() {
            assert_eq!((p[0], p[1], p[3] as usize), (0x80, 0x60, i));
            assert_eq!(u32::from_be_bytes(p[4..8].try_into().unwrap()), i as u32 * 640);
            assert_eq!(p.len(), 13 + p[12] as usize * 119);
        }
        assert!(!m.weak());
    }

    #[test]
    fn a_bad_connection_costs_quality_first() {
        let (a, _b) = pair(libc::SOCK_SEQPACKET);
        let setup = Setup::from_config(&Setup::choose(&[0xff, 0xff, 2, 53]).unwrap()).unwrap();
        let mut m = Music::new(a, setup, 672, 150);
        m.write(&vec![0.1; 44100 * 2]);
        m.start();
        let began = Instant::now();
        // nobody takes anything at the other end
        while began.elapsed() < Duration::from_millis(900) {
            m.pump().unwrap();
            m.write(&[0.0; 441 * 2]);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(m.enc.setup.pool <= 30, "{}", m.enc.setup.pool);
        assert!(m.weak());
    }

    #[test]
    fn a_call_goes_both_ways() {
        for wide in [true, false] {
            let (a, b) = pair(libc::SOCK_SEQPACKET);
            let (mut us, mut them) = (Call::new(a, wide), Call::new(b, wide));
            let rate = us.rate() as f32;
            let tone: Vec<f32> = (0..us.rate() as usize * 3).flat_map(|i| [(i as f32 * 500.0 * 6.2832 / rate).sin() * 0.5; 2]).collect();
            us.write(&tone);
            us.start();
            let mut heard = vec![];
            // in pieces that have nothing to do with where frames begin
            for _ in 0..400 {
                while them.ready.len() < 48 {
                    them.pack();
                }
                let piece: Vec<u8> = them.ready.drain(..48).collect();
                send(&them.fd, &piece).unwrap();
                us.pump().unwrap();
                if let Some(p) = recv(&them.fd) {
                    assert_eq!(p.len(), 48);
                    them.arrived(&p);
                }
                them.read(&mut heard);
            }
            let loud = heard.iter().map(|v| v * v).sum::<f32>() / heard.len() as f32;
            assert!((0.09..0.14).contains(&loud), "{wide}: {loud}");
            assert!(us.queued().is_ok());
        }
    }
}
