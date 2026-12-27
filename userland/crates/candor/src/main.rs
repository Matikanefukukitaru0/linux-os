//! All of Candor is one program that goes by many names. Sharing one file
//! means sharing one copy in memory, which matters on a PC with little of it.

mod bluetooth;
mod sound;
mod update;
mod why;
mod wifi;

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    let called = args.remove(0);
    let mut name = called.rsplit('/').next().unwrap_or("candor").to_string();
    if name == "candor" && !args.is_empty() {
        name = args.remove(0);
    }
    if matches!(name.as_str(), "--list" | "why" | "what" | "wifi" | "bluetooth" | "sound" | "update" | "ldconfig") {
        // `sound | head -1` is no reason to crash
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    match name.as_str() {
        "init" => candor_init::run(),
        "steward" => candor_steward::run(),
        "install-worker" => candor_steward::install_worker(args.first().map_or("", |a| a)),
        "desktop" => candor_shell::run(&args),
        // the names it goes by, for building the system image
        "--list" => candor_core::apps::APPS.iter().map(|a| a.id).chain(["why", "what", "open", "xdg-open", "wifi", "bluetooth", "sound", "update"]).for_each(|a| println!("{a}")),
        "--pointers" => candor_shell::write_pointers(args.first().map_or("", |a| a)),
        "why" => why::run(&args),
        "ldconfig" => why::libraries(&args),
        "what" => why::what(&args),
        "wifi" => wifi::run(&args),
        "bluetooth" => bluetooth::run(&args),
        "sound" => sound::run(&args),
        "update" => update::run(&args),
        "update-get" => candor_update::get::run(&args),
        "update-put" => candor_update::put::run(),
        "sound-server" => candor_sound::run(),
        // the second is what programs from elsewhere call it
        "open" | "xdg-open" => why::open(&args),
        app if candor_apps::run(app, &args) => {}
        _ => {
            eprintln!("candor: there is no part called {name:?}");
            std::process::exit(127);
        }
    }
}
