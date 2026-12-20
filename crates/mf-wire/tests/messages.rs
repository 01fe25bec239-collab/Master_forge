use mf_types::{Amount, Bytes, Intent, ObjectId, ProjectId, Reason, RequestId, RevisionId};
use mf_wire::*;
fn codec() -> Codec {
    Codec::new(MAX_BYTES, MAX_DEPTH, ALL).unwrap()
}
fn frame(body: Message) -> Frame {
    Frame {
        request: RequestId::from_raw(1),
        body,
    }
}

#[test]
fn canonical_hello() {
    // version = 1, request = 1 (LE128), hello offering and requiring Submit.
    let bytes = [
        8, 1, 18, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 26, 6, 10, 1, 1, 18, 1, 1,
    ];
    let c = codec();
    let hello = frame(Message::Negotiate(ClientHello {
        offered: vec![1],
        required: vec![1],
    }));
    assert_eq!(c.encode(hello.clone()).unwrap(), bytes);
    assert_eq!(c.decode(&bytes).unwrap(), hello);
    for n in 0..bytes.len() {
        assert!(c.decode(&bytes[..n]).is_err());
    }
    let mut bad = bytes;
    bad[1] = 2;
    assert_eq!(c.decode(&bad), Err(Reason::Version));
    let mut bad = bytes;
    bad[27] = 99;
    assert_eq!(c.decode(&bad), Err(Reason::Required));
    let extra = |suffix: &[u8]| c.decode(&[bytes.as_slice(), suffix].concat());
    assert_eq!(extra(&[8, 1]), Err(Reason::Duplicate));
    // Tag 100 is unknown: a group is refused, a plain field is skipped.
    assert_eq!(extra(&[163, 6, 164, 6]), Err(Reason::Malformed));
    assert_eq!(extra(&[160, 6, 1]), Ok(hello));
}

fn submit() -> Frame {
    frame(Message::Submit(Intent {
        project: ProjectId::from_raw(4),
        request: RequestId::from_raw(1),
        if_match: RevisionId::from_raw(2),
        object: ObjectId::from_bytes([0x99; 32]),
        amount: Amount::Bytes(Bytes::new(12)),
    }))
}

#[test]
fn negotiation_and_replay() {
    let c = codec();
    let hello = ClientHello {
        offered: vec![1, 2, 99],
        required: vec![1],
    };
    let agreed = c.negotiate(&hello).unwrap();
    assert_eq!(agreed, vec![1, 2]);
    let bytes = c.encode(submit()).unwrap();
    let missing = Codec::new(MAX_BYTES, MAX_DEPTH, &[2]).unwrap();
    assert_eq!(missing.negotiate(&hello), Err(Reason::Required));
    assert_eq!(missing.decode(&bytes), Err(Reason::Required));
    assert_eq!(missing.encode(submit()), Err(Reason::Required));
    for _ in 0..2 {
        assert_eq!(c.decode(&bytes).unwrap(), submit());
    }
    assert_eq!(c.decode(&[]), Err(Reason::Missing));
}

