#![forbid(unsafe_code)]
use mf_platform::supervisor::{Facts, Output};
use mf_types::RequestId;
use mf_wire::{
    Codec, Frame, Message,
    record::{Certainty, Fact, Final, Outcome},
};
fn recorded(name: &str) -> Fact {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas/recorded")
        .join(format!("{name}.bin"));
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL).unwrap();
    let Message::Fact(f) = codec
        .receive(&mut std::fs::File::open(path).unwrap())
        .unwrap()
        .unwrap()
        .body
    else {
        panic!()
    };
    f
}
#[test]
fn separate_facts() {
    // JOIN: observations from the other owners arrive independently.
    let mut facts = Facts::new(41, 3, 0);
    facts.record(recorded("tree-gone")).unwrap();
    assert_eq!(facts.tree.certainty(), Certainty::Confirmed);
    assert_eq!(facts.device.certainty(), Certainty::Unknown);
    let mut working = recorded("device-quiet");
    working.certainty = Some(Certainty::NotConfirmed as i32);
    let mut busy = facts.clone();
    busy.record(working).unwrap();
    busy.record(recorded("bill-final")).unwrap();
    assert_eq!(busy.device.certainty(), Certainty::NotConfirmed);
    assert_eq!(busy.bill.certainty(), Certainty::Confirmed);
    let mut late = facts.clone();
    late.record(recorded("device-quiet")).unwrap();
    assert_eq!(late.bill.certainty(), Certainty::Unknown);
    assert_ne!(late, busy);
    assert_ne!(late, facts);
    assert_ne!(busy, facts);
    assert!(facts.record(recorded("tree-not-confirmed")).is_err());
    assert_ne!(facts.tree.certainty(), Certainty::Confirmed);
    assert!(facts.record(recorded("capture-ready")).is_err());
}
#[test]
fn stopped_output_stays_untrusted() {
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL).unwrap();
    let mut bytes = vec![];
    codec
        .send(
            &mut bytes,
            Frame {
                request: RequestId::from_raw(1),
                body: Message::Final(Final {
                    attempt: Some(41),
                    sequence: Some(1),
                    outcome: Some(Outcome::Complete as i32),
                    ..Default::default()
                }),
            },
        )
        .unwrap();
    let mut o = Output::default();
    assert!(!o.accepted(41));
    o.append(&bytes);
    assert!(o.accepted(41));
    assert!(!o.accepted(42));
    o.fence();
    o.append(&bytes);
    assert!(!o.accepted(41));
    assert_eq!(o.raw().len(), 2 * bytes.len());
    let mut after = Output::default();
    after.fence();
    after.append(&bytes);
    assert!(!after.accepted(41));
    assert_eq!(after.raw(), bytes);
    let mut twice = Output::default();
    twice.append(o.raw());
    assert!(!twice.accepted(41));
}
#[test]
fn missing_run_capture() {
    use mf_wire::record::{Call, CallKind};
    let mut out = Output::default();
    let mut bytes = vec![];
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL).unwrap();
    codec
        .send(
            &mut bytes,
            Frame {
                request: RequestId::from_raw(1),
                body: Message::Final(Final {
                    attempt: Some(41),
                    sequence: Some(1),
                    outcome: Some(Outcome::Complete as i32),
                    ..Default::default()
                }),
            },
        )
        .unwrap();
    out.append(&bytes);
    let calls = [
        Call {
            attempt: Some(41),
            sequence: Some(1),
            kind: Some(CallKind::Load as i32),
            artifact: Some(vec![1; 32]),
            ..Default::default()
        },
        Call {
            attempt: Some(41),
            sequence: Some(2),
            kind: Some(CallKind::Run as i32),
            seed: Some(0),
            repeats: Some(1),
            ..Default::default()
        },
    ];
    assert!(!out.matches_calls(41, &calls));
}

