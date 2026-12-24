//! The records of the writer, the job supervisor, the checks and the designs.
use mf_types::{Reason, RequestId};
use mf_wire::record::*;
use mf_wire::*;

fn codec() -> Codec {
    Codec::new(MAX_BYTES, MAX_DEPTH, ALL).unwrap()
}
fn frame(body: Message) -> Frame {
    Frame {
        request: RequestId::from_raw(7),
        body,
    }
}
fn id(n: u8) -> Option<Vec<u8>> {
    Some(vec![n; 16])
}
fn digest(n: u8) -> Option<Vec<u8>> {
    Some(vec![n; 32])
}
fn text(s: &str) -> Option<String> {
    Some(s.into())
}
fn charge(meter: Meter, amount: u64) -> Charge {
    Charge {
        meter: Some(meter as i32),
        amount: Some(amount),
    }
}
fn object(name: &str, n: u8) -> NamedObject {
    NamedObject {
        name: text(name),
        object: digest(n),
        length: Some(5),
    }
}
fn value(name: &str) -> Value {
    Value {
        name: text(name),
        element: Some(ElementType::F32 as i32),
        shape: vec![2],
        words: Some(
            [1.5f32, -0.0]
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect(),
        ),
    }
}
fn fact(kind: FactKind, certainty: Certainty) -> Fact {
    Fact {
        attempt: Some(41),
        epoch: Some(3),
        sequence: Some(1),
        kind: Some(kind as i32),
        certainty: Some(certainty as i32),
        at_ms: Some(120_000),
        used: vec![],
        object: None,
    }
}
fn assignment() -> Assignment {
    Assignment {
        attempt: Some(41),
        epoch: Some(3),
        lease: Some(12),
        grant: id(1),
        program: digest(2),
        inputs: vec![object("design", 3)],
        limits: vec![
            charge(Meter::WallNanoseconds, 9),
            charge(Meter::MemoryBytes, 4096),
        ],
        needs: vec![Control::TreeStop as i32, Control::WallTime as i32],
        settings: vec![Setting {
            name: text("mode"),
            value: text("exact"),
        }],
        deadline_ms: Some(130_000),
    }
}
fn call(kind: CallKind) -> Call {
    Call {
        attempt: Some(41),
        sequence: Some(1),
        kind: Some(kind as i32),
        artifact: None,
        inputs: vec![],
        seed: None,
        repeats: None,
    }
}
fn capture() -> Capture {
    Capture {
        attempt: Some(41),
        sequence: Some(2),
        design: digest(3),
        case: Some(0),
        repeat: Some(0),
        seed: Some(5),
        outputs: vec![value("y")],
        state: vec![value("h")],
        nonfinite: Some(0),
        refusal: None,
    }
}
/// Every field of a report. The median of two repeats ends in a half.
fn measured() -> ExecReport {
    ExecReport {
        case: Some(0),
        repeats: Some(2),
        nonfinite: Some(0),
        wall_ns: Some(1_000),
        median_half_ns: Some(901),
        p95_ns: Some(500),
        peak_rss: Some(2 << 20),
        peak_footprint: Some(1 << 20),
        device: text("cpu"),
        backend_version: text("reference 1"),
    }
}
fn finished() -> Final {
    Final {
        attempt: Some(41),
        sequence: Some(9),
        outcome: Some(Outcome::Complete as i32),
        outputs: vec![object("capture", 4)],
        reason: None,
    }
}
fn reservation(answer: Admission) -> Reservation {
    Reservation {
        lease: Some(12),
        operation: Some(6),
        attempt: Some(1),
        upper: vec![charge(Meter::Money, 4)],
        answer: Some(answer as i32),
        reason: None,
    }
}
fn obligation(state: CheckState) -> Obligation {
    Obligation {
        key: digest(5),
        subject: digest(3),
        class: Some(CheckClass::Causality as i32),
        route: Some(Route::Unresolved as i32),
        needs: vec![vec![6; 32]],
        state: Some(state as i32),
        conditions: vec![],
        reason: None,
    }
}
fn node(operation: &str, operands: &[u32]) -> Node {
    Node {
        operation: text(operation),
        version: Some(1),
        r#type: Some(0),
        setting: Some(0),
        operands: operands.to_vec(),
        ..Default::default()
    }
}
fn proposal() -> Proposal {
    Proposal {
        dimensions: vec![Dimension {
            kind: Some(DimensionKind::Literal as i32),
            number: Some(4),
            ..Default::default()
        }],
        types: vec![ValueType {
            kind: Some(ValueKind::Tensor as i32),
            element: Some(ElementType::F32 as i32),
            dimensions: vec![0],
            ..Default::default()
        }],
        nodes: vec![node("input", &[]), node("square", &[0])],
        regions: vec![Region {
            parameters: vec![0],
            results: vec![1],
        }],
        root: Some(0),
        learning: Some(Learning {
            model: Some(0),
            objective: Some(0),
            signals: vec![Signal {
                kind: Some(SignalKind::Gradient as i32),
                node: Some(1),
                port: Some(0),
                r#type: Some(0),
            }],
            parts: vec![Part {
                slot: Some(0),
                instance: Some(0),
                group: Some(PartGroup::Gradient as i32),
            }],
            contexts: vec![],
            updates: vec![Update {
                rule: Some(0),
                signals: vec![0],
                writes: vec![0],
                contexts: vec![],
                after: None,
            }],
        }),
        origins: vec![origin()],
        ..Default::default()
    }
}
fn origin() -> LibraryOrigin {
    LibraryOrigin {
        name: text("affine"),
        version: Some(1),
        reference: digest(9),
        licence: text("MIT"),
    }
}

