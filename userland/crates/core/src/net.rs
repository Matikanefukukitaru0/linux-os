//! Wi-Fi and the way to the internet: what there is to know about them, how
//! to read what wpa_supplicant says, and how to put it in words.

use serde::{Deserialize, Serialize};

/// How a network is protected.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum Lock {
    #[default]
    Open,
    /// No password, but nobody else can listen in.
    Private,
    Password,
    /// A password, with encryption that has been broken for years.
    Weak,
    Wep,
    /// User names and certificates, as companies and universities have it.
    Work,
}

impl Lock {
    pub fn asks(self) -> bool {
        matches!(self, Lock::Password | Lock::Weak)
    }

    /// Why Candor does not join such a network, if it does not.
    pub fn refusal(self) -> Option<&'static str> {
        match self {
            Lock::Wep => Some(
                "It uses WEP, which anyone nearby can break within minutes, so Candor does not support it. \
                 Whoever runs the router can switch it to WPA2 or WPA3.",
            ),
            Lock::Work => Some("It wants a user name or a certificate, as companies and universities use. Candor cannot do that yet."),
            _ => None,
        }
    }

    /// From the flags of a scan result, such as `[WPA2-PSK-CCMP][ESS]`.
    pub fn of(flags: &str) -> Lock {
        let has = |s: &str| flags.contains(s);
        if has("PSK") || has("SAE") {
            if has("CCMP") || has("GCMP") { Lock::Password } else { Lock::Weak }
        } else if has("EAP") {
            Lock::Work
        } else if has("WEP") {
            Lock::Wep
        } else if has("OWE") {
            Lock::Private
        } else {
            Lock::Open
        }
    }
}

