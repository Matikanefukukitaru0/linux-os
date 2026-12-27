//! From being connected, by cable or Wi-Fi, to being online: an address, and
//! a look at how far the way to the internet goes.

use crate::sys::{address, link_up, names, read};
use crate::{Bell, Done};
use candor_core::net::{Answer, Reach, answer, question};
use candor_core::proto::Network;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DHCP_SCRIPT: &str = "/usr/lib/candor/dhcp.sh";

struct Adapter {
    name: String,
    wireless: bool,
    /// The DHCP client looking after it.
    pid: i32,
    /// Since when there is something at the other end.
    up: Option<Instant>,
    /// Which Wi-Fi network that is.
    network: String,
}

pub struct Net {
    bell: Bell,
    list: Vec<Adapter>,
    clock_set: bool,
    reach: Reach,
    /// Goes up when the way to the internet changes, so that a check of the
    /// old one that ends late does not count.
    round: u32,
    way: Option<(String, String)>,
    checking: bool,
    next_check: Instant,
    /// How many checks in a row went badly.
    strikes: u32,
}

pub fn wireless(name: &str) -> bool {
    Path::new(&format!("/sys/class/net/{name}/phy80211")).exists()
}

impl Net {
    pub fn new(bell: Bell) -> Net {
        let next_check = Instant::now();
        Net { bell, list: vec![], clock_set: false, reach: Reach::Unknown, round: 0, way: None, checking: false, next_check, strikes: 0 }
    }

    pub fn look(&mut self) {
        let now: Vec<String> = names("/sys/class/net")
            .into_iter()
            .filter(|n| read(&format!("/sys/class/net/{n}/type")) == "1" && Path::new(&format!("/sys/class/net/{n}/device")).exists())
            .collect();
        for a in self.list.iter().filter(|a| !now.contains(&a.name)) {
            stop(a);
        }
        self.list.retain(|a| now.contains(&a.name));
        for name in now {
            if !self.list.iter().any(|a| a.name == name) {
                let wireless = wireless(&name);
                if !wireless {
                    link_up(&name); // or it does not notice its cable
                }
                self.list.push(Adapter { name, wireless, pid: 0, up: None, network: String::new() });
            }
        }
    }

    /// `joined` is the Wi-Fi network we are in.
    pub fn tick(&mut self, joined: Option<&str>) {
        let joined = joined.unwrap_or("");
        for a in &mut self.list {
            let get = |f: &str| read(&format!("/sys/class/net/{}/{f}", a.name));
            // Wi-Fi has a "carrier" before the password was checked
            let up = if a.wireless { !joined.is_empty() && get("operstate") == "up" } else { get("carrier") == "1" };
            let moved = a.wireless && a.network != joined;
            if a.up.is_some() && (!up || moved) {
                // the next network has other addresses
                stop(a);
                a.up = None;
            }
            if up && a.up.is_none() && a.pid == 0 {
                a.network = if a.wireless { joined.into() } else { String::new() };
                a.up = Some(Instant::now());
            }
            if a.up.is_some() && a.pid == 0 {
                // a cable is preferred to Wi-Fi
                let metric = if a.wireless { "600" } else { "100" };
                a.pid = start(&["udhcpc", "-f", "-i", &a.name, "-s", DHCP_SCRIPT, "-A", "4", "-x", "hostname:candor", "-O", "43"], metric);
            }
        }
        self.follow();
        // Only a PC that has lost track of time asks the internet for it.
        if !self.clock_set && candor_core::clock::now() < 1_750_000_000 && self.reach == Reach::Online {
            self.clock_set = true;
            self.set_clock();
        }
    }

    pub fn set_clock(&mut self) {
        start(&["ntpd", "-n", "-q", "-p", "pool.ntp.org"], "");
    }