#[test]
fn all_messages_round_trip() {
    let c = codec();
    let project = ProjectId::from_raw(2);
    let object = ObjectId::from_bytes([0x44; 32]);
    // Independent writer record and frame header.
    let mut record = [0; 68];
    record[0] = 1;
    record[4] = 2;
    record[12] = 1;
    let received = [
        &[
            8, 1, 18, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 50, 70, 10, 68,
        ][..],
        &record,
    ]
    .concat();
    let reply = c.decode(&received).unwrap();
    assert_eq!(c.encode(reply.clone()).unwrap(), received);
    let Message::Receipt(ref r) = reply.body else {
        panic!()
    };
    assert_eq!(r.read().project(), project);
    let mut mismatch = received;
    mismatch[4] = 2;
    assert_eq!(c.decode(&mismatch), Err(Reason::InvalidReceipt));
    // Hand-framed from the v1 field numbers. All body lengths fit one byte.
    let header = [8, 1, 18, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let vectors = [
        vec![26, 3, 10, 1, 1],
        vec![34, 3, 10, 1, 1],
        [
            &[42, 64, 10, 60, 8, 4, 18, 32][..],
            &[0x99; 32],
            &[26, 22, 8, 1, 18, 16, 12],
            &[0; 15],
            &[24, 0, 16, 2],
        ]
        .concat(),
        [&[50, 70, 10, 68][..], &record].concat(),
        vec![58, 6, 8, 2, 16, 3, 24, 5],
        vec![66, 13, 8, 2, 16, 3, 24, 6, 34, 5, 114, 101, 97, 100, 121],
        vec![74, 6, 8, 2, 16, 7, 24, 0],
        [&[82, 36, 10, 32][..], &[0x44; 32], &[16, 6]].concat(),
        [&[90, 36, 8, 9, 18, 32][..], &[0x44; 32]].concat(),
        [&[98, 38, 8, 9, 16, 7, 26, 32][..], &[0x44; 32]].concat(),
        vec![
            106, 12, 8, 188, 16, 18, 7, 114, 101, 102, 114, 101, 115, 104,
        ],
    ];
    let frames = [
        frame(Message::Negotiate(ClientHello {
            offered: vec![1],
            required: vec![],
        })),
        frame(Message::Features(vec![1])),
        submit(),
        reply,
        frame(Message::Watch {
            project,
            incarnation: 3,
            after_seq: 5,
        }),
        frame(Message::Event {
            project,
            incarnation: 3,
            sequence: 6,
            detail: "ready".into(),
        }),
        frame(Message::GetView {
            project,
            viewport: 7,
            page: 0,
        }),
        frame(Message::Summary {
            objects: vec![object],
            watermark: 6,
        }),
        frame(Message::Worker {
            attempt: 9,
            input: object,
        }),
        frame(Message::Site {
            attempt: 9,
            sequence: 7,
            output: object,
        }),
        frame(Message::Failure {
            code: Reason::StaleHead.code(),
            detail: "refresh".into(),
        }),
    ];
    assert_eq!(frames.len(), vectors.len());
    for (f, vector) in frames.into_iter().zip(vectors) {
        let bytes = [header.as_slice(), &vector].concat();
        assert_eq!(c.encode(f.clone()).unwrap(), bytes);
        let decoded = c.decode(&bytes).unwrap();
        assert_eq!(decoded, f);
        assert_eq!(c.encode(decoded).unwrap(), bytes);
        assert!(c.decode(&bytes[..bytes.len() - 1]).is_err());
    }
}

#[test]
fn limits_in_both_directions() {
    let c = codec();
    assert!(Codec::new(MAX_BYTES + 1, 32, ALL).is_err());
    assert!(Codec::new(MAX_BYTES, 33, ALL).is_err());
    let big = |len| {
        frame(Message::Failure {
            code: Reason::Quota.code(),
            detail: "x".repeat(len),
        })
    };
    // Header 20, payload key and length 5, code 3, detail key and length 5.
    for n in [MAX_BYTES - 1, MAX_BYTES] {
        let raw = c.encode(big(n - 33)).unwrap();
        assert_eq!(raw.len(), n);
        assert_eq!(c.decode(&raw).unwrap(), big(n - 33));
        let smaller = Codec::new(n - 1, 32, ALL).unwrap();
        assert_eq!(smaller.decode(&raw).unwrap_err(), Reason::Size);
        assert_eq!(smaller.encode(big(n - 33)).unwrap_err(), Reason::Size);
    }
    assert_eq!(c.encode(big(MAX_BYTES - 32)).unwrap_err(), Reason::Size);
    assert_eq!(c.decode(&vec![0; MAX_BYTES + 1]).unwrap_err(), Reason::Size);
    let short = Codec::new(MAX_BYTES, 3, ALL).unwrap();
    assert_eq!(short.encode(submit()), Err(Reason::Depth));
    assert_eq!(
        short.decode(&c.encode(submit()).unwrap()),
        Err(Reason::Depth)
    );
}

#[test]
fn count_before_allocating_list_entries() {
    let c = codec();
    let list = |n| {
        frame(Message::Summary {
            objects: vec![ObjectId::from_bytes([0; 32]); n],
            watermark: 0,
        })
    };
    assert!(c.encode(list(MAX_OBJECTS)).is_ok());
    assert_eq!(c.encode(list(MAX_OBJECTS + 1)), Err(Reason::Count));
    let mut packed = vec![8, 1, 18, 16];
    packed.resize(20, 1);
    packed.extend([26, 67, 10, 65]);
    packed.extend([1; 65]);
    assert_eq!(c.decode(&packed), Err(Reason::Count));
}

#[test]
fn reject_wrong_width_digests_and_untyped_or_lossy_values() {
    let c = codec();
    let raw = c.encode(submit()).unwrap();
    // Fixed offsets are independently pinned to the Submit wire schema.
    assert_eq!(&raw[24..28], &[8, 4, 18, 32]);
    assert_eq!(&raw[62..66], &[8, 1, 18, 16]);
    for n in [0, 31, 33] {
        let mut bad = raw.clone();
        bad.splice(28..60, vec![0; n]);
        for i in [21, 23, 27] {
            bad[i] = bad[i] - 32 + n as u8;
        }
        assert_eq!(c.decode(&bad), Err(Reason::Digest));
    }
    for (at, value, why) in [
        (63, 0, Reason::Unit),
        (63, 9, Reason::UnknownEnum),
        (81, 128, Reason::Negative),
        (83, 1, Reason::Inexact),
    ] {
        let mut bad = raw.clone();
        bad[at] = value;
        assert_eq!(c.decode(&bad), Err(why));
    }
    let mut bad = raw;
    bad.drain(62..64);
    for i in [21, 23, 61] {
        bad[i] -= 2;
    }
    assert_eq!(c.decode(&bad), Err(Reason::Unit));
}

#[test]
fn correlate_features() {
    let hello = ClientHello {
        offered: vec![1, 2],
        required: vec![1],
    };
    let c = codec();
    assert_eq!(c.check_reply(&hello, &[2]), Err(Reason::Required));
    assert_eq!(c.check_reply(&hello, &[1, 3]), Err(Reason::Required));
    assert_eq!(c.check_reply(&hello, &[1, 1]), Err(Reason::Duplicate));
    assert_eq!(c.check_reply(&hello, &[1]), Ok(()));
}

#[test]
fn reject_mixed_requests_and_duplicate_body() {
    let mut wrong = submit();
    wrong.request = RequestId::from_raw(2);
    assert_eq!(codec().encode(wrong), Err(Reason::Malformed));
    let mut mixed = vec![8, 1, 18, 16, 1];
    mixed.resize(20, 0);
    mixed.extend([26, 0, 34, 0]);
    assert_eq!(codec().decode(&mixed), Err(Reason::Duplicate));
}

#[test]
fn compatibility_preserves_epoch_and_disconnect_for_the_receiver() {
    // A stale cursor is conveyed unchanged for the receiver to request a snapshot.
    let mut bytes = vec![8, 1, 18, 16, 1];
    bytes.resize(20, 0);
    let c = codec();
    let watch = [bytes.as_slice(), &[58, 6, 8, 3, 16, 4, 24, 7]].concat();
    for _ in 0..2 {
        assert_eq!(
            c.decode(&watch),
            Ok(frame(Message::Watch {
                project: ProjectId::from_raw(3),
                incarnation: 4,
                after_seq: 7
            }))
        );
    }
    for (code, reason) in [(191u8, Reason::ExpiredCursor), (192, Reason::Disconnected)] {
        let raw = [bytes.as_slice(), &[106, 5, 8, code, 16, 18, 0]].concat();
        assert_eq!(
            c.decode(&raw),
            Ok(frame(Message::Failure {
                code: reason.code(),
                detail: String::new()
            }))
        );
    }
    for version in [0, 2] {
        let mut other = watch.clone();
        other[1] = version;
        assert_eq!(c.decode(&other), Err(Reason::Version));
    }
}
