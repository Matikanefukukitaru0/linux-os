//! Plug in a cable, or a phone that shares its connection, and be online.

use crate::sys::{address, link_up, names, read};
use candor_core::proto::Network;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

struct Adapter {
    name: String,
    /// The DHCP client looking after it.
    pid: i32,
    cable: bool,
}

#[derive(Default)]
pub struct Net {
    list: Vec<Adapter>,
    clock_set: bool,
}

impl Net {
    pub fn look(&mut self) {
        let now: Vec<String> = names("/sys/class/net")
            .into_iter()
            .filter(|n| read(&format!("/sys/class/net/{n}/type")) == "1" && std::path::Path::new(&format!("/sys/class/net/{n}/device")).exists())
            .collect();
        for a in self.list.iter().filter(|a| !now.contains(&a.name) && a.pid > 0) {
            unsafe { libc::kill(a.pid, libc::SIGTERM) };
        }
        self.list.retain(|a| now.contains(&a.name));
        for name in now {
            if !self.list.iter().any(|a| a.name == name) {
                link_up(&name);
                self.list.push(Adapter { name, pid: 0, cable: false });
            }
        }
    }

    pub fn tick(&mut self) {
        if self.list.is_empty() {
            self.look();
        }
        for a in &mut self.list {
            let cable = read(&format!("/sys/class/net/{}/carrier", a.name)) == "1";
            if cable && a.pid == 0 {
                a.pid = start(&["udhcpc", "-f", "-i", &a.name, "-s", "/usr/lib/candor/dhcp.sh", "-A", "4", "-x", "hostname:candor"]);
            } else if !cable && a.cable && a.pid > 0 {
                // a new cable may lead to a different network
                unsafe { libc::kill(a.pid, libc::SIGTERM) };
            }
            a.cable = cable;
        }
        // Only a PC that has lost track of time asks the internet for it.
        if !self.clock_set && candor_core::clock::now() < 1_750_000_000 && matches!(self.state(), Network::Connected { .. }) {
            self.clock_set = true;
            start(&["ntpd", "-n", "-q", "-p", "pool.ntp.org"]);
        }
    }

    pub fn reaped(&mut self, pid: i32) {
        for a in self.list.iter_mut().filter(|a| a.pid == pid) {
            a.pid = 0;
        }
    }

    pub fn state(&self) -> Network {
        if self.list.is_empty() {
            return Network::NoAdapter;
        }
        if let Some(address) = self.list.iter().filter(|a| a.cable).find_map(|a| address(&a.name)) {
            return Network::Connected { address };
        }
        if self.list.iter().any(|a| a.cable) {
            Network::Connecting
        } else {
            Network::NoCable
        }
    }
}

fn start(args: &[&str]) -> i32 {
    let mut c = Command::new("/bin/busybox");
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    c.spawn().map_or(0, |p| p.id() as i32)
}
