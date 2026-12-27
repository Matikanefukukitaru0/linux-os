//! Measuring the machine as a whole.

use crate::drives::Drives;
use crate::sys::{names, number, read, set, space};
use candor_core::graphics::{self, Drawer};
use candor_core::proto::Battery;
use candor_core::why::{AppSample, DiskSample, Snapshot};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

#[derive(Clone, Default, Debug, PartialEq)]
struct Counters {
    busy: u64,
    total: u64,
    /// Stalled microseconds: processor, memory, disk.
    wait: [u64; 3],
    disks: HashMap<String, [u64; 3]>,
}

pub struct Meter {
    pub cores: u32,
    pub cpu: f32,
    wait: [f32; 3],
    pub memory_total: u64,
    pub memory_free: u64,
    disks: Vec<DiskSample>,
    pub home: (u64, u64),
    pub temperature: Option<f32>,
    pub battery: Option<Battery>,
    pub brightness: Option<f32>,
    ring: VecDeque<(Instant, Counters)>,
    /// When the processor last said it was slowing itself down.
    throttled: Option<Instant>,
    throttle_count: u64,
    thermometer: Option<String>,
}

/// Total and available memory, in bytes.
pub fn memory() -> (u64, u64) {
    parse_memory(&read("/proc/meminfo"))
}

fn parse_memory(t: &str) -> (u64, u64) {
    let get = |k: &str| {
        t.lines().find_map(|l| l.strip_prefix(k)?.trim().split(' ').next()?.parse::<u64>().ok()).unwrap_or(0) * 1024
    };
    (get("MemTotal:"), get("MemAvailable:"))
}

/// Busy and total time of all processors together.
fn parse_cpu(t: &str) -> (u64, u64) {
    let v: Vec<u64> = t.lines().next().unwrap_or("").split_whitespace().skip(1).take(8).filter_map(|n| n.parse().ok()).collect();
    let total: u64 = v.iter().sum();
    let idle = v.get(3).unwrap_or(&0) + v.get(4).unwrap_or(&0);
    (total - idle, total)
}

/// Sectors read, sectors written, milliseconds busy.
fn parse_disk(t: &str) -> [u64; 3] {
    let v: Vec<u64> = t.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    let at = |i: usize| v.get(i).copied().unwrap_or(0);
    [at(2), at(6), at(9)]
}

pub fn is_real_disk(n: &str) -> bool {
    !["loop", "zram", "ram", "dm-", "md"].iter().any(|p| n.starts_with(p)) && !n.contains("boot") && !n.contains("rpmb")
}

fn thermometer() -> Option<String> {
    let mut best = None;
    for h in names("/sys/class/hwmon") {
        let d = format!("/sys/class/hwmon/{h}");
        let rank = match read(&format!("{d}/name")).as_str() {
            "coretemp" | "k10temp" => 0,
            "acpitz" => 1,
            _ => continue,
        };
        let f = format!("{d}/temp1_input");
        if number(&f).is_some() && best.as_ref().is_none_or(|b: &(i32, String)| rank < b.0) {
            best = Some((rank, f));
        }
    }
    best.map(|b| b.1)
}

fn backlight() -> Option<String> {
    let all = names("/sys/class/backlight");
    let rank = |n: &String| match read(&format!("/sys/class/backlight/{n}/type")).as_str() {
        "firmware" => 0,
        "platform" => 1,
        _ => 2,
    };
    all.into_iter().min_by_key(rank).map(|n| format!("/sys/class/backlight/{n}"))
}

pub fn set_brightness(b: f32) {
    if let Some(d) = backlight() {
        let max = number(&format!("{d}/max_brightness")).unwrap_or(100);
        // never quite dark: a black screen is a trap
        let v = (max as f32 * b.clamp(0.02, 1.0)).round().max(1.0);
        set(&format!("{d}/brightness"), &(v as u64).to_string());
    }
}

fn battery() -> Option<Battery> {
    for n in names("/sys/class/power_supply") {
        let d = format!("/sys/class/power_supply/{n}");
        // mice and headsets have batteries too, but not this one
        if read(&format!("{d}/type")) != "Battery" || read(&format!("{d}/scope")) == "Device" {
            continue;
        }
        let Some(percent) = number(&format!("{d}/capacity")) else { continue };
        let charging = read(&format!("{d}/status")) != "Discharging";
        let get = |a: &str, b: &str| number(&format!("{d}/{a}")).or_else(|| number(&format!("{d}/{b}")));
        let left = get("energy_now", "charge_now").zip(get("power_now", "current_now")).filter(|x| x.1 > 0 && !charging);
        return Some(Battery { percent: percent as f32, charging, minutes_left: left.map(|(e, p)| e as f32 / p as f32 * 60.0) });
    }
    None
}