/// A network in range.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Spot {
    /// Its name as hexadecimal bytes: names need not be readable text.
    pub id: String,
    pub name: String,
    /// 1 to 4
    pub bars: u8,
    pub lock: Lock,
    /// Joined before, so it is joined again without asking.
    pub known: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum Radio {
    #[default]
    NoCard,
    /// There is a card, but it cannot be used, for this reason.
    Unusable(String),
    /// By a switch or key on the PC itself.
    Blocked,
    Off,
    Starting,
    On,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Trouble {
    WrongPassword,
    /// The password check did not go through, over a signal so weak that it
    /// may not be the password's fault.
    WrongOrWeak,
    OutOfRange,
    /// It said no, with this reason from the Wi-Fi standard.
    Refused(u16),
    /// It is there, but the conversation did not get anywhere.
    NoAnswer,
}

impl Trouble {
    pub fn words(self, name: &str, saved: bool) -> String {
        match self {
            Trouble::WrongPassword if saved => format!("“{name}” no longer accepts the saved password. It was probably changed."),
            Trouble::WrongPassword => "That is not the password. Capital letters count, and 0 and O are easy to mix up.".into(),
            Trouble::WrongOrWeak => "Either that is not the password, or the signal is too weak here to tell. Try again closer to the router.".into(),
            Trouble::OutOfRange => format!("“{name}” is not in range right now."),
            Trouble::Refused(17) => format!("“{name}” is full: it takes no more devices at the moment."),
            Trouble::Refused(n) => format!("“{name}” turned this PC away (reason {n}). Its owner may allow only certain devices."),
            Trouble::NoAnswer => format!("“{name}” did not finish answering. That usually means the signal is too weak here."),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum Join {
    #[default]
    Idle,
    Trying { id: String, name: String },
    Joined { id: String, name: String, bars: u8 },
}

/// The last attempt that did not work out. We may be back in another network
/// since, but whoever typed the password still wants to know.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Failed {
    pub id: String,
    pub name: String,
    pub why: Trouble,
    /// It was the saved password that failed.
    pub saved: bool,
}

impl Failed {
    pub fn words(&self) -> String {
        self.why.words(&self.name, self.saved)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Wifi {
    pub radio: Radio,
    pub join: Join,
    pub failed: Option<Failed>,
    pub spots: Vec<Spot>,
}

impl Wifi {
    pub fn joined(&self) -> Option<(&str, &str, u8)> {
        match &self.join {
            Join::Joined { id, name, bars } => Some((id, name, *bars)),
            _ => None,
        }
    }
}

/// What the person at the PC can ask for.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum WifiAsk {
    /// Someone is looking at the list, so keep it fresh (or no longer).
    Watch(bool),
    Switch(bool),
    /// Without a password, the saved one is used.
    Join { id: String, password: Option<Secret>, hidden: bool },
    Leave,
    Forget(String),
}

/// Something that must not end up in a log by accident.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("(secret)")
    }
}

/// How far the way to the internet goes. Each step was tried, not assumed.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum Reach {
    /// Not connected, or not known yet.
    #[default]
    Unknown,
    /// Joined, but nobody hands out an address.
    NoAddress,
    /// The router does not answer.
    NoRouter,
    /// The router answers, but nothing behind it does.
    NoInternet,
    /// The internet answers, but the network's own name service does not.
    NoNames,
    /// The network answers every question with itself, as those do that want
    /// you to sign in first.
    SignIn,
    Online,
}

/// A page without https, so that a network that wants you to sign in can put
/// its own in place of it. Mozilla keeps it for just this.
pub const SIGN_IN: &str = "http://detectportal.firefox.com/canonical.html";

impl Reach {
    /// A title and an explanation, for what stands between you and the internet.
    pub fn words(self, via: &str) -> Option<(&'static str, String)> {
        Some(match self {
            Reach::Unknown | Reach::Online => return None,
            Reach::NoAddress => (
                "The router gives this PC no address",
                format!("This PC is connected to {via}, but was not given the address it needs to talk to anyone. Restarting the router usually helps."),
            ),
            Reach::NoRouter => (
                "The router does not answer",
                format!("This PC is connected to {via}, but the router behind it is silent. It may be starting up or stuck. If this lasts more than two minutes, restart it."),
            ),
            Reach::NoInternet => (
                "No internet beyond the router",
                format!("Your PC and {via} are fine: the router answers, but nothing beyond it does. Its own line to the internet is probably down. Check its cable to the wall, restart it, or ask your internet provider."),
            ),
            Reach::NoNames => (
                "The internet works, but names do not",
                format!("The internet answers, but {via} fails to look up names such as wikipedia.org (this is called DNS). Restarting the router usually helps."),
            ),
            Reach::SignIn => (
                "This network probably wants you to sign in",
                format!("Whatever this PC asks for, {via} answers with itself. Hotels and cafés do that until you have signed in on their web page."),
            ),
        })
    }
}

/// 1 to 4 from the signal strength in dBm.
pub fn bars(level: i32) -> u8 {
    match level {
        -55.. => 4,
        -67..=-56 => 3,
        -75..=-68 => 2,
        _ => 1,
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// A network's name for people to read.
pub fn readable(name: &[u8]) -> String {
    String::from_utf8_lossy(name).chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

/// Undo wpa_supplicant's way of writing names (`\"`, `\\`, `\e`, `\n`, `\xNN`).
pub fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 == b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 2;
        out.push(match b[i - 1] {
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'e' => 0x1b,
            b'x' => {
                let v = s.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok());
                i += if v.is_some() { 2 } else { 0 };
                v.unwrap_or(b'x')
            }
            c => c,
        });
    }
    out
}

/// One transmitter, as `BSS RANGE=` lists them.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub number: u32,
    pub name: Vec<u8>,
    pub level: i32,
    pub lock: Lock,
}

pub fn parse_scan(text: &str) -> Vec<Seen> {
    let mut out: Vec<Seen> = Vec::new();
    for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
        if k == "id" {
            out.push(Seen { number: v.parse().unwrap_or(0), name: vec![], level: -100, lock: Lock::Open });
        }
        let Some(s) = out.last_mut() else { continue };
        match k {
            "level" => s.level = v.parse().unwrap_or(-100),
            "flags" => s.lock = Lock::of(v),
            "ssid" => s.name = unescape(v),
            _ => {}
        }
    }
    out
}

/// One entry per network, however many transmitters it has. Known ones first,
/// then the strongest.
pub fn spots(seen: &[Seen], known: &[&str]) -> Vec<Spot> {
    let mut seen: Vec<&Seen> = seen.iter().filter(|s| s.name.iter().any(|b| *b != 0)).collect();
    seen.sort_by_key(|s| -s.level);
    let mut out: Vec<Spot> = Vec::new();
    for s in seen {
        let id = hex(&s.name);
        if !out.iter().any(|o| o.id == id) {
            let known = known.contains(&id.as_str());
            out.push(Spot { id, name: readable(&s.name), bars: bars(s.level), lock: s.lock, known });
        }
    }
    out.sort_by_key(|s| !s.known);
    out
}

/// What wpa_supplicant reports by itself, as far as it matters here.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Connected,
    Disconnected,
    ScanDone,
    Failed(Trouble),
}