fn samples() -> Vec<(&'static str, u32, Message)> {
    let load = Call {
        artifact: digest(3),
        ..call(CallKind::Load)
    };
    vec![
        (
            "Grant",
            LEDGER,
            Message::Grant(Grant {
                grant: id(1),
                parent: None,
                project: Some(4),
                rights: vec![Right::Read as i32, Right::Execute as i32],
                objects: vec![vec![3; 32]],
                expires_ms: Some(130_000),
                generation: Some(2),
                byte_quota: Some(1 << 20),
            }),
        ),
        (
            "Lease",
            LEDGER,
            Message::Lease(Lease {
                lease: Some(12),
                node: Some(2),
                epoch: Some(3),
                grant: id(1),
                expires_ms: Some(130_000),
            }),
        ),
        (
            "Reservation",
            LEDGER,
            Message::Reservation(reservation(Admission::Admitted)),
        ),
        (
            "Pin",
            LEDGER,
            Message::Pin(Pin {
                campaign: id(8),
                content: digest(9),
                generation: Some(1),
                valid: Some(true),
            }),
        ),
        ("Assignment", JOBS, Message::Assignment(assignment())),
        ("Call", JOBS, Message::Call(load)),
        (
            "Heartbeat",
            JOBS,
            Message::Heartbeat(Heartbeat {
                attempt: Some(41),
                sequence: Some(1),
                used: vec![charge(Meter::CpuNanoseconds, 3)],
                report: Some(measured()),
            }),
        ),
        (
            "Chunk",
            JOBS,
            Message::Chunk(Chunk {
                attempt: Some(41),
                sequence: Some(1),
                name: text("capture"),
                offset: Some(0),
                data: Some(vec![1, 2, 3]),
            }),
        ),
        ("Final", JOBS, Message::Final(finished())),
        ("Capture", JOBS, Message::Capture(capture())),
        (
            "Fact",
            JOBS,
            Message::Fact(fact(FactKind::TreeGone, Certainty::Confirmed)),
        ),
        (
            "Obligation",
            CHECKS,
            Message::Obligation(obligation(CheckState::Unverified)),
        ),
        (
            "Contract",
            CHECKS,
            Message::Contract(Contract {
                contract: digest(7),
                subject: digest(3),
                class: Some(CheckClass::Shape as i32),
                body: Some(vec![1]),
            }),
        ),
        (
            "Evidence",
            CHECKS,
            Message::Evidence(Evidence {
                obligation: digest(5),
                subject: digest(3),
                domain: digest(10),
                observer: digest(11),
                versions: digest(12),
                policy: digest(13),
                kind: Some(Route::Numbers as i32),
                receipt: digest(14),
            }),
        ),
        ("Proposal", DESIGNS, Message::Proposal(proposal())),
        (
            "ProposalAnswer",
            DESIGNS,
            Message::ProposalAnswer(ProposalAnswer {
                test_form: digest(15),
                test_root: digest(16),
                note: None,
            }),
        ),
    ]
}

