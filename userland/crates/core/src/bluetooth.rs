//! What there is to know about Bluetooth, what a person can ask of it, and
//! the words for what goes wrong.

use crate::why::{Finding, Fix, Level};
use crate::proto::Act;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub enum Radio {
    /// This PC has no Bluetooth.
    #[default]
    None,
    /// It has, and it does not work with Candor. Why.
    Unusable(String),
    /// Off with a switch on the PC itself.
    Blocked,
    Off,
    Starting,
    On,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum Kind {
    Headphones,
    /// Headphones with a microphone.
    Headset,
    Speaker,
    Keyboard,
    Mouse,
    /// A drawing tablet or a touchpad.
    Tablet,
    Gamepad,
    Phone,
    Computer,
    Watch,
    Printer,
    #[default]
    Other,
}

impl Kind {
    /// From what the Bluetooth service makes of a device's own words.
    pub fn from_icon(icon: &str, name: &str) -> Kind {
        let named = |w: &[&str]| w.iter().any(|w| name.to_lowercase().contains(w));
        match icon {
            "audio-headphones" => Kind::Headphones,
            // speakers with a microphone for calls also say that they are headsets
            "audio-headset" if named(&["speaker", "soundbar", "soundlink", "boom", "flip", "charge"]) => Kind::Speaker,
            "audio-headset" => Kind::Headset,
            "audio-card" => Kind::Speaker,
            "input-keyboard" => Kind::Keyboard,
            "input-mouse" => Kind::Mouse,
            "input-tablet" => Kind::Tablet,
            "input-gaming" => Kind::Gamepad,
            "phone" => Kind::Phone,
            "computer" => Kind::Computer,
            "printer" => Kind::Printer,
            _ if named(&["watch", "band"]) => Kind::Watch,
            _ => Kind::Other,
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Kind::Headphones => "headphones",
            Kind::Headset => "headset",
            Kind::Speaker => "speaker",
            Kind::Keyboard => "keyboard",
            Kind::Mouse => "mouse",
            Kind::Tablet => "tablet",
            Kind::Gamepad => "gamepad-2",
            Kind::Phone => "smartphone",
            Kind::Computer => "laptop",
            Kind::Watch => "watch",
            Kind::Printer => "printer",
            Kind::Other => "bluetooth",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::Headphones => "Headphones",
            Kind::Headset => "Headset",
            Kind::Speaker => "Speaker",
            Kind::Keyboard => "Keyboard",
            Kind::Mouse => "Mouse",
            Kind::Tablet => "Tablet",
            Kind::Gamepad => "Game controller",
            Kind::Phone => "Phone",
            Kind::Computer => "Computer",
            Kind::Watch => "Watch",
            Kind::Printer => "Printer",
            Kind::Other => "Device",
        }
    }

    pub fn sounds(self) -> bool {
        matches!(self, Kind::Headphones | Kind::Headset | Kind::Speaker)
    }

    /// Something you use the PC with, so losing it is a surprise.
    pub fn types(self) -> bool {
        matches!(self, Kind::Keyboard | Kind::Mouse | Kind::Tablet)
    }

    /// Why connecting it would be pointless, for those where it would.
    pub fn refusal(self) -> Option<&'static str> {
        Some(match self {
            Kind::Phone => "Candor cannot do anything with a phone over Bluetooth yet. For photos and files, use a cable. For its internet connection, use a cable or the phone's Wi-Fi hotspot.",
            Kind::Computer => "Two computers have little to say to each other over Bluetooth. To move files, use a USB stick.",
            Kind::Watch => "Watches only talk to the app on a phone that their maker wrote.",
            Kind::Printer => "Candor cannot print yet, neither over Bluetooth nor any other way.",
            Kind::Gamepad => "It could be connected, but programs on Candor cannot use game controllers yet.",
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Busy {
    Connecting,
    /// For the first time, when both make themselves known to each other.
    Pairing,
    Leaving,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Device {
    /// Its address, such as "AA:BB:CC:DD:EE:FF".
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// They know each other.
    pub paired: bool,
    pub connected: bool,
    pub busy: Option<Busy>,
    /// In percent, if it tells.
    pub battery: Option<u8>,
    /// 1 to 4, for those that were heard a moment ago.
    pub bars: u8,
}

/// Something that the other device needs a person for.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Question {
    /// The same number shows up on the device: does it?
    Same { id: String, code: String },
    /// Type this on the device, then press Enter there.
    Type { id: String, code: String, typed: u8 },
    /// It has a code of its own, printed on it or in its manual.
    Code { id: String },
    /// It called, not we.
    Allow { id: String },
}

impl Question {
    pub fn id(&self) -> &str {
        match self {
            Question::Same { id, .. } | Question::Type { id, .. } | Question::Code { id } | Question::Allow { id } => id,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Trouble {
    /// It did not answer at all.
    Silent,
    /// It answered, and then fell silent.
    Lost,
    /// It said no to the first meeting.
    NotPairing,
    /// The number was not confirmed, or a wrong code was typed.
    WrongCode,
    /// The same, but nobody was asked for any.
    NoKeys,
    /// Nobody did anything on the device for half a minute.
    TooSlow,
    /// It no longer knows this PC.
    Forgotten,
    /// It takes no more connections, or does not want this one.
    Refused,
    /// There is nothing on it that Candor can use.
    Useless,
    /// The PC's own side.
    Ours,
}

impl Trouble {
    /// From the name and the text of the error that the Bluetooth service
    /// gives. `paired`: it was an attempt to connect, not to get acquainted.
    pub fn from_error(name: &str, text: &str, paired: bool) -> Trouble {
        let name = name.strip_prefix("org.bluez.Error.").unwrap_or(name);
        let has = |w: &str| text.contains(w);
        match name {
            "AuthenticationTimeout" => Trouble::TooSlow,
            "AuthenticationRejected" => Trouble::NotPairing,
            "AuthenticationFailed" if paired => Trouble::Forgotten,
            "AuthenticationFailed" => Trouble::WrongCode,
            "AuthenticationCanceled" => Trouble::Lost,
            "ConnectionAttemptFailed" => Trouble::Silent,
            _ if has("key-missing") => Trouble::Forgotten,
            // that is what a device which has forgotten us says to an old friend
            _ if paired && (has("refused") || has("Permission denied")) => Trouble::Refused,
            _ if has("page-timeout") || has("Host is down") || has("connection-timeout") => Trouble::Silent,
            _ if has("refused") || has("concurrent") || has("busy") => Trouble::Refused,
            _ if has("abort") || has("canceled") || has("gatt-browsing") || has("sdp-search") => Trouble::Lost,
            _ if has("profile-unavailable") || has("not-supported") || name.ends_with("ProfileUnavailable") => Trouble::Useless,
            _ if has("adapter-not-powered") || name == "NotReady" => Trouble::Ours,
            _ => Trouble::Lost,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Failed {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub why: Trouble,
    /// They had met before.
    pub paired: bool,
}

impl Failed {
    pub fn words(&self) -> String {
        let n = &self.name;
        match self.why {
            Trouble::Silent if self.paired => format!(
                "“{n}” does not answer. It is switched off, out of range, or connected to something else, such as a phone. Many devices only talk to one at a time."
            ),
            Trouble::Silent => format!("“{n}” does not answer any more. {}", self.how_to_pair()),
            Trouble::Lost => format!("The connection to “{n}” broke off. Move it closer to the PC and try again."),
            Trouble::NotPairing => format!("“{n}” turned this PC away. {}", self.how_to_pair()),
            Trouble::WrongCode => format!("“{n}” and this PC did not agree on the code. Try again."),
            Trouble::NoKeys => format!("“{n}” and this PC did not finish getting acquainted. {}", self.how_to_pair()),
            Trouble::TooSlow => format!("“{n}” waited for something to be done on it, and then gave up. Try again."),
            Trouble::Forgotten => format!(
                "“{n}” no longer knows this PC. That happens when it was reset, or connected to many other devices or to another system on this PC since. Press “Forget” here, then connect it like a new one."
            ),
            Trouble::Refused => format!("“{n}” is there, but turned this PC away. It is probably connected to something else, such as a phone. Disconnect it there first."),
            Trouble::Useless => format!("“{n}” answered, but offers nothing that Candor can use."),
            Trouble::Ours => "Bluetooth in this PC was not ready. Try again in a moment.".into(),
        }
    }

    /// New devices have to be told that they may meet somebody, which is the
    /// step that most attempts fail at.
    fn how_to_pair(&self) -> String {
        how_to_pair(self.kind).into()
    }
}

pub fn how_to_pair(kind: Kind) -> &'static str {
    match kind {
        Kind::Headphones | Kind::Headset | Kind::Speaker => {
            "It has to be in pairing mode first: usually, switch it off, then hold its power button for about 7 seconds until a light blinks quickly. Some in a case have a button on that."
        }
        Kind::Keyboard | Kind::Mouse | Kind::Tablet => "It has to be in pairing mode first: usually, hold its Bluetooth or Connect button, often on the bottom, for about 5 seconds until a light blinks quickly.",
        _ => "It has to be in pairing mode first. Its manual says how, look for “pairing”.",
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Bluetooth {
    pub radio: Radio,
    /// Those that are known, then those that were found.
    pub devices: Vec<Device>,
    /// Listening for devices around.
    pub looking: bool,
    pub question: Option<Question>,
    pub failed: Option<Failed>,
}

impl Bluetooth {
    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn connected(&self) -> impl Iterator<Item = &Device> {
        self.devices.iter().filter(|d| d.connected)
    }

    /// There is something here for a person to see.
    pub fn there(&self) -> bool {
        self.radio != Radio::None
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Ask {
    /// Someone has the list in front of them, or no longer has.
    Watch(bool),
    Switch(bool),
    Connect(String),
    Disconnect(String),
    Forget(String),
    /// To the question that is open: yes or no.
    Answer(bool),
    /// The code that the device has.
    Code(String),
}

/// Whether nothing would be left to click with. `list` is what Linux says
/// about everything that types and points (/proc/bus/input/devices), and
/// `gone` the one that is meant, or all that use Bluetooth.
pub fn last_pointer(list: &str, gone: Option<&str>) -> bool {
    let (mut lost, mut left) = (false, false);
    for d in list.split("\n\n") {
        let line = |start: &str| d.lines().find_map(|l| l.strip_prefix(start)).unwrap_or("");
        // long numbers, the last bits first
        let bit = |start: &str, n: usize| {
            let word = line(start).split_whitespace().rev().nth(n / 64);
            word.and_then(|w| u64::from_str_radix(w, 16).ok()).is_some_and(|w| w >> (n % 64) & 1 == 1)
        };
        let two = |start: &str| bit(start, 0) && bit(start, 1);
        const BUTTON: usize = 0x110;
        const FINGER: usize = 0x14a;
        if !((bit("B: KEY=", BUTTON) || bit("B: KEY=", FINGER)) && (two("B: REL=") || two("B: ABS="))) {
            continue;
        }
        let air = line("I: ").starts_with("Bus=0005") && gone.is_none_or(|g| line("U: Uniq=").eq_ignore_ascii_case(g));
        *if air { &mut lost } else { &mut left } = true;
    }
    lost && !left
}

/// Below this, it is time to think of the charger.
pub const LOW: u8 = 15;

pub fn findings(b: &Bluetooth) -> Vec<Finding> {
    let mut v = vec![];
    // it does nothing, and does not say why
    if let Some(f) = b.failed.as_ref().filter(|f| f.why == Trouble::Forgotten && b.device(&f.id).is_some_and(|d| d.paired && !d.connected)) {
        v.push(Finding {
            key: format!("bluetooth-forgotten-{}", f.id),
            level: if f.kind.types() { Level::Trouble } else { Level::Busy },
            short: format!("{}: no connection", f.kind.word()),
            title: format!("“{}” cannot connect", f.name),
            text: f.words(),
            facts: vec!["It tried just now, with a key that does not fit.".into()],
            fixes: vec![show()],
        });
    }
    for d in b.connected() {
        if let Some(p) = d.battery.filter(|p| *p <= LOW) {
            v.push(Finding {
                key: format!("bluetooth-battery-{}", d.id),
                level: if d.kind.types() || p <= 5 { Level::Trouble } else { Level::Busy },
                short: format!("{} low", d.kind.word()),
                title: format!("“{}” is almost empty", d.name),
                text: if d.kind.types() { "Charge it or have new batteries ready, or it will stop in the middle of something." } else { "It will soon switch itself off." }.into(),
                facts: vec![format!("It says that its battery is at {p}%.")],
                fixes: vec![],
            });
        }
    }
    v
}

/// The button that belongs to a piece of news about Bluetooth.
pub fn show() -> Fix {
    Fix { label: "Show Bluetooth".into(), act: Act::ShowBluetooth }
}

/// How strong a signal is, in bars.
pub fn bars(rssi: i64) -> u8 {
    match rssi {
        -60.. => 4,
        -72.. => 3,
        -84.. => 2,
        _ => 1,
    }
}

/// Whether a device is worth a line. Every phone, watch and lamp in the
/// house announces itself, most of them without a name.
pub fn worth_showing(name: Option<&str>, address: &str) -> bool {
    let bare = |s: &str| s.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_uppercase();
    name.is_some_and(|n| !n.trim().is_empty() && bare(n) != bare(address))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_become_reasons() {
        let t = Trouble::from_error;
        assert_eq!(t("org.bluez.Error.Failed", "br-connection-page-timeout", true), Trouble::Silent);
        assert_eq!(t("org.bluez.Error.ConnectionAttemptFailed", "Page Timeout", false), Trouble::Silent);
        assert_eq!(t("org.bluez.Error.AuthenticationFailed", "Authentication Failed", false), Trouble::WrongCode);
        assert_eq!(t("org.bluez.Error.Failed", "br-connection-key-missing", true), Trouble::Forgotten);
        assert_eq!(t("org.bluez.Error.BREDR.ProfileUnavailable", "Exhausted the list of BR/EDR profiles to connect to", true), Trouble::Useless);
    }

    #[test]
    fn nameless_ones_stay_out() {
        assert!(!worth_showing(None, "AA:BB:CC:DD:EE:FF"));
        assert!(!worth_showing(Some("AA-BB-CC-DD-EE-FF"), "AA:BB:CC:DD:EE:FF"));
        assert!(worth_showing(Some("WH-1000XM4"), "AA:BB:CC:DD:EE:FF"));
    }

    #[test]
    fn nobody_switches_off_their_only_mouse() {
        let key = "I: Bus=0011 Vendor=0001 Product=0001 Version=ab41\nN: Name=\"AT Translated Set 2 keyboard\"\nU: Uniq=\nB: EV=120013\nB: KEY=402000007 ff803078f800d001 feffffdfffcfffff fffffffffffffffe\n\n";
        let cable = "I: Bus=0011 Vendor=0002 Product=0006 Version=0000\nN: Name=\"ImExPS/2 Generic Explorer Mouse\"\nU: Uniq=\nB: EV=7\nB: KEY=1f0000 0 0 0 0\nB: REL=143\n\n";
        let air = "I: Bus=0005 Vendor=0000 Product=0000 Version=0000\nN: Name=\"Pointer\"\nU: Uniq=00:aa:01:04:00:42\nB: EV=17\nB: KEY=70000 0 0 0 0\nB: REL=903\n\n";
        let wheel = "I: Bus=0003 Vendor=0627 Product=0001 Version=0001\nU: Uniq=\nB: KEY=70000 0 0 0 0\nB: REL=900\n\n";
        let last = |l: &[&str], gone| last_pointer(&l.concat(), gone);
        assert!(last(&[key, air, wheel], None));
        assert!(last(&[key, air], Some("00:AA:01:04:00:42")));
        assert!(!last(&[key, air], Some("00:AA:01:01:00:42")));
        assert!(!last(&[key, cable, air], None));
        assert!(!last(&[key, cable], None));
        // a pad under the keyboard, or a finger on the screen, are enough as well
        assert!(!last(&[air, "I: Bus=0018 Vendor=04f3\nB: KEY=e520 10000 0 0 0 0\nB: ABS=2608000 3\n\n".replace("B: ABS=2608000 3", "B: ABS=260800000000003").as_str()], None));
        assert!(!last(&[air, "I: Bus=0003\nB: KEY=400 0 0 0 0 0\nB: ABS=3\n\n"], None));
    }

    #[test]
    fn a_speaker_with_a_microphone_is_a_speaker() {
        assert_eq!(Kind::from_icon("audio-headset", "JBL Flip 6"), Kind::Speaker);
        assert_eq!(Kind::from_icon("audio-headset", "WH-1000XM4"), Kind::Headset);
    }
}
