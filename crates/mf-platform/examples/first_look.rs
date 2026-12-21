#![forbid(unsafe_code)]
//! Print a device inventory without changing the placement policy.
mod fixtures;
use mf_platform::supervisor::{Host, Tier, table};

fn inventory(host: Host) -> Vec<mf_platform::supervisor::Row> {
    let rows = table(host, Tier::Process, &[]);
    println!("{host:?} process candidates\ncontrol needed found tested");
    for row in &rows {
        println!(
            "{:?} {} {} {}",
            row.control, row.needed, row.found, row.tested
        );
    }
    rows
}
fn main() -> std::io::Result<()> {
    let host = Host::current();
    inventory(host);
    if host == Host::Mac {
        println!("Stand-ins only. No device qualification.");
        inventory(Host::Linux);
        inventory(Host::Windows);
    }
    fixtures::run()
}
