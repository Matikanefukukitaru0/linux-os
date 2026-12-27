//! Getting things from the internet, over connections where the other side has
//! to prove who it is.

use candor_core::clock;
use candor_core::settings::Settings;
use ring::digest;
use std::io::{Error, Read};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ureq::tls::{PemItem, RootCerts, TlsConfig};

/// Whom to believe on the web: the same list that programs from elsewhere use.
const TRUSTED: &str = "/etc/ssl/certs/ca-certificates.crt";
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// The name was not found, or nobody answered. Worth another try.
    NoAnswer,
    /// Whoever answered could not prove to be the one that was asked.
    Impostor,
    /// Proofs are only valid for some time, and this PC's clock is outside.
    Clock,
    /// It is not there, or the server is in trouble: the number it gave.
    Refused(u16),
    Said(String),
}

impl Fault {
    /// What it means, when it was `who` that was asked.
    pub fn plain(&self, who: &str) -> String {
        match self {
            Fault::NoAnswer => format!("{who} did not answer. Either this PC is not online, or {who} has trouble of its own. Try again in a while."),
            Fault::Impostor => format!(
                "Something else answered in place of {who}, so nothing was fetched. Networks that want you to sign in first do that, \
                 and so do some filters in companies and schools. Another network should work."
            ),
            Fault::Clock => {
                let s = Settings::load();
                let l = clock::local(&s.zone, clock::now());
                format!(
                    "This PC's clock is wrong: it says {}, {}. With a wrong clock nobody can check who is who on the internet. \
                     Candor tried to set it over the internet, and got no answer. It can also be set in the PC's firmware, \
                     which opens with a key such as F2, F10 or Del right after switching on.",
                    l.date(),
                    l.time(s.clock_24h)
                )
            }
            Fault::Refused(404 | 410) => format!("{who} does not have it any more in the place where Candor looks for it. That is a mistake in Candor, not yours."),
            Fault::Refused(n) => format!("{who} answered that it cannot deliver right now (error {n}). Try again in a while."),
            Fault::Said(s) => s.clone(),
        }
    }
}

fn fault(e: ureq::Error) -> Fault {
    use ureq::Error as E;
    match e {
        E::StatusCode(n) => Fault::Refused(n),
        E::Rustls(e) => impostor(&e),
        E::Io(e) => match e.get_ref().and_then(|x| x.downcast_ref::<rustls::Error>()) {
            Some(t) => impostor(t),
            None => Fault::NoAnswer,
        },
        E::Tls(_) => Fault::Impostor,
        E::HostNotFound | E::Timeout(_) | E::ConnectionFailed => Fault::NoAnswer,
        // not a web server at all, or one that got stuck
        _ => Fault::NoAnswer,
    }
}

fn impostor(e: &rustls::Error) -> Fault {
    use rustls::CertificateError as C;
    match e {
        rustls::Error::InvalidCertificate(C::Expired | C::ExpiredContext { .. } | C::NotValidYet | C::NotValidYetContext { .. }) => Fault::Clock,
        rustls::Error::InvalidCertificate(_) => Fault::Impostor,
        // cut off in the middle
        _ => Fault::NoAnswer,
    }
}

#[derive(Clone)]
pub struct Web {
    agent: ureq::Agent,
}

impl Web {
    pub fn new() -> Result<Web, Fault> {
        let pem = std::fs::read(TRUSTED).map_err(|e| Fault::Said(format!("The list of whom to trust on the internet cannot be read: {e}")))?;
        Web::trusting(&pem)
    }

    fn trusting(pem: &[u8]) -> Result<Web, Fault> {
        let certs: Vec<_> = ureq::tls::parse_pem(pem).filter_map(|i| if let Ok(PemItem::Certificate(c)) = i { Some(c) } else { None }).collect();
        // The library would rather have the other one, which also guards secrets
        // against computers of the far future. There are none in a download
        // that everybody can get, and this one is a tenth of the size.
        #[allow(deprecated)]
        let ciphers = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::new_with_certs(&certs))
            .unversioned_rustls_crypto_provider(Arc::new(ciphers))
            .build();
        let c = ureq::Agent::config_builder()
            .https_only(true)
            .tls_config(tls)
            // no name, no version: nobody needs to know more
            .user_agent("Mozilla/5.0 (X11; Linux x86_64)")
            .proxy(None)
            .timeout_resolve(Some(PATIENCE))
            .timeout_connect(Some(PATIENCE))
            .timeout_recv_response(Some(PATIENCE))
            .timeout_per_read(Some(PATIENCE))
            .build();
        Ok(Web { agent: c.into() })
    }

    /// A small text file.
    pub fn text(&self, url: &str) -> Result<String, Fault> {
        String::from_utf8(self.bytes(url, 16 << 20)?).map_err(|_| Fault::Said("The answer makes no sense.".into()))
    }

    /// A small file of any kind, up to so many bytes.
    pub fn bytes(&self, url: &str, most: u64) -> Result<Vec<u8>, Fault> {
        let mut r = self.agent.get(url).call().map_err(fault)?;
        let mut b = Vec::new();
        r.body_mut().as_reader().take(most).read_to_end(&mut b).map_err(|_| Fault::NoAnswer)?;
        Ok(b)
    }

    /// A large file, to be read as it arrives. If the connection breaks, it
    /// goes on where it was; `tell` hears about both.
    pub fn stream<'a>(&self, url: &str, stop: &'a AtomicBool, tell: &'a dyn Fn(Flow)) -> Result<Stream<'a>, Fault> {
        self.part(url, 0, u64::MAX, stop, tell)
    }

    /// The same for a piece out of the middle: the bytes from `at` up to `end`.
    pub fn part<'a>(&self, url: &str, at: u64, end: u64, stop: &'a AtomicBool, tell: &'a dyn Fn(Flow)) -> Result<Stream<'a>, Fault> {
        let mut s = Stream {
            web: self.clone(),
            url: url.into(),
            body: None,
            at,
            end,
            skip: 0,
            total: 0,
            hash: digest::Context::new(&digest::SHA512),
            stop,
            tell,
            broken: None,
        };
        s.connect()?;
        Ok(s)
    }
}

