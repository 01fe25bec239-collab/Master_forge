#![forbid(unsafe_code)]
#![cfg(target_os = "macos")]
use mf_platform::supervisor::*;
use mf_types::ObjectType;
use mf_wire::{Codec, Message, record::*};
use std::{
    env, fs,
    io::Write,
    thread,
    time::{Duration, Instant},
};

fn child(mode: &str) {
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS]).unwrap();
    let mut input = std::io::stdin().lock();
    let frame = codec.receive(&mut input).unwrap().unwrap();
    assert!(matches!(frame.body, Message::Assignment(_)));
    fs::write("ready", b"1").unwrap();
    match mode {
        "output" => std::io::stdout().write_all(&[1; 8192]).unwrap(),
        "disk" => fs::write("data", [1; 2048]).unwrap(),
        "stop" => {
            let call = codec.receive(&mut input).unwrap().unwrap();
            assert!(
                matches!(call.body,Message::Call(c) if c.kind()==CallKind::Stop && c.sequence()==1)
            );
            thread::sleep(Duration::from_millis(15));
            fs::write("last", [1; 2048]).unwrap();
            codec
                .send(
                    &mut std::io::stdout(),
                    mf_wire::Frame {
                        request: frame.request,
                        body: Message::Final(Final {
                            attempt: Some(1),
                            sequence: Some(1),
                            outcome: Some(Outcome::Stopped as i32),
                            reason: Some("stopped".into()),
                            outputs: vec![],
                        }),
                    },
                )
                .unwrap();
            std::process::exit(0);
        }
        _ => {}
    }
    thread::sleep(Duration::from_secs(8));
}
#[test]
fn live_job_controls() {
    if let Ok(mode) = env::var("MF_JOB_TEST") {
        return child(&mode);
    }
    let program = env::current_exe().unwrap();
    let pin = *ObjectType::BLOB
        .id_of(&fs::read(&program).unwrap())
        .as_bytes();
    let root = program
        .parent()
        .unwrap()
        .join(format!("jobs-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let job = |attempt, mode: &str| {
        let settings = vec![Setting {
            name: Some("MF_JOB_TEST".into()),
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
            (Meter::Processes, 1),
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

    let mut invalid = job(1, "wall");
    let wrong = [0; 32];
    invalid.assignment.program = Some(wrong.to_vec());
    let wrong_placement = place(PlacementRequest {
        tier: Tier::Process,
        origin: Origin::Owned(wrong),
        needs: vec![],
    })
    .unwrap();
    assert_eq!(
        launch(invalid, wrong_placement, 12).err().unwrap().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let mut invalid = job(1, "wall");
    invalid
        .assignment
        .limits
        .iter_mut()
        .find(|c| c.meter() == Meter::MemoryBytes)
        .unwrap()
        .amount = Some(u64::MAX);
    assert!(Limits::from_assignment(&invalid.assignment).is_err());
    for (mode, meter) in [
        ("disk", Meter::DiskBytes),
        ("output", Meter::OutputBytes),
        ("wall", Meter::WallNanoseconds),
    ] {
        let mut j = job(1, mode);
        if mode == "wall" {
            j.assignment
                .limits
                .iter_mut()
                .find(|c| c.meter() == meter)
                .unwrap()
                .amount = Some(150_000_000)
        }
        let r = run(j, placement(), 12).unwrap();
        assert_eq!(r.limit, Some(meter), "{r:?}");
        assert_eq!(r.facts.tree.certainty(), Certainty::Confirmed);
        assert!(!r.output.accepted(1));
        assert!(r.output.raw().len() <= 4096);
    }
    let h = launch(job(1, "stop"), placement(), 12).unwrap();
    let until = Instant::now() + Duration::from_secs(4);
    while !h.work_dir().join("ready").exists() && Instant::now() < until {
        thread::sleep(Duration::from_millis(2))
    }
    let r = h.stop(until).unwrap();
    assert!(r.stop_sent);
    assert!(r.output.raw().windows(7).any(|w| w == b"stopped"), "{r:?}");
    assert_eq!(r.reason, Some("Stop requested"));
    assert_eq!(r.limit, Some(Meter::DiskBytes));
    assert!(r.usage.disk > 2048);
    assert!(r.usage.wall >= 15_000_000);
    fs::remove_dir(root).unwrap();
}
