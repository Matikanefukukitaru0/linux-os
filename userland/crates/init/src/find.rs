//! Stage one: find the system image and move into it.

use crate::sys::{log, mount, read, unmount};
use std::path::Path;
use std::time::{Duration, Instant};

pub const DATA_LABEL: &str = "CANDOR-DATA";

pub fn run() -> ! {
    let _ = mount("proc", "/proc", "proc", 0, "");
    let _ = mount("sysfs", "/sys", "sysfs", 0, "");
    let _ = mount("dev", "/dev", "devtmpfs", 0, "mode=0755");
    log("looking for the system image");
    let start = Instant::now();
    // An installed Candor and a stick can both be plugged in; the boot loader
    // knows which one it came from.
    let line = read("/proc/cmdline");
    let place = candor_core::update::place(&line);
    let installed = place.is_some();
    // The disk has two places, for this version and the one before or after.
    let image = place.map_or("candor/system.img".into(), |p| format!("candor/{}/system.img", p.name()));
    let kinds: &[&str] = if installed { &["vfat"] } else { &["iso9660", "vfat"] };
    let dev = loop {
        if let Some(d) = devices().into_iter().find(|d| holds_image(d, kinds, &image)) {
            break d;
        }
        // slow USB sticks can take a while to show up
        if start.elapsed() > Duration::from_secs(30) {
            stop(
                "Candor cannot find itself",
                "The PC started, but the drive with the rest of Candor on it does not answer. If you are using a USB stick, \
                 try another socket. Hold the power button to switch off.",
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    log(&format!("system image is on {dev}"));
    let img = format!("/medium/{image}");
    let root = "/newroot";
    if let Err(e) = mount(&img, root, "erofs", libc::MS_RDONLY, "") {
        log(&format!("system image: {e}"));
        stop(
            "Candor is damaged",
            "The system image is there, but it cannot be read. The drive may be failing, or the copy went wrong. \
             Making a new Candor stick should fix it. Hold the power button to switch off.",
        );
    }

    mount("run", "/newroot/run", "tmpfs", 0, "mode=0755,size=32m").expect("run");
    let _ = std::fs::create_dir_all("/newroot/run/candor");
    let _ = std::fs::write("/newroot/run/candor/medium", &dev);
    let _ = mount("/medium", "/newroot/run/medium", "", libc::MS_MOVE, "");

    // Somewhere to keep the user's things. Without an installed Candor that is
    // memory, and the desktop says so.
    let data = devices().into_iter().filter(|_| installed).find(|d| label(d).as_deref() == Some(DATA_LABEL));
    let kept = data.as_ref().is_some_and(|d| {
        // after a power cut, put the filesystem in order before using it
        let check = std::process::Command::new("/newroot/sbin/e2fsck").args(["-p", &format!("/dev/{d}")]).output();
        // the steward tells the user what came of it
        let code = check.ok().and_then(|c| c.status.code()).unwrap_or(8);
        let _ = std::fs::write("/newroot/run/candor/disk-check", code.to_string());
        let r = mount(&format!("/dev/{d}"), "/newroot/data", "ext4", libc::MS_NOATIME, "commit=5");
        if let Err(e) = &r {
            log(&format!("the user's files on {d}: {e}"));
        }
        r.is_ok()
    });
    if !kept {
        mount("data", "/newroot/data", "tmpfs", 0, "mode=0755,size=60%").expect("data");
        let _ = std::fs::write("/newroot/run/candor/trying", if data.is_some() { "broken" } else { "" });
    }

    for m in ["proc", "sys", "dev"] {
        let _ = mount(&format!("/{m}"), &format!("{root}/{m}"), "", libc::MS_MOVE, "");
    }
    // Free the memory disk before leaving it.
    for f in ["/bin/candor", "/stage1", "/init"] {
        let _ = std::fs::remove_file(f);
    }
    std::env::set_current_dir(root).expect("root");
    let _ = mount(".", "/", "", libc::MS_MOVE, "");
    let _ = std::os::unix::fs::chroot(".");
    std::env::set_current_dir("/").expect("root");
    let e = std::os::unix::process::CommandExt::exec(&mut std::process::Command::new("/sbin/init"));
    log(&format!("could not start the system: {e}"));
    stop("Candor is damaged", "The system image has no working start program in it. Hold the power button to switch off.");
}

fn stop(title: &str, text: &str) -> ! {
    log(title);
    for _ in 0..50 {
        if candor_shell::show_message(title, text) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // A new version that gets no further than this: after the next try, the
    // boot loader returns to the one before.
    if candor_core::update::trial(&read("/proc/cmdline")) {
        std::thread::sleep(Duration::from_secs(5));
        unsafe { libc::reboot(libc::RB_AUTOBOOT) };
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// Block devices worth looking at, partitions before whole disks.
fn devices() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir("/sys/class/block")
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.retain(|n| !["loop", "zram", "ram"].iter().any(|p| n.starts_with(p)) && read(&format!("/sys/class/block/{n}/size")) != "0");
    v.sort_by_key(|n| (!Path::new(&format!("/sys/class/block/{n}/partition")).exists(), n.clone()));
    v
}

fn head(dev: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut b = Vec::new();
    std::fs::File::open(format!("/dev/{dev}")).ok()?.take(0x8800).read_to_end(&mut b).ok()?;
    (b.len() == 0x8800).then_some(b)
}

/// The label of an ext4 volume.
fn label(dev: &str) -> Option<String> {
    let b = head(dev)?;
    if b[0x438..0x43a] != [0x53, 0xef] {
        return None;
    }
    Some(String::from_utf8_lossy(&b[0x478..0x488]).trim_end_matches('\0').to_string())
}

fn holds_image(dev: &str, kinds: &[&str], image: &str) -> bool {
    let Some(b) = head(dev) else { return false };
    let kind = if &b[0x8001..0x8006] == b"CD001" {
        "iso9660"
    } else if &b[82..87] == b"FAT32" || &b[54..57] == b"FAT" {
        "vfat"
    } else {
        return false;
    };
    if !kinds.contains(&kind) {
        return false;
    }
    if mount(&format!("/dev/{dev}"), "/medium", kind, libc::MS_RDONLY, "").is_err() {
        return false;
    }
    if Path::new("/medium").join(image).exists() {
        return true;
    }
    let _ = unmount("/medium", false);
    false
}
