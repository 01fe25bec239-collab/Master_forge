#![forbid(unsafe_code)]
// Run with cargo run -p mf-platform --example stop_series.
#[cfg(target_os = "macos")]
fn main() {
    use mf_platform::supervisor::*;
    use mf_wire::{Codec, Frame, Message, record::*};
    use std::{
        env, fs,
        time::{Duration, Instant},
    };
    if env::var_os("MF_SERIES").is_some() {
        assert_eq!(env::args().count(), 1);
        assert!(env::vars_os().all(|(k, _)| k == "MF_SERIES"));
        if env::var("MF_SERIES").unwrap() == "leaf" {
            fs::write("ready", b"leaf").unwrap();
            std::thread::sleep(Duration::from_secs(10));
            return;
        }
        let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS]).unwrap();
        let mut input = std::io::stdin().lock();
        let Frame {
            request,
            body: Message::Assignment(a),
        } = codec.receive(&mut input).unwrap().unwrap()
        else {
            panic!()
        };
        fs::write("scratch", b"abc").unwrap();
        if env::var("MF_SERIES").unwrap() == "finish" {
            assert!(codec.receive(&mut input).unwrap().is_none());
            codec
                .send(
                    &mut std::io::stdout(),
                    Frame {
                        request,
                        body: Message::Final(Final {
                            attempt: a.attempt,
                            sequence: Some(1),
                            outcome: Some(Outcome::Complete as i32),
                            ..Default::default()
                        }),
                    },
                )
                .unwrap();
        } else {
            let mut child = std::process::Command::new(env::current_exe().unwrap())
                .env_clear()
                .env("MF_SERIES", "leaf")
                .spawn()
                .unwrap();
            child.wait().unwrap();
        }
        return;
    }
    let program = env::current_exe().unwrap();
    let pin = *mf_types::ObjectType::BLOB
        .id_of(&fs::read(&program).unwrap())
        .as_bytes();
    let root = program
        .parent()
        .unwrap()
        .join(format!("series-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let job = |attempt, mode: &str| {
        let settings = vec![Setting {
            name: Some("MF_SERIES".into()),
            value: Some(mode.into()),
        }];
        let grant = Some(vec![1; 16]);
        let permit = Permit {
            grant: Grant {
                grant: grant.clone(),
                project: Some(4),
                rights: vec![Right::Execute as i32],
                expires_ms: Some(u64::MAX),
                generation: Some(2),
                byte_quota: Some(0),
                ..Default::default()
            },
            lease: Lease {
                grant: grant.clone(),
                lease: Some(12),
                epoch: Some(3),
                expires_ms: Some(u64::MAX),
                node: Some(7),
            },
            project: 4,
            generation: 2,
            settings: settings.clone(),
        };
        let limits = [
            (Meter::WallNanoseconds, 5_000_000_000),
            (Meter::Processes, 2),
            (Meter::MemoryBytes, 128 << 20),
            (Meter::DiskBytes, 1024),
            (Meter::OutputBytes, 4096),
        ]
        .into_iter()
        .map(|(m, v)| Charge {
            meter: Some(m as i32),
            amount: Some(v),
        })
        .collect();
        JobManifest {
            program: program.clone(),
            root: root.clone(),
            permit,
            inputs: vec![],
            calls: vec![],
            assignment: Assignment {
                attempt: Some(attempt),
                epoch: Some(3),
                lease: Some(12),
                grant,
                program: Some(pin.to_vec()),
                limits,
                settings,
                deadline_ms: Some(u64::MAX),
                ..Default::default()
            },
        }
    };
    let placement = || {
        place(PlacementRequest {
            tier: Tier::Process,
            origin: Origin::Owned(pin),
            needs: vec![],
        })
        .unwrap()
    };
    let mut bad = job(0, "finish");
    bad.assignment.program = Some(vec![0; 32]);
    assert!(launch(bad, placement(), 12).is_err());
    let r = run(job(0, "finish"), placement(), 12).unwrap();
    assert!(r.output.accepted(0), "{r:?}");
    for i in 1..=1000 {
        let handle = launch(job(i, "sleep"), placement(), 12).unwrap();
        let until = Instant::now() + Duration::from_secs(4);
        while !handle.work_dir().join("ready").is_file() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1))
        }
        assert!(handle.work_dir().join("ready").is_file());
        let r = handle
            .stop(Instant::now() + Duration::from_secs(4))
            .unwrap();
        assert_eq!(r.facts.tree.certainty(), Certainty::Confirmed, "{i} {r:?}");
        assert_eq!(r.facts.mount.certainty(), Certainty::Confirmed);
        assert!(r.stop_sent && !r.output.accepted(i), "{i}: {r:?}");
        assert_eq!(r.usage.processes, 2, "{i}: {r:?}");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }
    fs::remove_dir(root).unwrap();
    println!(
        "1000 forced stops with children, two empty scans each, no mounts created, no remaining directories"
    );
}
#[cfg(not(target_os = "macos"))]
fn main() {
    println!("Device test unavailable on this host")
}
