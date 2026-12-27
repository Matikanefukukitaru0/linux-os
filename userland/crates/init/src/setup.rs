//! Stage two: get the machine ready.

use crate::sys::{chown, log, mount, read, set, swap_on};

pub const USER: u32 = 1000;
pub const HOME: &str = "/home/you";

pub fn run() {
    let quiet = libc::MS_NOSUID | libc::MS_NODEV;
    let _ = mount("devpts", "/dev/pts", "devpts", libc::MS_NOSUID, "gid=0,mode=620,ptmxmode=666");
    let _ = mount("shm", "/dev/shm", "tmpfs", quiet, "mode=1777");
    let _ = mount("tmp", "/tmp", "tmpfs", quiet, "mode=1777,size=30%");
    let _ = mount("media", "/media", "tmpfs", quiet, "mode=0755,size=1m");
    let _ = mount("cgroup2", "/sys/fs/cgroup", "cgroup2", quiet | libc::MS_NOEXEC, "nsdelegate");
    let _ = mount("debugfs", "/sys/kernel/debug", "debugfs", quiet | libc::MS_NOEXEC, "mode=0700");
    let _ = std::fs::remove_file("/dev/ptmx");
    let _ = std::os::unix::fs::symlink("pts/ptmx", "/dev/ptmx");

    set("/proc/sys/kernel/hostname", "candor");
    set("/proc/sys/kernel/printk", "3 4 1 3");
    set("/proc/sys/kernel/core_pattern", "|/bin/false");
    set("/proc/sys/fs/inotify/max_user_watches", "65536");
    // Phones tethered over USB and cables both just work with these.
    set("/proc/sys/net/ipv4/ping_group_range", "0 2147483647");

    memory();
    cgroups();
    home();

    std::fs::create_dir_all("/run/user").ok();
    chown("/run/user", USER);
    // for nobody else, which some programs insist on
    std::fs::set_permissions("/run/user", std::os::unix::fs::PermissionsExt::from_mode(0o700)).ok();
    // Some programs want a number that tells this PC from others. It is a new
    // one each time, so that nobody can recognise the PC by it.
    if let Ok(id) = std::fs::read_to_string("/proc/sys/kernel/random/uuid") {
        std::fs::write("/run/machine-id", id.replace('-', "")).ok();
    }
    std::fs::create_dir_all("/run/log").ok();
    unsafe {
        // the loopback interface, which many programs take for granted
        let s = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        let mut r: libc::ifreq = std::mem::zeroed();
        r.ifr_name[0] = b'l' as _;
        r.ifr_name[1] = b'o' as _;
        r.ifr_ifru.ifru_flags = (libc::IFF_UP | libc::IFF_RUNNING) as _;
        libc::ioctl(s, libc::SIOCSIFFLAGS as _, &r);
        libc::close(s);
    }
    log("machine is set up");
}

/// Swap into compressed memory: three or four pages fit where one did, and it
/// is a thousand times faster than an old hard disk.
fn memory() {
    let total = read("/proc/meminfo")
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:")?.trim().strip_suffix(" kB")?.trim().parse::<u64>().ok())
        .unwrap_or(1 << 20)
        * 1024;
    let size = (total * 3 / 2) & !4095;
    set("/sys/block/zram0/comp_algorithm", "zstd");
    set("/sys/block/zram0/disksize", &size.to_string());
    // but never let it take more than half of the real thing
    set("/sys/block/zram0/mem_limit", &(total / 2).to_string());
    match swap_on("/dev/zram0", size, 100) {
        Ok(()) => log(&format!("{} MB of memory, {} MB of compressed swap", total >> 20, size >> 20)),
        Err(e) => log(&format!("no compressed swap: {e}")),
    }
    set("/proc/sys/vm/swappiness", "150");
    set("/proc/sys/vm/page-cluster", "0");
    set("/proc/sys/vm/watermark_scale_factor", "50");
    // Bound how much can be waiting to be written, on any PC.
    set("/proc/sys/vm/dirty_background_bytes", &(16u64 << 20).to_string());
    set("/proc/sys/vm/dirty_bytes", &(96u64 << 20).min(total / 10).to_string());
    set("/proc/sys/vm/dirty_writeback_centisecs", "300");
    set("/proc/sys/vm/dirty_expire_centisecs", "1000");
}

fn cgroups() {
    let root = "/sys/fs/cgroup";
    for c in ["cpu", "memory", "io", "pids"] {
        set(&format!("{root}/cgroup.subtree_control"), &format!("+{c}"));
    }
    for g in ["desktop", "steward", "apps"] {
        let _ = std::fs::create_dir(format!("{root}/{g}"));
    }
    for c in ["cpu", "memory", "io", "pids"] {
        set(&format!("{root}/apps/cgroup.subtree_control"), &format!("+{c}"));
    }
    // The desktop has to answer whatever apps are up to: its turn comes first
    // and its memory is not up for grabs.
    for (g, weight, min) in [("desktop", "2000", 96u64 << 20), ("steward", "2000", 24 << 20)] {
        set(&format!("{root}/{g}/cpu.weight"), weight);
        set(&format!("{root}/{g}/memory.min"), &min.to_string());
        set(&format!("{root}/{g}/memory.swap.max"), "0");
        set(&format!("{root}/{g}/io.bfq.weight"), "800");
    }
}

fn home() {
    let made = !std::path::Path::new("/data/home/you").exists();
    std::fs::create_dir_all("/data/home/you").ok();
    let _ = mount("/data/home", "/home", "", libc::MS_BIND, "");
    chown(HOME, USER);
    for d in ["Desktop", "Documents", "Downloads", "Music", "Pictures", ".config", ".config/candor", ".local", ".local/share", ".local/share/applications"] {
        let p = format!("{HOME}/{d}");
        if std::fs::create_dir(&p).is_ok() {
            chown(&p, USER);
        }
    }
    if made {
        for (from, to) in [("welcome.txt", "Desktop/Welcome.txt")] {
            let to = format!("{HOME}/{to}");
            if std::fs::copy(format!("/usr/share/candor/{from}"), &to).is_ok() {
                chown(&to, USER);
            }
        }
    }
}
