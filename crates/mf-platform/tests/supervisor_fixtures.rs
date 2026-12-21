#![forbid(unsafe_code)]
use mf_platform::supervisor::{Host, Tier, table};
mod fixtures {
    include!("../examples/fixtures/mod.rs");
}
#[test]
fn stand_ins_do_not_qualify_routes() {
    for host in [Host::Linux, Host::Windows] {
        let rows = table(host, Tier::Process, &[]);
        assert!(rows.iter().any(|r| r.found));
        assert!(!rows.iter().any(|r| r.tested));
    }
}
#[test]
fn missing_controls_stop_dispatch() {
    fixtures::run().unwrap()
}
