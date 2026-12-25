//! Print the XKB keymap for a layout: cargo run -p candor-core --example xkb -- de
fn main() {
    let name = std::env::args().nth(1).unwrap_or("us".into());
    print!("{}", candor_core::keys::Layout::load(&name).to_xkb());
}
