//! The apps that come with Candor. Each runs as a process of its own.

mod browser;
mod calculator;
pub mod fetch;
mod files;
mod install;
mod mines;
mod music;
mod notepad;
mod paint;
mod pick;
mod pictures;
mod program;
mod settings;
mod song;
mod taskmanager;
mod terminal;
mod troublemaker;
mod updates;
mod windows;
mod wine;
mod x11;

use candor_ui::client::run as window;

/// Run the app called `name`. False if there is none.
pub fn run(name: &str, args: &[String]) -> bool {
    match name {
        "browser" if browser::Browser::passed_on(args) => {}
        "browser" => window(browser::Browser::new(args)),
        "calculator" => window(calculator::Calculator::new(args)),
        "files" => window(files::Files::new(args)),
        "install" => window(install::Install::new()),
        "mines" => window(mines::Mines::new()),
        "music" if music::Music::passed_on(args) => {}
        "music" => window(music::Music::new(args)),
        "notepad" => window(notepad::Notepad::new(args)),
        "paint" => window(paint::Paint::new(args)),
        "pictures" => window(pictures::Pictures::new(args)),
        "program" => program::run(args),
        "settings" => window(settings::SettingsApp::new(args)),
        "taskmanager" => window(taskmanager::TaskManager::new(args)),
        "terminal" => {
            x11::attend();
            window(terminal::Terminal::new(args))
        }
        "windows" => window(windows::Programs::new(args)),
        "wine" => wine::host(),
        "troublemaker" => window(troublemaker::Troublemaker::new(args)),
        _ => return false,
    }
    true
}