impl Meter {
    pub fn new() -> Meter {
        let (memory_total, memory_free) = memory();
        let mut m = Meter {
            cores: read("/proc/stat").lines().filter(|l| l.starts_with("cpu") && !l.starts_with("cpu ")).count().max(1) as u32,
            cpu: 0.0,
            wait: [0.0; 3],
            memory_total,
            memory_free,
            disks: Vec::new(),
            home: (0, 0),
            temperature: None,
            battery: battery(),
            brightness: None,
            ring: VecDeque::new(),
            throttled: None,
            throttle_count: 0,
            thermometer: thermometer(),
        };
        m.throttle_count = m.throttle();
        m
    }

    fn throttle(&self) -> u64 {
        number("/sys/devices/system/cpu/cpu0/thermal_throttle/package_throttle_total_time_ms")
            .or_else(|| number("/sys/devices/system/cpu/cpu0/thermal_throttle/core_throttle_total_time_ms"))
            .unwrap_or(0)
    }

    fn count(&self) -> Counters {
        let (busy, total) = parse_cpu(&read("/proc/stat"));
        let wait = ["cpu", "memory", "io"].map(|w| crate::apps::stalled(&read(&format!("/proc/pressure/{w}"))));
        let disks = names("/sys/block")
            .into_iter()
            .filter(|n| is_real_disk(n))
            .map(|n| {
                let s = parse_disk(&read(&format!("/sys/block/{n}/stat")));
                (n, s)
            })
            .collect();
        Counters { busy, total, wait, disks }
    }

    pub fn tick(&mut self, drives: &Drives) {
        let now = Instant::now();
        self.ring.push_back((now, self.count()));
        while self.ring.len() > 2 && now - self.ring[0].0 > Duration::from_millis(3200) {
            self.ring.pop_front();
        }
        let (a, b) = (&self.ring[0], &self.ring[self.ring.len() - 1]);
        let t = (b.0 - a.0).as_secs_f64();
        if t > 0.2 {
            self.cpu = (b.1.busy - a.1.busy) as f32 / (b.1.total - a.1.total).max(1) as f32;
            self.wait = [0, 1, 2].map(|i| ((b.1.wait[i].saturating_sub(a.1.wait[i])) as f64 / 1e6 / t).min(1.0) as f32);
            self.disks = b
                .1
                .disks
                .iter()
                .filter_map(|(n, new)| {
                    let old = a.1.disks.get(n)?;
                    let d = |i: usize| new[i].saturating_sub(old[i]) as f64 / t;
                    let spinning = read(&format!("/sys/block/{n}/queue/rotational")) == "1" && !drives.is_stick(n);
                    Some(DiskSample {
                        name: drives.name_of(n).unwrap_or(if spinning { "The hard disk" } else { "The disk" }.into()),
                        busy: (d(2) / 1000.0).min(1.0) as f32,
                        read: d(0) * 512.0,
                        write: d(1) * 512.0,
                        spinning,
                    })
                })
                .collect();
        }
        (self.memory_total, self.memory_free) = memory();
        self.home = space("/home");
        self.temperature = self.thermometer.as_ref().and_then(|t| number(t)).map(|t| t as f32 / 1000.0);
        self.battery = battery();
        self.brightness = backlight().and_then(|d| {
            Some(number(&format!("{d}/brightness"))? as f32 / number(&format!("{d}/max_brightness"))?.max(1) as f32)
        });
        let c = self.throttle();
        // a hiccup of a few milliseconds is not worth a word
        if c > self.throttle_count + 100 {
            self.throttled = Some(now);
        }
        self.throttle_count = c;
    }

    pub fn snapshot(&self, apps: Vec<AppSample>, own_work: Option<String>) -> Snapshot {
        Snapshot {
            cores: self.cores as f32,
            cpu: self.cpu,
            cpu_wait: self.wait[0],
            memory_wait: self.wait[1],
            disk_wait: self.wait[2],
            memory_total: self.memory_total,
            memory_free: self.memory_free,
            temperature: self.temperature,
            throttled: self.throttled.is_some_and(|t| t.elapsed() < Duration::from_secs(8)),
            disks: self.disks.clone(),
            home_total: self.home.0,
            home_free: self.home.1,
            battery: self.battery.as_ref().map(|b| (b.percent, b.charging)),
            // looked up only when it explains something
            no_chip: match apps.iter().any(|a| a.drawing > 0.3).then(graphics::drawer) {
                Some(Drawer::Processor(because)) => Some(because),
                _ => None,
            },
            apps,
            own_work,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_files_are_understood() {
        assert_eq!(parse_memory("MemTotal:  2048 kB\nMemFree: 1 kB\nMemAvailable:   1024 kB\n"), (2 << 20, 1 << 20));
        assert_eq!(parse_cpu("cpu  10 0 5 80 5 0 0 0 0 0\ncpu0 1 1 1 1\n"), (15, 100));
        assert_eq!(parse_disk("  1 2 300 4 5 6 700 8 0 900 1000 0 0"), [300, 700, 900]);
        assert_eq!(parse_cpu(""), (0, 0));
    }
}