/// The fields of one message level: number, then the whole bytes.
fn fields(mut raw: &[u8]) -> Vec<(u64, Vec<u8>)> {
    fn var(raw: &mut &[u8]) -> u64 {
        let mut n = 0;
        for shift in (0..).step_by(7) {
            let byte = raw[0];
            *raw = &raw[1..];
            n |= u64::from(byte & 127) << shift;
            if byte < 128 {
                break;
            }
        }
        n
    }
    let mut found = vec![];
    while !raw.is_empty() {
        let start = raw;
        let key = var(&mut raw);
        if key & 7 == 2 {
            let n = var(&mut raw) as usize;
            raw = &raw[n..];
        } else {
            var(&mut raw);
        }
        found.push((key >> 3, start[..start.len() - raw.len()].to_vec()));
    }
    found
}
fn join(parts: &[(u64, Vec<u8>)]) -> Vec<u8> {
    parts.iter().flat_map(|(_, b)| b.clone()).collect()
}
/// The same frame with other bytes in its body.
fn with_body(frame: &[u8], change: impl Fn(Vec<(u64, Vec<u8>)>) -> Vec<u8>) -> Vec<u8> {
    let mut parts = fields(frame);
    let (_, last) = parts.pop().unwrap();
    let mut head = last.clone();
    let mut skip = 0;
    for _ in 0..2 {
        while head[skip] > 127 {
            skip += 1
        }
        skip += 1;
    }
    let key = last.iter().take_while(|&&b| b > 127).count() + 1;
    let body = change(fields(&head.split_off(skip)));
    let mut out = join(&parts);
    out.extend(&last[..key]);
    let mut n = body.len();
    while n > 127 {
        out.push((n & 127) as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
    out.extend(body);
    out
}

#[test]
fn every_record_round_trips_and_needs_its_feature() {
    for (name, feature, body) in samples() {
        let sent = frame(body);
        let bytes = codec().encode(sent.clone()).unwrap();
        assert_eq!(codec().decode(&bytes).unwrap(), sent, "{name}");
        let others: Vec<u32> = ALL.iter().copied().filter(|&n| n != feature).collect();
        let without = Codec::new(MAX_BYTES, MAX_DEPTH, &others).unwrap();
        assert_eq!(without.encode(sent), Err(Reason::Required), "{name}");
        assert_eq!(without.decode(&bytes), Err(Reason::Required), "{name}");
        for n in 0..bytes.len() {
            assert!(codec().decode(&bytes[..n]).is_err(), "{name} cut at {n}");
        }
    }
}

#[test]
fn each_missing_or_repeated_field_is_refused() {
    // Lists and the fields that may be missing in these samples.
    let free = |name: &str, tag: u64| {
        matches!(
            (name, tag),
            ("Grant", 4 | 5)
                | ("Reservation", 4)
                | ("Assignment", 6..=9)
                | ("Heartbeat", 3 | 4)
                | ("Final", 4)
                | ("Capture", 7 | 8)
                | ("Obligation", 5)
                | ("Proposal", 1..=6 | 8 | 9)
        )
    };
    for (name, _, body) in samples() {
        let bytes = codec().encode(frame(body)).unwrap();
        let mut seen = vec![];
        with_body(&bytes, |parts| {
            assert!(!parts.is_empty());
            vec![]
        });
        let tags = std::cell::RefCell::new(vec![]);
        assert_eq!(
            with_body(&bytes, |parts| {
                *tags.borrow_mut() = parts.iter().map(|(t, _)| *t).collect();
                join(&parts)
            }),
            bytes
        );
        for tag in tags.into_inner() {
            if seen.contains(&tag) {
                continue;
            }
            seen.push(tag);
            let without = with_body(&bytes, |parts| {
                join(
                    &parts
                        .into_iter()
                        .filter(|(t, _)| *t != tag)
                        .collect::<Vec<_>>(),
                )
            });
            let twice = with_body(&bytes, |parts| {
                let again: Vec<_> = parts.iter().filter(|(t, _)| *t == tag).cloned().collect();
                [join(&parts), join(&again)].concat()
            });
            if free(name, tag) {
                assert!(codec().decode(&without).is_ok(), "{name} without {tag}");
            } else {
                assert_eq!(
                    codec().decode(&without),
                    Err(Reason::Missing),
                    "{name} without {tag}"
                );
                assert_eq!(
                    codec().decode(&twice),
                    Err(Reason::Duplicate),
                    "{name} with two of {tag}"
                );
            }
        }
    }
}

fn refuse(body: Message, why: Reason) {
    assert_eq!(codec().encode(frame(body.clone())), Err(why), "{body:?}");
}

#[test]
fn unknown_values_and_wrong_lengths_are_refused() {
    for kind in [0, 7, -1] {
        let bad = Fact {
            kind: Some(kind),
            ..fact(FactKind::TreeGone, Certainty::Confirmed)
        };
        assert!(codec().encode(frame(Message::Fact(bad))).is_err());
    }
    for right in [0, 10] {
        let Message::Grant(mut g) = samples().remove(0).2 else {
            unreachable!()
        };
        g.rights = vec![right];
        refuse(Message::Grant(g.clone()), Reason::UnknownEnum);
        g.rights = vec![1, 1];
        refuse(Message::Grant(g.clone()), Reason::Duplicate);
        g.rights = vec![];
        g.grant = Some(vec![0; 15]);
        refuse(Message::Grant(g.clone()), Reason::Malformed);
        g.grant = id(1);
        g.objects = vec![vec![0; 31]];
        refuse(Message::Grant(g), Reason::Digest);
    }
    let long = Setting {
        name: text("x"),
        value: Some("a".repeat(MAX_TEXT + 1)),
    };
    refuse(
        Message::Assignment(Assignment {
            settings: vec![long],
            ..assignment()
        }),
        Reason::Size,
    );
    refuse(
        Message::Chunk(Chunk {
            attempt: Some(1),
            sequence: Some(1),
            name: text("x"),
            offset: Some(0),
            data: Some(vec![0; MAX_PART_BYTES + 1]),
        }),
        Reason::Size,
    );
}

#[test]
fn names_and_meters_are_unique() {
    let twice = Assignment {
        inputs: vec![object("a", 1), object("a", 2)],
        ..assignment()
    };
    refuse(Message::Assignment(twice), Reason::Duplicate);
    let empty = Assignment {
        inputs: vec![object("", 1)],
        ..assignment()
    };
    refuse(Message::Assignment(empty), Reason::Missing);
    let meters = Assignment {
        limits: vec![charge(Meter::Money, 1), charge(Meter::Money, 2)],
        ..assignment()
    };
    refuse(Message::Assignment(meters), Reason::Duplicate);
    let needs = Assignment {
        needs: vec![1, 1],
        ..assignment()
    };
    refuse(Message::Assignment(needs), Reason::Duplicate);
}

#[test]
fn fields_stand_only_where_they_belong() {
    let mut r = reservation(Admission::Pending);
    refuse(Message::Reservation(r.clone()), Reason::Missing);
    r.answer = Some(Admission::Duplicate as i32);
    r.reason = text("outstanding");
    refuse(Message::Reservation(r), Reason::Surplus);

    refuse(Message::Call(call(CallKind::Load)), Reason::Missing);
    refuse(Message::Call(call(CallKind::Run)), Reason::Missing);
    let stop = Call {
        seed: Some(1),
        ..call(CallKind::Stop)
    };
    refuse(Message::Call(stop), Reason::Surplus);
    let report = Call {
        inputs: vec![value("x")],
        ..call(CallKind::Report)
    };
    refuse(Message::Call(report), Reason::Surplus);

    let mut f = finished();
    f.outcome = Some(Outcome::Failed as i32);
    refuse(Message::Final(f), Reason::Missing);

    let mut c = capture();
    c.refusal = text("Unsupported(sample)");
    refuse(Message::Capture(c), Reason::Surplus);

    // A final bill and a capture exist only when they are confirmed.
    refuse(
        Message::Fact(fact(FactKind::BillFinal, Certainty::Confirmed)),
        Reason::Missing,
    );
    refuse(
        Message::Fact(fact(FactKind::CaptureReady, Certainty::Confirmed)),
        Reason::Missing,
    );
    let mut early = fact(FactKind::BillFinal, Certainty::Unknown);
    early.used = vec![charge(Meter::Money, 1)];
    refuse(Message::Fact(early), Reason::Surplus);

    refuse(
        Message::Obligation(obligation(CheckState::ConditionallyProven)),
        Reason::Missing,
    );
    refuse(
        Message::Obligation(obligation(CheckState::Inconclusive)),
        Reason::Missing,
    );
    let mut o = obligation(CheckState::Proven);
    o.conditions = vec!["native_eval".into()];
    refuse(Message::Obligation(o), Reason::Surplus);

    refuse(
        Message::ProposalAnswer(ProposalAnswer {
            test_form: digest(1),
            test_root: None,
            note: None,
        }),
        Reason::Missing,
    );
}

fn heartbeat(report: ExecReport) -> Message {
    Message::Heartbeat(Heartbeat {
        attempt: Some(41),
        sequence: Some(1),
        used: vec![],
        report: Some(report),
    })
}

#[test]
fn a_report_is_whole_and_never_holds_an_empty_value() {
    let sent = |change: fn(&mut ExecReport)| {
        let mut r = measured();
        change(&mut r);
        heartbeat(r)
    };
    // What was not measured is missing. A measured zero stays a zero.
    let least = ExecReport {
        case: Some(3),
        repeats: Some(1),
        nonfinite: Some(0),
        wall_ns: Some(0),
        ..Default::default()
    };
    for message in [
        heartbeat(least),
        sent(|r| (r.median_half_ns, r.p95_ns) = (Some(0), Some(0))),
        sent(|r| r.p95_ns = r.wall_ns),
        sent(|r| r.median_half_ns = Some(1_000)),
    ] {
        let whole = frame(message);
        let bytes = codec().encode(whole.clone()).unwrap();
        assert_eq!(codec().decode(&bytes).unwrap(), whole);
    }
    for change in [
        (|r| *r = ExecReport::default()) as fn(&mut ExecReport),
        |r| r.case = None,
        |r| r.repeats = None,
        |r| r.repeats = Some(0),
        |r| r.nonfinite = None,
        |r| r.wall_ns = None,
        |r| r.median_half_ns = None,
        |r| r.p95_ns = None,
        |r| r.device = None,
        |r| r.backend_version = None,
        |r| r.peak_rss = Some(0),
        |r| r.peak_footprint = Some(0),
        |r| r.device = text(" "),
        |r| r.backend_version = text(""),
    ] {
        refuse(sent(change), Reason::Missing);
    }
    refuse(sent(|r| r.p95_ns = Some(1_001)), Reason::Malformed);
    refuse(sent(|r| r.median_half_ns = Some(1_001)), Reason::Malformed);
    for long in [
        (|r| r.device = Some("a".repeat(MAX_TEXT + 1))) as fn(&mut ExecReport),
        |r| r.backend_version = Some("a".repeat(MAX_TEXT + 1)),
    ] {
        refuse(sent(long), Reason::Size);
    }
    // Each text is one line without a control character. A slash is allowed: it
    // stands in real device names.
    for bad in [
        "a\nb",
        "a\r",
        "\ta",
        "a\0",
        "\u{1b}[31m",
        "\u{7f}",
        "a\u{85}",
        "a\u{2028}b",
        "\u{2029}b",
    ] {
        let with = |device: &str, version: &str| {
            let mut r = measured();
            (r.device, r.backend_version) = (Some(device.into()), Some(version.into()));
            heartbeat(r)
        };
        refuse(with(bad, "1"), Reason::Malformed);
        refuse(with("cpu", bad), Reason::Malformed);
    }
    let slash = frame(sent(|r| r.device = Some("GeForce/PCIe/SSE2 é".into())));
    assert_eq!(
        codec()
            .decode(&codec().encode(slash.clone()).unwrap())
            .unwrap(),
        slash
    );
}

/// An older reader knows no field 4 of a heartbeat. It skips the field and
/// reads the rest, as this one does with a field that it does not know.
#[test]
fn a_reader_skips_a_heartbeat_field_it_does_not_know() {
    let bytes = codec().encode(frame(heartbeat(measured()))).unwrap();
    let later = with_body(&bytes, |mut parts| {
        let (tag, field) = parts.last_mut().unwrap();
        assert_eq!((*tag, field[0]), (4, 4 << 3 | 2));
        field[0] = 15 << 3 | 2;
        join(&parts)
    });
    let Message::Heartbeat(h) = codec().decode(&later).unwrap().body else {
        panic!("another record");
    };
    assert_eq!((h.attempt(), h.sequence(), h.report), (41, 1, None));
}

#[test]
fn a_slot_declares_its_class_and_a_whole_writing_axis() {
    let send = |change: fn(&mut Role)| {
        let mut p = proposal();
        let mut role = Role {
            kind: Some(RoleKind::Mechanism as i32),
            name: text("memory"),
            class: Some(FlowClass::ScanState as i32),
            ..Default::default()
        };
        change(&mut role);
        p.nodes[1].role = Some(role);
        Message::Proposal(p)
    };
    let written = |r: &mut Role| {
        r.writing_port = Some(1);
        r.writing_axis = Some(0);
        r.writing = Some(Direction::Backward as i32);
    };
    for message in [send(|_| ()), send(written)] {
        let whole = frame(message);
        let bytes = codec().encode(whole.clone()).unwrap();
        assert_eq!(codec().decode(&bytes).unwrap(), whole);
    }
    refuse(send(|r| r.class = None), Reason::Missing);
    refuse(
        send(|r| r.writing = Some(Direction::Forward as i32)),
        Reason::Missing,
    );
    refuse(send(|r| r.writing_axis = Some(0)), Reason::Surplus);
    refuse(
        send(|r| r.kind = Some(RoleKind::Buffer as i32)),
        Reason::Surplus,
    );
}

#[test]
fn origins_are_complete_and_named_once() {
    for (change, reason) in [
        (
            (|o| o[0].licence = text(" ")) as fn(&mut Vec<LibraryOrigin>),
            Reason::Missing,
        ),
        (|o| o[0].name = text(""), Reason::Missing),
        (|o| o.push(origin()), Reason::Duplicate),
    ] {
        let mut p = proposal();
        change(&mut p.origins);
        refuse(Message::Proposal(p), reason);
    }
    let mut p = proposal();
    p.origins.push(LibraryOrigin {
        version: Some(2),
        ..origin()
    });
    codec().encode(frame(Message::Proposal(p))).unwrap();
}

#[test]
fn array_bytes_fit_their_shape() {
    for shape in [vec![], vec![3], vec![u32::MAX; 3], vec![0]] {
        let mut c = capture();
        c.outputs[0].shape = shape;
        refuse(Message::Capture(c), Reason::Malformed);
    }
    let mut c = capture();
    c.outputs[0] = Value {
        name: text("mask"),
        element: Some(ElementType::Bool as i32),
        shape: vec![2],
        words: Some(vec![1, 2]),
    };
    refuse(Message::Capture(c), Reason::Malformed);
}

#[test]
fn a_design_has_a_fixed_upper_size() {
    let mut p = proposal();
    p.nodes = vec![node("input", &[]); MAX_NODES];
    let full = frame(Message::Proposal(p.clone()));
    let bytes = codec().encode(full.clone()).unwrap();
    assert_eq!(codec().decode(&bytes).unwrap(), full);
    p.nodes.push(node("input", &[]));
    refuse(Message::Proposal(p), Reason::ProposalTooLarge);
}

/// Recorded answers that the parts of Master Forge use in place of each other
/// until they are joined. See `schemas/recorded/README.md`.
#[test]
fn recorded_answers_are_exactly_these() {
    let denied = |r: Reason| Message::Failure {
        code: r.code(),
        detail: r.to_string(),
    };
    let bill = Fact {
        used: vec![
            charge(Meter::WallNanoseconds, 2_000_000_000),
            charge(Meter::Money, 2),
        ],
        ..fact(FactKind::BillFinal, Certainty::Confirmed)
    };
    let ready = Fact {
        object: digest(0x44),
        ..fact(FactKind::CaptureReady, Certainty::Confirmed)
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/recorded");
    let mut expected = vec![];
    for (name, body) in [
        (
            "tree-gone",
            Message::Fact(fact(FactKind::TreeGone, Certainty::Confirmed)),
        ),
        (
            "tree-not-confirmed",
            Message::Fact(fact(FactKind::TreeGone, Certainty::NotConfirmed)),
        ),
        (
            "device-quiet",
            Message::Fact(fact(FactKind::DeviceQuiet, Certainty::Confirmed)),
        ),
        ("bill-final", Message::Fact(bill)),
        ("capture-ready", Message::Fact(ready)),
        ("permission-denied", denied(Reason::Denied)),
        ("old-generation", denied(Reason::StaleHead)),
    ] {
        let record = codec().encode(frame(body)).unwrap();
        let mut bytes = (record.len() as u32).to_le_bytes().to_vec();
        bytes.extend(record);
        let file = dir.join(format!("{name}.bin"));
        assert_eq!(std::fs::read(&file).unwrap(), bytes, "{name}");
        expected.push(format!("{name}.bin"));
    }
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".bin"))
        .collect();
    found.sort();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn a_stream_checks_the_length_first() {
    use mf_wire::StreamError;
    let codec = Codec::new(4096, 8, ALL).unwrap();
    let first = frame(Message::Fact(fact(
        FactKind::TreeGone,
        Certainty::Confirmed,
    )));
    let mut bytes = vec![];
    codec.send(&mut bytes, first.clone()).unwrap();
    let one = bytes.len();
    codec.send(&mut bytes, first.clone()).unwrap();
    let mut input = bytes.as_slice();
    assert_eq!(codec.receive(&mut input).unwrap(), Some(first.clone()));
    assert_eq!(codec.receive(&mut input).unwrap(), Some(first.clone()));
    assert_eq!(codec.receive(&mut input).unwrap(), None);
    for cut in (1..one).chain(one + 1..bytes.len()) {
        let mut input = &bytes[..cut];
        let end = std::iter::repeat_with(|| codec.receive(&mut input))
            .find(|r| !matches!(r, Ok(Some(_))))
            .unwrap();
        assert!(matches!(end, Err(StreamError::Cut)), "{cut}");
    }
    let long = 4097u32.to_le_bytes();
    assert!(matches!(
        codec.receive(&mut long.as_slice()),
        Err(StreamError::TooLong)
    ));
    // A refused record leaves the stream at the start of the next one.
    let mut bad = 1u32.to_le_bytes().to_vec();
    bad.push(0xff);
    bad.extend(&bytes[..one]);
    let mut input = bad.as_slice();
    assert!(matches!(
        codec.receive(&mut input),
        Err(StreamError::Refused(_))
    ));
    assert_eq!(codec.receive(&mut input).unwrap(), Some(first));
}