#[test]
fn exact_replies() {
    use mf_wire::record::{Call, CallKind, Capture, ElementType, Heartbeat, Value};
    let calls = [
        Call {
            attempt: Some(41),
            sequence: Some(1),
            kind: Some(CallKind::Load as i32),
            artifact: Some(vec![1; 32]),
            ..Default::default()
        },
        Call {
            attempt: Some(41),
            sequence: Some(2),
            kind: Some(CallKind::Run as i32),
            seed: Some(0),
            repeats: Some(1),
            ..Default::default()
        },
        Call {
            attempt: Some(41),
            sequence: Some(3),
            kind: Some(CallKind::Report as i32),
            ..Default::default()
        },
    ];
    let value = |n: &str| Value {
        name: Some(n.into()),
        element: Some(ElementType::U8 as i32),
        shape: vec![],
        words: Some(vec![1]),
    };
    let check = |output: &str, state: &str, refusal: &str, before: usize, after: usize| {
        let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL).unwrap();
        let mut bytes = vec![];
        let mut seq = 1;
        let mut send = |body| {
            codec
                .send(
                    &mut bytes,
                    Frame {
                        request: RequestId::from_raw(1),
                        body,
                    },
                )
                .unwrap()
        };
        for i in 0..=before + after {
            if i == before {
                send(Message::Capture(Capture {
                    attempt: Some(41),
                    sequence: Some(seq),
                    design: Some(vec![1; 32]),
                    case: Some(0),
                    repeat: Some(0),
                    seed: Some(0),
                    nonfinite: Some(0),
                    outputs: if output.is_empty() {
                        vec![]
                    } else {
                        vec![value(output)]
                    },
                    state: if state.is_empty() {
                        vec![]
                    } else {
                        vec![value(state)]
                    },
                    refusal: (!refusal.is_empty()).then(|| refusal.into()),
                }));
            } else {
                send(Message::Heartbeat(Heartbeat {
                    attempt: Some(41),
                    sequence: Some(seq),
                    used: vec![],
                    report: None,
                }))
            }
            seq += 1;
        }
        send(Message::Final(Final {
            attempt: Some(41),
            sequence: Some(seq),
            outcome: Some(Outcome::Complete as i32),
            ..Default::default()
        }));
        let mut out = Output::default();
        out.append(&bytes);
        out.matches_calls(41, &calls)
    };
    assert!(check("out.0", "state.h", "", 0, 1));
    assert!(check("", "", "OperationError", 0, 1));
    for reason in [
        "WrongArithmetic",
        "NotLoaded",
        "AlreadyLoaded",
        "ZeroRepeats",
    ] {
        assert!(!check("", "", reason, 0, 1));
    }
    for n in ["bogus", "out.9", "out.00"] {
        assert!(!check(n, "", "", 0, 1))
    }
    for n in ["state.", "out.0", "x"] {
        assert!(!check("out.0", n, "", 0, 1))
    }
    assert!(!check("out.0", "", "", 1, 0));
    assert!(!check("out.0", "", "", 0, 5));
}

#[test]
fn refused_repeat_then_success() {
    use mf_wire::record::{Call, CallKind, Capture};
    let calls = [
        Call {
            attempt: Some(41),
            sequence: Some(1),
            kind: Some(CallKind::Load as i32),
            artifact: Some(vec![1; 32]),
            ..Default::default()
        },
        Call {
            attempt: Some(41),
            sequence: Some(2),
            kind: Some(CallKind::Run as i32),
            seed: Some(9),
            repeats: Some(2),
            ..Default::default()
        },
    ];
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS]).unwrap();
    let mut bytes = vec![];
    let mut send = |body| {
        codec
            .send(
                &mut bytes,
                Frame {
                    request: RequestId::from_raw(41),
                    body,
                },
            )
            .unwrap()
    };
    for repeat in 0..2 {
        send(Message::Capture(Capture {
            attempt: Some(41),
            sequence: Some(u64::from(repeat) + 1),
            design: calls[0].artifact.clone(),
            case: Some(0),
            repeat: Some(repeat),
            seed: Some(9),
            nonfinite: Some(0),
            refusal: (repeat == 0).then(|| "OutputTooLarge".into()),
            ..Default::default()
        }));
    }
    send(Message::Final(Final {
        attempt: Some(41),
        sequence: Some(3),
        outcome: Some(Outcome::Complete as i32),
        ..Default::default()
    }));
    let mut out = Output::default();
    out.append(&bytes);
    assert!(out.matches_calls(41, &calls));
}

