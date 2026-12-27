//! Who draws 3D pictures on this PC, and why it is not the graphics chip.

use std::fs;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub enum Drawer {
    /// Whose it is, as in "the Intel graphics chip".
    Chip(&'static str),
    /// The processor does it, slowly, because of this.
    Processor(&'static str),
}

/// Intel's before 2006. Their driver went out of Mesa's hands long ago.
const TOO_OLD: [u16; 18] = [
    0x3577, 0x2562, 0x3582, 0x358e, 0x2572, 0x2582, 0x258a, 0x2592, 0x2772, 0x27a2, 0x27ae, 0x29b2, 0x29c2, 0x29d2, 0xa001, 0xa011, 0x7121, 0x1132,
];

pub fn drawer() -> Drawer {
    let names = |dir: &Path| -> Vec<_> { fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect() };
    let hex = |p: &Path, n: &str| fs::read_to_string(p.join(n)).ok().and_then(|s| u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()).unwrap_or(0);
    // on the PCI bus, 03 is for pictures
    let cards: Vec<(u16, u16)> = names(Path::new("/sys/bus/pci/devices"))
        .iter()
        .filter(|p| hex(p, "class") >> 16 == 3)
        .map(|p| (hex(p, "vendor") as u16, hex(p, "device") as u16))
        .collect();
    let shares = names(Path::new("/sys/class/drm")).iter().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("renderD"))).any(|p| {
        // a virtual card says in its first feature whether it can do 3D
        let first = |p: &Path| fs::read_to_string(p.join("features")).is_ok_and(|f| f.starts_with('1'));
        let device = p.join("device");
        first(&device) || names(&device).iter().any(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("virtio")) && first(d))
    });
    let intel = names(Path::new("/sys/bus/pci/drivers/i915")).iter().any(|p| p.join("class").exists());
    judge(&cards, intel, shares)
}

/// `intel`: its driver has found something to do. `shares`: a real PC lends its chip.
fn judge(cards: &[(u16, u16)], intel: bool, shares: bool) -> Drawer {
    let made_by = |v: &[u16]| cards.iter().any(|c| v.contains(&c.0));
    let old = cards.iter().any(|c| c.0 == 0x8086 && TOO_OLD.contains(&c.1));
    if intel && !old {
        Drawer::Chip("the Intel graphics chip")
    } else if shares {
        Drawer::Chip("the graphics chip of the real PC")
    } else if old {
        Drawer::Processor("this Intel graphics chip is too old for its driver")
    } else if made_by(&[0x1002]) {
        Drawer::Processor("Candor has no driver for AMD graphics yet")
    } else if made_by(&[0x10de]) {
        Drawer::Processor("Candor has no driver for NVIDIA graphics yet")
    } else if made_by(&[0x1234, 0x15ad, 0x1af4, 0x80ee, 0x1b36, 0x1414]) {
        Drawer::Processor("this virtual PC has no 3D graphics")
    } else {
        Drawer::Processor("Candor has no driver for this graphics chip")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_right_one_draws() {
        // an HP 408 G1, a laptop with two chips, a netbook, and others
        assert_eq!(judge(&[(0x8086, 0x0402)], true, false), Drawer::Chip("the Intel graphics chip"));
        assert_eq!(judge(&[(0x10de, 0x1c8d), (0x8086, 0x591b)], true, false), Drawer::Chip("the Intel graphics chip"));
        assert_eq!(judge(&[(0x8086, 0xa011)], true, false), Drawer::Processor("this Intel graphics chip is too old for its driver"));
        assert_eq!(judge(&[(0x1002, 0x98e4)], false, false), Drawer::Processor("Candor has no driver for AMD graphics yet"));
        assert_eq!(judge(&[(0x1af4, 0x1050)], false, true), Drawer::Chip("the graphics chip of the real PC"));
        assert_eq!(judge(&[(0x1af4, 0x1050)], false, false), Drawer::Processor("this virtual PC has no 3D graphics"));
        assert_eq!(judge(&[], false, false), Drawer::Processor("Candor has no driver for this graphics chip"));
    }
}