    /// Check the way to the internet: when it is new, now and then while it
    /// works, and often while it does not.
    fn follow(&mut self) {
        let way = self.active().map(|a| (a.name.clone(), a.network.clone()));
        if way != self.way {
            self.way = way;
            self.round += 1;
            (self.reach, self.strikes, self.checking) = (Reach::Unknown, 0, false);
            self.next_check = Instant::now();
        }
        let Some((name, up)) = self.active().map(|a| (a.name.clone(), a.up)) else { return };
        if address(&name).is_none() {
            if up.is_some_and(|t| t.elapsed() > Duration::from_secs(20)) {
                self.reach = Reach::NoAddress;
            }
            return;
        }
        if self.reach == Reach::NoAddress {
            self.reach = Reach::Unknown;
        }
        if !self.checking && Instant::now() >= self.next_check {
            self.checking = true;
            let (bell, round) = (self.bell.clone(), self.round);
            std::thread::spawn(move || {
                let reach = probe(&name);
                bell.ring(Done::Reached { round, reach });
            });
        }
    }

    pub fn reached(&mut self, round: u32, reach: Reach) {
        if round != self.round {
            return;
        }
        self.checking = false;
        if reach == Reach::Online {
            self.strikes = 0;
            self.reach = reach;
            self.next_check = Instant::now() + Duration::from_secs(300);
            return;
        }
        // Once can be bad luck. Twice is worth a word.
        self.strikes += 1;
        if self.strikes > 1 {
            self.reach = reach;
        }
        self.next_check = Instant::now() + Duration::from_secs((2 << self.strikes.min(3)) as u64);
    }

    /// Someone wants to know now.
    pub fn check(&mut self) {
        self.next_check = Instant::now();
    }

    pub fn reaped(&mut self, pid: i32) {
        for a in self.list.iter_mut().filter(|a| a.pid == pid) {
            a.pid = 0;
        }
    }

    fn active(&self) -> Option<&Adapter> {
        let up = || self.list.iter().filter(|a| a.up.is_some());
        up().find(|a| !a.wireless).or(up().next())
    }

    /// How far we get, and by which way, in words.
    pub fn reach(&self, wifi: &str) -> (Reach, String) {
        let by_cable = self.active().is_none_or(|a| !a.wireless);
        (self.reach, if by_cable { "your wired network".into() } else { format!("“{wifi}”") })
    }

    pub fn cable(&self) -> Network {
        let wired = || self.list.iter().filter(|a| !a.wireless);
        if wired().next().is_none() {
            return Network::NoAdapter;
        }
        if let Some(address) = wired().filter(|a| a.up.is_some()).find_map(|a| address(&a.name)) {
            return Network::Connected { address };
        }
        if wired().any(|a| a.up.is_some()) { Network::Connecting } else { Network::NoCable }
    }

    pub fn wifi_address(&self) -> Option<String> {
        self.list.iter().filter(|a| a.wireless && a.up.is_some()).find_map(|a| address(&a.name))
    }
}

/// End the DHCP client, and forget the address, route and name servers.
fn stop(a: &Adapter) {
    if a.pid > 0 {
        unsafe { libc::kill(a.pid, libc::SIGKILL) };
    }
    let _ = Command::new(DHCP_SCRIPT).arg("deconfig").env("interface", &a.name).stdin(Stdio::null()).stderr(Stdio::null()).status();
}

fn start(args: &[&str], metric: &str) -> i32 {
    let mut c = Command::new("/bin/busybox");
    c.args(args).env("METRIC", metric).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    // if the steward restarts, it starts its helpers again
    unsafe { c.pre_exec(|| crate::sys::die_with_parent()) };
    c.spawn().map_or(0, |p| p.id() as i32)
}

/// Follow the way step by step until something does not answer.
fn probe(adapter: &str) -> Reach {
    let servers = servers(&read(&format!("/run/net/{adapter}.dns")));
    // A name that cannot exist (".example" is reserved for this kind of use),
    // so the answer has to come from beyond the router, and tells no company
    // anything about you.
    let seed = std::fs::File::open("/dev/urandom").and_then(|mut f| {
        let mut b = [0; 8];
        std::io::Read::read_exact(&mut f, &mut b)?;
        Ok(u64::from_ne_bytes(b))
    });
    let seed = seed.unwrap_or(0);
    let (name, id) = (format!("{:x}.example", seed >> 16), seed as u16);
    let verdict = |a| match a {
        Some(Answer::Fine) => Some(Reach::Online),
        Some(Answer::Itself) => Some(Reach::SignIn),
        _ => None,
    };
    if let Some(r) = verdict(ask(&servers, &name, 1, id)) {
        return r;
    }
    let router = router(&read("/proc/net/route"), adapter);
    std::thread::scope(|s| {
        // once more, and meanwhile see what else is there
        let again = s.spawn(|| ask(&servers, &name, 1, id));
        // two of the servers that every search for a name starts from
        let roots = s.spawn(|| ask(&[Ipv4Addr::new(198, 41, 0, 4), Ipv4Addr::new(193, 0, 14, 129)].map(IpAddr::V4), "", 2, id));
        let there = router.is_some_and(|r| answers(r, adapter));
        match verdict(again.join().unwrap_or(None)) {
            Some(r) => r,
            None if roots.join().unwrap_or(None) == Some(Answer::Fine) => Reach::NoNames,
            None if there => Reach::NoInternet,
            None => Reach::NoRouter,
        }
    })
}