/// Two runs with two repeats each. The second one has nonfinite values.
#[test]
fn a_report_must_repeat_the_captures_of_its_case() {
    use mf_wire::record::{Call, CallKind, Capture, ExecReport, Heartbeat};
    let whole = ExecReport {
        case: Some(1),
        repeats: Some(2),
        nonfinite: Some(5),
        wall_ns: Some(100),
        median_half_ns: Some(80),
        p95_ns: Some(50),
        ..Default::default()
    };
    // One heartbeat after both runs, or before them, with a second one behind.
    let check = |early: bool, refused: bool, reports: [Option<&ExecReport>; 2]| {
        let mut kinds = vec![CallKind::Load, CallKind::Run, CallKind::Run];
        kinds.insert(if early { 1 } else { 3 }, CallKind::Report);
        kinds.push(CallKind::Report);
        let mut calls = vec![];
        let mut bytes = vec![];
        let (mut seq, mut case, mut beat) = (0, 0, reports.into_iter());
        let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL).unwrap();
        let send = |bytes: &mut Vec<u8>, body| {
            let request = RequestId::from_raw(1);
            codec.send(bytes, Frame { request, body }).unwrap()
        };
        let mut next = || {
            seq += 1;
            Some(seq)
        };
        for (i, &kind) in kinds.iter().enumerate() {
            let run = kind == CallKind::Run;
            calls.push(Call {
                attempt: Some(41),
                sequence: Some(i as u64 + 1),
                kind: Some(kind as i32),
                artifact: (kind == CallKind::Load).then(|| vec![1; 32]),
                seed: run.then_some(9),
                repeats: run.then_some(2),
                ..Default::default()
            });
            if run {
                for repeat in 0..2 {
                    let refused = refused && case == 1 && repeat == 0;
                    let capture = Capture {
                        attempt: Some(41),
                        sequence: next(),
                        design: Some(vec![1; 32]),
                        case: Some(case),
                        repeat: Some(repeat),
                        seed: Some(9),
                        nonfinite: Some(case * (2 + u64::from(repeat))),
                        refusal: refused.then(|| "OperationError".into()),
                        ..Default::default()
                    };
                    send(&mut bytes, Message::Capture(capture));
                }
                case += 1;
            } else if kind == CallKind::Report {
                let heartbeat = Heartbeat {
                    attempt: Some(41),
                    sequence: next(),
                    used: vec![],
                    report: beat.next().unwrap().cloned(),
                };
                send(&mut bytes, Message::Heartbeat(heartbeat));
            }
        }
        let end = Final {
            attempt: Some(41),
            sequence: next(),
            outcome: Some(Outcome::Complete as i32),
            ..Default::default()
        };
        send(&mut bytes, Message::Final(end));
        let mut out = Output::default();
        out.append(&bytes);
        let good = out.matches_calls(41, &calls);
        assert_eq!(good, out.accepted(41));
        good
    };
    assert!(check(false, false, [None, None]));
    assert!(check(false, false, [Some(&whole), None]));
    assert!(check(false, false, [None, Some(&whole)]));
    assert!(check(true, false, [None, Some(&whole)]));
    // Told twice, or told before any run.
    assert!(!check(false, false, [Some(&whole), Some(&whole)]));
    assert!(!check(true, false, [Some(&whole), None]));
    for change in [
        (|r| r.case = Some(2)) as fn(&mut ExecReport),
        // An earlier case, with its own right sum.
        |r| (r.case, r.nonfinite) = (Some(0), Some(0)),
        |r| r.nonfinite = Some(4),
        |r| r.nonfinite = Some(0),
        |r| r.repeats = Some(1),
        |r| r.repeats = Some(3),
        // No repeat was refused, so the times cannot be missing.
        |r| (r.median_half_ns, r.p95_ns) = (None, None),
    ] {
        let mut bad = whole.clone();
        change(&mut bad);
        assert!(!check(false, false, [Some(&bad), None]), "{bad:?}");
    }
    // With a refused repeat no time speaks for all of them.
    let untimed = ExecReport {
        median_half_ns: None,
        p95_ns: None,
        ..whole.clone()
    };
    assert!(check(false, true, [Some(&untimed), None]));
    assert!(!check(false, true, [Some(&whole), None]));
}
