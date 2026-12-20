#![forbid(unsafe_code)]
mod fixtures;
fn main() -> std::io::Result<()> {
    fixtures::run()
}
#[test]
fn missing_controls_stop_dispatch() {
    fixtures::run().unwrap()
}
