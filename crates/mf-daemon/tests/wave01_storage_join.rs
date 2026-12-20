#![forbid(unsafe_code)]
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use mf_air::{Arena, inspection};
use mf_types::{
    Bytes, ObjectType,
    segment::{
        SealRequest, SegmentError, SegmentStore,
        examples::{Answer, Call, LIMIT, R1, R2, R3, SCRIPT, SEGMENT_ID_HEX, segment_id},
    },
};
use support::{Fixture, LIMITS, open, sum};

#[test]
fn recorded_segment_contract_across_reopens() {
    let root = Fixture::new("segment-script");
    let mut handles = std::collections::BTreeMap::new();
    for (step, &(call, answer)) in SCRIPT.iter().enumerate() {
        let mut store = open(&root.0, LIMIT);
        match call {
            Call::Seal(request, bytes) | Call::SealWrongId(request, bytes) => {
                let actual = ObjectType::AIR_SEGMENT.id_of(bytes);
                let expected = if matches!(call, Call::SealWrongId(..)) {
                    segment_id()
                } else {
                    actual
                };
                let result = store.seal(SealRequest {
                    request,
                    bytes,
                    expected,
                });
                match answer {
                    Answer::Handle(n) => {
                        let handle = result.unwrap();
                        assert_eq!(handle.id().to_hex(), SEGMENT_ID_HEX);
                        if step == n {
                            assert!(!handles.values().any(|h| *h == handle));
                        } else {
                            assert_eq!(handle, handles[&n]);
                        }
                        handles.insert(step, handle);
                    }
                    Answer::DigestMismatch => assert_eq!(
                        result,
                        Err(SegmentError::DigestMismatch { expected, actual })
                    ),
                    Answer::Conflict => assert_eq!(result, Err(SegmentError::Conflict { request })),
                    Answer::TooLarge => assert_eq!(
                        result,
                        Err(SegmentError::TooLarge {
                            limit: LIMIT,
                            size: Bytes::new(bytes.len() as u64)
                        })
                    ),
                    _ => panic!("invalid seal expectation at step {step}"),
                }
            }
            Call::Read(n) => {
                let result = SegmentStore::read(&store, &handles[&n]);
                match answer {
                    Answer::Bytes(bytes) => assert_eq!(result.unwrap(), bytes),
                    Answer::Released => assert_eq!(result, Err(SegmentError::Released)),
                    _ => panic!("invalid read expectation at step {step}"),
                }
            }
            Call::Release(n) => {
                let result = SegmentStore::release(&mut store, handles[&n]);
                match answer {
                    Answer::Done => result.unwrap(),
                    Answer::Released => assert_eq!(result, Err(SegmentError::Released)),
                    _ => panic!("invalid release expectation at step {step}"),
                }
            }
        }
    }
}

#[test]
fn held_reader_survives_new_writes_and_resealing() {
    let dir = Fixture::new("air-reader");
    let limit = Bytes::new(LIMITS.bytes as u64);
    let mut store = open(&dir.0, limit);
    let mut arena = Arena::default();
    let (a, root, lock) = sum(2, false);
    let bytes = a.encode_segment(root).unwrap();
    let id = arena.intern(&a, root).unwrap();
    let reader = arena.read(id).unwrap();
    let text = reader.text();
    let digest = arena.se_root(id).unwrap();
    let first = arena.seal(id, R1, &mut store).unwrap();
    assert!(arena.read(id).is_err());
    assert_eq!(SegmentStore::read(&store, &first.handle()).unwrap(), bytes);

    let (b, root, _) = sum(3, false);
    let later_bytes = b.encode_segment(root).unwrap();
    assert_ne!(bytes, later_bytes);
    let later = arena.intern(&b, root).unwrap();
    assert_ne!(arena.se_root(later).unwrap(), digest);
    assert_ne!(arena.read(later).unwrap().text(), text);
    let second = arena.seal(later, R2, &mut store).unwrap();
    drop(store);

    let mut store = open(&dir.0, limit);
    let restored = arena.restore(&first, &store, &lock, LIMITS).unwrap();
    assert_ne!(restored, id);
    assert_eq!(arena.se_root(restored).unwrap(), digest);
    assert_eq!(arena.read(restored).unwrap().text(), text);
    let again = arena.seal(restored, R3, &mut store).unwrap();
    assert_eq!(first.handle().id(), again.handle().id());
    assert_ne!(first.handle().pin(), again.handle().pin());
    first.release(&mut store).unwrap();
    assert_eq!(
        SegmentStore::read(&store, &first.handle()),
        Err(SegmentError::Released)
    );
    assert_eq!(SegmentStore::read(&store, &again.handle()).unwrap(), bytes);
    assert_eq!(
        SegmentStore::read(&store, &second.handle()).unwrap(),
        later_bytes
    );
    second.release(&mut store).unwrap();
    again.release(&mut store).unwrap();
    assert_eq!(reader.text(), text);
    assert_eq!(inspection::digest(&reader).unwrap(), digest);
}