/// How a download is coming along.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Flow {
    Arrived { bytes: u64, of: u64 },
    /// The connection is broken, and it is trying to get it back.
    Waiting,
}

pub struct Stream<'a> {
    web: Web,
    url: String,
    body: Option<ureq::BodyReader<'static>>,
    at: u64,
    end: u64,
    /// Bytes to pass over, if the server can only start from the beginning.
    skip: u64,
    pub total: u64,
    hash: digest::Context,
    stop: &'a AtomicBool,
    tell: &'a dyn Fn(Flow),
    broken: Option<Instant>,
}

impl Stream<'_> {
    fn connect(&mut self) -> Result<(), Fault> {
        let mut q = self.web.agent.get(&self.url);
        if self.end < u64::MAX {
            q = q.header("Range", format!("bytes={}-{}", self.at, self.end - 1));
        } else if self.at > 0 {
            q = q.header("Range", format!("bytes={}-", self.at));
        }
        let r = q.call().map_err(fault)?;
        let get = |k: &str| r.headers().get(k).and_then(|v| v.to_str().ok());
        let length: Option<u64> = get("content-length").and_then(|v| v.trim().parse().ok());
        // "bytes 100-199/200"
        let range = get("content-range").and_then(|v| v.trim().strip_prefix("bytes ")?.split_once('/')).and_then(|(r, all)| Some((r.split('-').next()?.parse().ok()?, all.parse().ok()?)));
        let (from, all) = match (r.status().as_u16(), range) {
            (206, Some(r)) => r,
            _ => (0, length.ok_or(Fault::Said("The server does not say how large the file is.".into()))?),
        };
        if from > self.at || self.total > 0 && all != self.total {
            return Err(Fault::Said("The file on the server changed in the middle of the download. Please start again.".into()));
        }
        self.total = all;
        if self.end < u64::MAX && self.end > all {
            return Err(Fault::Said("The file on the server is shorter than it should be.".into()));
        }
        self.skip = self.at - from;
        self.body = Some(r.into_body().into_reader());
        Ok(())
    }

    /// Read to the very end. Then the checksum of all of it, as text.
    pub fn sum(mut self) -> std::io::Result<String> {
        std::io::copy(&mut self, &mut std::io::sink())?;
        Ok(candor_core::net::hex(self.hash.finish().as_ref()))
    }

    /// Wait before the next try, not deaf to being stopped.
    fn wait(&mut self) {
        let since = *self.broken.get_or_insert_with(Instant::now);
        (self.tell)(Flow::Waiting);
        let pause = (since.elapsed() / 2).clamp(Duration::from_secs(1), Duration::from_secs(8));
        let until = Instant::now() + pause;
        while Instant::now() < until && !self.stop.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Read for Stream<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.stop.load(Relaxed) {
                return Err(Error::other("stopped"));
            }
            if self.at >= self.end.min(self.total) || b.is_empty() {
                return Ok(0);
            }
            let Some(body) = &mut self.body else {
                match self.connect() {
                    Ok(()) => {}
                    Err(Fault::Said(s)) => return Err(Error::other(s)),
                    Err(_) => self.wait(),
                }
                continue;
            };
            let most = if self.skip > 0 { b.len().min(self.skip as usize) } else { b.len().min((self.end.min(self.total) - self.at) as usize) };
            match body.read(&mut b[..most]) {
                Ok(n) if n > 0 => {
                    if self.skip > 0 {
                        self.skip -= n as u64;
                        continue;
                    }
                    self.broken = None;
                    self.at += n as u64;
                    self.hash.update(&b[..n]);
                    (self.tell)(Flow::Arrived { bytes: self.at, of: self.total });
                    return Ok(n);
                }
                // cut off
                _ => {
                    self.body = None;
                    self.wait();
                }
            }
        }
    }
}

/// The sum that belongs to a file, from a list as `sha512sum` writes it.
pub fn sum_for(list: &str, file: &str) -> Option<String> {
    list.lines().find_map(|l| {
        let (sum, name) = l.split_once(char::is_whitespace)?;
        (name.trim_start_matches([' ', '*']) == file && sum.len() == 128 && sum.bytes().all(|b| b.is_ascii_hexdigit())).then(|| sum.to_lowercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_are_found() {
        let a = "a".repeat(128);
        let b = "B".repeat(128);
        let list = format!("{a}  linux-x86_64/de/firefox-1.0.tar.xz\n{b} *linux-x86_64/en-US/firefox-1.0.tar.xz\nabc  short\n");
        assert_eq!(sum_for(&list, "linux-x86_64/en-US/firefox-1.0.tar.xz"), Some(b.to_lowercase()));
        assert_eq!(sum_for(&list, "firefox-1.0.tar.xz"), None);
        assert_eq!(sum_for(&list, "short"), None);
    }

    #[test]
    fn a_wrong_clock_is_told_from_an_impostor() {
        use rustls::{CertificateError as C, Error as E};
        assert_eq!(impostor(&E::InvalidCertificate(C::Expired)), Fault::Clock);
        assert_eq!(impostor(&E::InvalidCertificate(C::UnknownIssuer)), Fault::Impostor);
        assert_eq!(impostor(&E::HandshakeNotComplete), Fault::NoAnswer);
    }
}
