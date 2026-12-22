#![forbid(unsafe_code)]
mod fixtures;
fn main() -> std::io::Result<()> {
    fixtures::run()
}