pub fn parse_event(line: &str) -> Option<Event> {
    // "<3>CTRL-EVENT-..."
    let l = line.split_once('>').map_or(line, |l| l.1);
    Some(match l.split(' ').next()? {
        "CTRL-EVENT-CONNECTED" => Event::Connected,
        "CTRL-EVENT-DISCONNECTED" => Event::Disconnected,
        "CTRL-EVENT-SCAN-RESULTS" => Event::ScanDone,
        "CTRL-EVENT-NETWORK-NOT-FOUND" => Event::Failed(Trouble::OutOfRange),
        "CTRL-EVENT-SSID-TEMP-DISABLED" if l.contains("reason=WRONG_KEY") => Event::Failed(Trouble::WrongPassword),
        // WPA3 checks the password before anything else, in two steps
        "CTRL-EVENT-AUTH-REJECT" if l.contains("auth_type=3 auth_transaction=2") => Event::Failed(Trouble::WrongPassword),
        "CTRL-EVENT-ASSOC-REJECT" => Event::Failed(Trouble::Refused(number_in(l, "status_code=")?)),
        _ => return None,
    })
}

/// The number after `key` in an event, such as `id=`.
pub fn number_in(line: &str, key: &str) -> Option<u16> {
    line.split(' ').find_map(|w| w.strip_prefix(key)).and_then(|v| v.parse().ok())
}

/// Whether a password can be right at all, before trying it.
pub fn password_problem(p: &str, lock: Lock) -> Option<&'static str> {
    if !lock.asks() {
        return None;
    }
    // WPA3 allows shorter ones, but routers that also speak WPA2 do not
    (p.len() < 8).then_some("Wi-Fi passwords have at least 8 characters.")
}

// ---- asking whether the internet is there ----

/// A question to a name server: the address of `name`.
pub fn question(id: u16, name: &str, kind: u16) -> Vec<u8> {
    let mut q = id.to_be_bytes().to_vec();
    q.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for part in name.split('.').filter(|p| !p.is_empty()) {
        q.push(part.len() as u8);
        q.extend(part.bytes());
    }
    q.push(0);
    q.extend(kind.to_be_bytes());
    q.extend([0, 1]);
    q
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// An honest one: it exists, or it does not.
    Fine,
    /// An address inside the local network, for a name that does not exist.
    Itself,
    /// "I cannot find out."
    Lost,
}

