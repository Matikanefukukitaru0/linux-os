//! The apps that come with Candor. Each runs as a process of its own.

mod calculator;

/// Run the app called `name`. False if there is none.
pub fn run(name: &str, args: &[String]) -> bool {
    match name {
        "calculator" => candor_ui::client::run(calculator::Calculator::new(args)),
        _ => return false,
    }
    true
}
