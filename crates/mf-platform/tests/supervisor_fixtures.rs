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
    #[cfg(unix)]
    let check = |host, seen: &Observation, expected| {
        for row in table(host, Tier::Process, &[], seen) {
            assert!(!row.tested, "an observation is not a test");
            let known = limits.contains(&row.control);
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
    // A version makes a control a candidate or rules it out. It shows nothing.
    for (version, expected) in [("10.0.22631.2861", true), ("6.1.7601", false)] {
        let seen = Observation::windows(&format!("\r\nMicrosoft Windows [Version {version}]"));
        assert!(seen.controls.is_empty(), "{version}");
        for row in table(Host::Windows, Tier::Process, &[], &seen) {
            assert!(row.observed.is_none() && !row.tested);
            if limits.contains(&row.control) {
                let candidate = expected && row.control != NoNetwork;
                assert_eq!(row.candidate, candidate, "{:?}", row.control);
            }
        }
    }
    // Unreadable files give no answer. They are not a missing control.
    let nothing = Observation::linux(std::path::Path::new("/nonexistent"));
    assert!(nothing.controls.is_empty() && nothing.facts.is_empty());
    assert!(Observation::windows("").controls.is_empty());
}
#[cfg(unix)]
#[test]
fn unavailable_information_stays_unknown() {
    use Control::*;
    let group = "sys/fs/cgroup/user.slice/session.scope";
    let user = "proc/sys/kernel/unprivileged_userns_clone";
    let shield = "proc/sys/kernel/apparmor_restrict_unprivileged_userns";
    let look = |change: &dyn Fn(&std::path::Path)| {
        let root = fixtures::Fixture::new("partial").unwrap();
        host::linux(&root.0, true).unwrap();
        change(&root.0);
        Observation::linux(&root.0).controls
    };
    let put = |root: &std::path::Path, path: &str, text: &str| {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), text).unwrap();
    };
    let whole = look(&|_| ());
    assert_eq!(whole.len(), 6);
    let limits = [HardMemory, ProcessCount, CpuTime];
    let without = |gone: &[Control]| {
        let mut rest = whole.clone();
        rest.retain(|c, _| !gone.contains(c));
        rest
    };
    let remove = |path: String| look(&|root| std::fs::remove_file(root.join(&path)).unwrap());
    // One unreadable file leaves only the controls behind it open.
    assert_eq!(
        remove(format!("{group}/cgroup.controllers")),
        without(&limits)
    );
    for file in ["cgroup.procs", "cgroup.subtree_control"] {
        assert_eq!(
            remove(format!("{group}/{file}")),
            without(&[HardMemory, ProcessCount, CpuTime, TreeStop]),
            "{file}"
        );
    }
    let hidden = look(&|root| std::fs::remove_dir_all(root.join("sys/fs/cgroup")).unwrap());
    assert_eq!(
        hidden,
        without(&[HardMemory, ProcessCount, CpuTime, TreeStop])
    );
    // A readable list or folder without the mechanism is an observation.
    let short = look(&|root| put(root, &format!("{group}/cgroup.controllers"), "cpu\n"));
    assert_eq!(limits.map(|c| short[&c]), [false, false, true]);
    assert!(!remove(format!("{group}/cgroup.kill"))[&TreeStop]);
    let old = look(&|root| put(root, "proc/self/cgroup", "4:memory:/user\n"));
    assert_eq!(limits.map(|c| old[&c]), [false; 3]);
    // A namespace setting that is there and unreadable is no permission.
    for path in [user, shield] {
        for (text, expected) in [
            ("?", None),
            ("0", Some(path == shield)),
            ("1", Some(path == user)),
        ] {
            let seen = look(&|root| put(root, path, text));
            assert_eq!(seen.get(&NoNetwork).copied(), expected, "{path} {text}");
        }
        // One known refusal settles the answer.
        let refused = look(&|root| {
            put(root, path, "?");
            put(root, "proc/sys/user/max_net_namespaces", "0");
        });
        assert!(!refused[&NoNetwork]);
    }
}
#[test]
fn missing_controls_stop_dispatch() {
    fixtures::run().unwrap()
}