/// Read the answer to `question(id, …)`. None if it is not one.
pub fn answer(id: u16, a: &[u8]) -> Option<Answer> {
    if a.len() < 12 || a[..2] != id.to_be_bytes() || a[2] & 0x80 == 0 {
        return None;
    }
    if !matches!(a[3] & 15, 0 | 3) {
        return Some(Answer::Lost);
    }
    let count = u16::from_be_bytes([a[6], a[7]]);
    let skip_name = |mut i: usize| loop {
        match *a.get(i)? {
            0 => return Some(i + 1),
            n if n & 0xc0 != 0 => return Some(i + 2),
            n => i += n as usize + 1,
        }
    };
    let mut i = skip_name(12)? + 4;
    for _ in 0..count {
        let Some(at) = skip_name(i) else { break };
        let Some(h) = a.get(at..at + 10) else { break };
        let len = u16::from_be_bytes([h[8], h[9]]) as usize;
        if let (1, Some(&[x, y, _, _])) = (h[1], a.get(at + 10..at + 10 + len)) {
            if x == 10 || (x == 192 && y == 168) || (x == 172 && y & 0xf0 == 16) || (x == 100 && y & 0xc0 == 64) {
                return Some(Answer::Itself);
            }
        }
        i = at + 10 + len;
    }
    Some(Answer::Fine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks() {
        for (flags, lock) in [
            ("[ESS]", Lock::Open),
            ("[WPA2-PSK-CCMP][ESS]", Lock::Password),
            ("[WPA-PSK-CCMP+TKIP][WPA2-PSK+SAE-CCMP][WPS][ESS]", Lock::Password),
            ("[WPA2-SAE-CCMP][SAE-H2E][ESS]", Lock::Password),
            ("[WPA-PSK-TKIP][ESS]", Lock::Weak),
            ("[WEP][ESS]", Lock::Wep),
            ("[WPA2-EAP-CCMP][ESS]", Lock::Work),
            ("[WPA2-EAP-SUITE-B-192-GCMP-256][ESS]", Lock::Work),
            ("[WPA2-OWE-CCMP][ESS]", Lock::Private),
            ("[ESS][OWE-TRANS-OPEN]", Lock::Private),
        ] {
            assert_eq!(Lock::of(flags), lock, "{flags}");
        }
    }

    #[test]
    fn names_survive() {
        assert_eq!(unescape(r#"Caf\xc3\xa9 \"1\" \\ x"#), "Café \"1\" \\ x".as_bytes());
        assert_eq!(unescape(r"end\"), b"end\\");
        assert_eq!(unescape(r"\xzz"), b"xzz");
        assert_eq!(unhex(&hex("Café".as_bytes())).unwrap(), "Café".as_bytes());
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
        assert_eq!(readable(b"a\x01\xffb"), "a\u{fffd}\u{fffd}b");
    }

    #[test]
    fn a_scan() {
        let text = "id=0\nbssid=02:00:00:00:00:01\nfreq=2412\nlevel=-80\nflags=[WPA2-PSK-CCMP][ESS]\nssid=Home\n\
                    id=3\nbssid=02:00:00:00:00:02\nfreq=5180\nlevel=-50\nflags=[WPA2-PSK-CCMP][ESS]\nssid=Home\n\
                    id=4\nlevel=-40\nflags=[ESS]\nssid=a=b\n\
                    id=5\nlevel=-30\nflags=[ESS]\nssid=\\x00\\x00\n\
                    id=6\nlevel=-30\nflags=[ESS]\nssid=\n";
        let seen = parse_scan(text);
        assert_eq!(seen.len(), 5);
        assert_eq!(seen[1].number, 3);
        let s = spots(&seen, &[]);
        assert_eq!(s.iter().map(|s| (s.name.as_str(), s.bars)).collect::<Vec<_>>(), [("a=b", 4), ("Home", 4)]);
        let s = spots(&seen, &[&hex(b"Home")]);
        assert!(s[0].name == "Home" && s[0].known);
    }

    #[test]
    fn events() {
        let e = |s| parse_event(s);
        assert_eq!(e("<3>CTRL-EVENT-CONNECTED - Connection to 02:00:00:00:01:00 completed [id=0 id_str=]"), Some(Event::Connected));
        assert_eq!(
            e("<3>CTRL-EVENT-SSID-TEMP-DISABLED id=0 ssid=\"x\" auth_failures=1 duration=10 reason=WRONG_KEY"),
            Some(Event::Failed(Trouble::WrongPassword))
        );
        assert_eq!(e("<3>CTRL-EVENT-SSID-TEMP-DISABLED id=0 ssid=\"x\" auth_failures=1 duration=10 reason=CONN_FAILED"), None);
        assert_eq!(e("<3>CTRL-EVENT-ASSOC-REJECT bssid=02:00:00:00:01:00 status_code=17"), Some(Event::Failed(Trouble::Refused(17))));
        assert_eq!(
            e("<3>CTRL-EVENT-AUTH-REJECT 02:00:00:00:02:00 auth_type=3 auth_transaction=2 status_code=15"),
            Some(Event::Failed(Trouble::WrongPassword))
        );
        assert_eq!(e("<2>something else"), None);
    }

    #[test]
    fn passwords_stay_out_of_logs() {
        let a = WifiAsk::Join { id: hex(b"Home"), password: Some(Secret("hunter22".into())), hidden: false };
        assert!(!format!("{a:?}").contains("hunter"));
    }

    #[test]
    fn name_servers() {
        let q = question(0x1234, "ab.example", 1);
        assert_eq!(&q[12..], b"\x02ab\x07example\0\0\x01\0\x01");
        let reply = |code: u8, addresses: &[[u8; 4]]| {
            let mut a = q.clone();
            (a[2], a[3], a[7]) = (0x81, 0x80 | code, addresses.len() as u8);
            for x in addresses {
                a.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4]);
                a.extend(x);
            }
            a
        };
        assert_eq!(answer(0x1234, &reply(3, &[])), Some(Answer::Fine));
        assert_eq!(answer(0x1234, &reply(2, &[])), Some(Answer::Lost));
        assert_eq!(answer(0x1234, &reply(0, &[[93, 184, 216, 34]])), Some(Answer::Fine));
        assert_eq!(answer(0x1234, &reply(0, &[[93, 184, 216, 34], [192, 168, 1, 1]])), Some(Answer::Itself));
        assert_eq!(answer(0x9999, &reply(3, &[])), None);
        assert_eq!(answer(0x1234, &q), None, "a question is not an answer");
        // whatever arrives, it must not bring us down
        let whole = reply(0, &[[10, 0, 0, 1]]);
        for n in 0..whole.len() {
            let _ = answer(0x1234, &whole[..n]);
        }
    }

    #[test]
    fn nothing_is_said_when_all_is_well() {
        assert!(Reach::Online.words("the cable").is_none());
        assert!(Reach::NoInternet.words("“Home”").unwrap().1.contains("“Home”"));
    }
}