/// Whether there is anyone at this address. To send it something, the kernel
/// has to ask for its hardware address, and even a router that ignores
/// strangers answers that. What it knows from before does not count.
fn answers(who: Ipv4Addr, adapter: &str) -> bool {
    crate::sys::forget_neighbour(who, adapter);
    let Ok(s) = UdpSocket::bind("0.0.0.0:0") else { return false };
    for _ in 0..12 {
        let _ = s.send_to(b"", (who, 9));
        std::thread::sleep(Duration::from_millis(200));
        if in_arp(&read("/proc/net/arp"), who) {
            return true;
        }
    }
    false
}

fn servers(resolv: &str) -> Vec<IpAddr> {
    resolv.lines().filter_map(|l| l.strip_prefix("nameserver ")?.trim().parse().ok()).collect()
}

/// The best answer that any of these gives within a few seconds.
fn ask(servers: &[IpAddr], name: &str, kind: u16, id: u16) -> Option<Answer> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    for a in servers {
        let _ = s.send_to(&question(id, name, kind), (*a, 53));
    }
    let end = Instant::now() + Duration::from_millis(2500);
    let mut lost = 0;
    while let Some(left) = end.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) {
        let _ = s.set_read_timeout(Some(left));
        let mut b = [0; 1500];
        let Ok((n, from)) = s.recv_from(&mut b) else { continue };
        match answer(id, &b[..n]).filter(|_| servers.contains(&from.ip())) {
            Some(Answer::Lost) => {
                lost += 1;
                if lost == servers.len() {
                    return Some(Answer::Lost);
                }
            }
            None => {}
            good => return good,
        }
    }
    (lost > 0).then_some(Answer::Lost)
}

/// The default route's router, from /proc/net/route.
fn router(table: &str, adapter: &str) -> Option<Ipv4Addr> {
    table.lines().find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let (name, to, via, mask) = (f.first()?, f.get(1)?, f.get(2)?, f.get(7)?);
        if *name != adapter || *to != "00000000" || *mask != "00000000" {
            return None;
        }
        Some(Ipv4Addr::from(u32::from_str_radix(via, 16).ok()?.swap_bytes()))
    })
}

/// Whether this address has answered lately, from /proc/net/arp.
fn in_arp(table: &str, who: Ipv4Addr) -> bool {
    table.lines().any(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        f.first().is_some_and(|a| *a == who.to_string()) && f.get(2).and_then(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok()).is_some_and(|x| x & 2 != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_tables() {
        let t = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                 eth0\t00000000\t0202000A\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
                 wlan0\t0001A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n\
                 wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n";
        assert_eq!(router(t, "eth0"), Some(Ipv4Addr::new(10, 0, 2, 2)));
        assert_eq!(router(t, "wlan0"), Some(Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(router(t, "eth1"), None);
        let a = "IP address       HW type     Flags       HW address            Mask     Device\n\
                 192.168.1.1      0x1         0x2         52:55:0a:00:02:02     *        wlan0\n\
                 192.168.1.9      0x1         0x0         00:00:00:00:00:00     *        wlan0\n";
        assert!(in_arp(a, Ipv4Addr::new(192, 168, 1, 1)));
        assert!(!in_arp(a, Ipv4Addr::new(192, 168, 1, 9)));
        assert!(!in_arp(a, Ipv4Addr::new(192, 168, 1, 2)));
    }

    #[test]
    fn name_servers() {
        assert_eq!(servers("nameserver 10.0.2.3\nnameserver fe80::1\nsearch x\n").len(), 2);
    }
}
