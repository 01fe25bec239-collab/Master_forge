#![forbid(unsafe_code)]
//! Print what this computer offers. The kit reads and changes no setting, and
//! it leaves the placement policy alone.
mod fixtures;
mod host {
    include!("fixtures/host.rs");
}
use mf_platform::supervisor::{Host, Observation, Tier, table};

fn inventory(title: &str, host: Host, seen: &Observation) {
    println!("{title}, {host:?} process");
    for (name, value) in &seen.facts {
        println!("{name}: {value}");
    }
    println!("control needed candidate observed tested");
    for row in table(host, Tier::Process, &[], seen) {
        let observed = row.observed.map_or("unknown".into(), |v| v.to_string());
        println!(
            "{:?} {} {} {observed} {}",
            row.control, row.needed, row.candidate, row.tested
        );
    }
}
fn main() -> std::io::Result<()> {
    let host = Host::current();
    if std::env::args().nth(1).is_none() {
        inventory("This computer", host, &Observation::current());
        println!("Observed controls stay closed until their device test passes.");
        if host == Host::Mac {
            println!("Stand-ins only. No device qualification.");
            for (title, open) in [("Delegated stand-in", true), ("Restricted stand-in", false)] {
                let root = fixtures::Fixture::new("stand-in")?;
                host::linux(&root.0, open)?;
                inventory(title, Host::Linux, &Observation::linux(&root.0));
            }
            for version in ["10.0.19045.3803", "6.1.7601"] {
                let seen = Observation::windows(&format!("Microsoft Windows [Version {version}]"));
                inventory("Stand-in", Host::Windows, &seen);
            }
        }
    }
    fixtures::run()
}
