#![forbid(unsafe_code)]
use mf_platform::supervisor::{Host, Observation, Tier, table};
use mf_wire::record::Control;
mod fixtures {
    include!("../examples/fixtures/mod.rs");
}
#[cfg(unix)]
mod host {
    include!("../examples/fixtures/host.rs");
}
#[test]
fn stand_ins_do_not_qualify_routes() {
    for host in [Host::Linux, Host::Windows] {
        let rows = table(host, Tier::Process, &[], &Observation::default());
        assert!(rows.iter().any(|r| r.candidate));
        assert!(!rows.iter().any(|r| r.tested || r.observed.is_some()));
    }
}
#[test]
fn hosts_of_one_system_differ_in_what_is_observed() {
    use Control::*;
    let limits = [
        TreeStop,
        HardMemory,
        CpuTime,
        ProcessCount,
        NoNetwork,
        FileScope,
    ];
    let check = |host, seen: &Observation, expected| {
        for row in table(host, Tier::Process, &[], seen) {
            assert!(!row.tested, "an observation is not a test");
            let known =
                limits.contains(&row.control) && (host, row.control) != (Host::Windows, NoNetwork);
            assert_eq!(row.observed, known.then_some(expected), "{:?}", row.control);
        }
    };
    #[cfg(unix)]
    for open in [true, false] {
        let root = fixtures::Fixture::new(if open { "open" } else { "closed" }).unwrap();
        host::linux(&root.0, open).unwrap();
        let seen = Observation::linux(&root.0);
        check(Host::Linux, &seen, open);
        assert!(
            seen.facts
                .contains(&("processor features", "sse2 avx2".into()))
        );
        assert!(seen.facts.contains(&("available memory", "2048 kB".into())));
    }
    for (version, expected) in [("10.0.22631.2861", true), ("6.1.7601", false)] {
        let seen = Observation::windows(&format!("\r\nMicrosoft Windows [Version {version}]"));
        check(Host::Windows, &seen, expected);
    }
    // Unreadable files give no answer. They are not a missing control.
    let nothing = Observation::linux(std::path::Path::new("/nonexistent"));
    assert!(nothing.controls.is_empty() && nothing.facts.is_empty());
    assert!(Observation::windows("").controls.is_empty());
}
#[test]
fn missing_controls_stop_dispatch() {
    fixtures::run().unwrap()
}
