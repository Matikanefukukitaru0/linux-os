//! The first program. It runs twice: from the small memory disk the boot
//! loader provides, where it looks for the system image, and then from that
//! image, where it sets the machine up, starts the steward and the desktop,
//! and stays to look after them.

mod find;
mod setup;
pub mod sys;
mod watch;

pub fn run() -> ! {
    if std::process::id() != 1 {
        eprintln!("init is for starting the computer; it is already running.");
        std::process::exit(1);
    }
    // A power button press or Ctrl+Alt+Del must not end us.
    unsafe {
        libc::reboot(libc::RB_DISABLE_CAD);
        libc::umask(0o022);
    }
    if std::path::Path::new("/stage1").exists() {
        find::run()
    } else {
        setup::run();
        watch::run()
    }
}
