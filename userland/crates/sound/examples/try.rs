//! The sound server on any Linux PC, without sound hardware:
//! `cargo run --release -p candor-sound --example try -- /tmp/sound /tmp/heard.f32`
//! and then `PULSE_SERVER=unix:/tmp/sound pactl info`.
fn main() {
    candor_sound::try_out(&std::env::args().skip(1).collect::<Vec<_>>())
}
