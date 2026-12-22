use mf_air::*;
use mf_types::{
    Bytes, ObjectType, RequestId,
    segment::{examples::*, *},
};

// JOIN: in-memory exercise of the frozen reply script. Replace this boundary
// with durable storage when running the joined persistence tests.
struct Recorded {
    limit: usize,
    pins: Vec<(RequestId, SegmentHandle, Vec<u8>, bool)>,
}
impl SegmentStore for Recorded {
    fn seal(&mut self, r: SealRequest<'_>) -> Result<SegmentHandle, SegmentError> {
        if r.bytes.len() > self.limit {
            return Err(SegmentError::TooLarge {
                size: Bytes::new(r.bytes.len() as u64),
                limit: Bytes::new(self.limit as u64),
            });
        }
        let actual = ObjectType::AIR_SEGMENT.id_of(r.bytes);
        if actual != r.expected {
            return Err(SegmentError::DigestMismatch {
                expected: r.expected,
                actual,
            });
        }
        if let Some((_, h, bytes, live)) = self.pins.iter().find(|p| p.0 == r.request) {
            if !live {
                return Err(SegmentError::Released);
            }
            return if bytes == r.bytes {
                Ok(*h)
            } else {
                Err(SegmentError::Conflict { request: r.request })
            };
        }
        let h = SegmentHandle::new(actual, self.pins.len() as u64);
        self.pins.push((r.request, h, r.bytes.to_vec(), true));
        Ok(h)
    }
    fn read(&self, h: &SegmentHandle) -> Result<Vec<u8>, SegmentError> {
        let (_, _, bytes, live) = self
            .pins
            .iter()
            .find(|p| &p.1 == h)
            .ok_or(SegmentError::UnknownHandle)?;
        if !live {
            return Err(SegmentError::Released);
        }
        if ObjectType::AIR_SEGMENT.id_of(bytes) != h.id() {
            return Err(SegmentError::Damaged { id: h.id() });
        }
        Ok(bytes.clone())
    }
    fn release(&mut self, h: SegmentHandle) -> Result<(), SegmentError> {
        let p = self
            .pins
            .iter_mut()
            .find(|p| p.1 == h)
            .ok_or(SegmentError::UnknownHandle)?;
        if !p.3 {
            return Err(SegmentError::Released);
        }
        p.3 = false;
        Ok(())
    }
}
#[test]
fn recorded_contract() {
    let mut s = Recorded {
        limit: LIMIT.get() as usize,
        pins: vec![],
    };
    let mut handles = std::collections::HashMap::new();
    for (i, &(call, expected)) in SCRIPT.iter().enumerate() {
        let result = match call {
            Call::Seal(request, bytes) | Call::SealWrongId(request, bytes) => {
                let id = if matches!(call, Call::SealWrongId(..)) {
                    segment_id()
                } else {
                    ObjectType::AIR_SEGMENT.id_of(bytes)
                };
                match s.seal(SealRequest {
                    request,
                    bytes,
                    expected: id,
                }) {
                    Ok(h) => {
                        let first = handles
                            .iter()
                            .find_map(|(&n, &v)| (v == h).then_some(n))
                            .unwrap_or(i);
                        if i == first {
                            handles.insert(i, h);
                        }
                        Answer::Handle(first)
                    }
                    Err(SegmentError::DigestMismatch { .. }) => Answer::DigestMismatch,
                    Err(SegmentError::TooLarge { .. }) => Answer::TooLarge,
                    Err(SegmentError::Conflict { .. }) => Answer::Conflict,
                    other => panic!("{other:?}"),
                }
            }
            Call::Read(n) => match s.read(&handles[&n]) {
                Ok(v) => {
                    assert_eq!(v, SEGMENT);
                    Answer::Bytes(SEGMENT)
                }
                Err(SegmentError::Released) => Answer::Released,
                other => panic!("{other:?}"),
            },
            Call::Release(n) => match s.release(handles[&n]) {
                Ok(()) => Answer::Done,
                Err(SegmentError::Released) => Answer::Released,
                other => panic!("{other:?}"),
            },
        };
        assert_eq!(result, expected, "step {i}")
    }
}
fn sample() -> (AirBuilder, registry::Entry) {
    let mut b = AirBuilder::new();
    let op = Op::builtin("const", Type::f32([]), 0x80000000);
    let x = b.op(op.clone(), &[]);
    b.region(&[], &[x]);
    (b, registry::Entry::record(op.def).unwrap())
}
#[test]
fn old_reader_survives_sealing_and_reinterning() {
    let (b, lock) = sample();
    let mut arena = Arena::with_limit(1 << 22);
    let mut s = Recorded {
        limit: 4096,
        pins: vec![],
    };
    let id = arena.intern(&b, 1).unwrap();
    let reader = arena.read(id).unwrap();
    let text = reader.text();
    let digest = arena.se_root(id).unwrap();
    assert_eq!(arena.cached(), 1);
    let sealed = arena.seal(id, R1, &mut s).unwrap();
    assert_eq!(arena.cached(), 0);
    assert!(arena.read(id).is_err());
    let pinned = arena.used() - arena.binding_bytes();
    assert!(pinned > 0);
    let owner = arena.intern(&b, 1).unwrap();
    assert_ne!(owner, id);
    let limits = Limits {
        bytes: 4096,
        nodes: 8,
        items: 16,
        depth: 8,
    };
    let next = arena
        .restore(&sealed, &s, std::slice::from_ref(&lock), limits)
        .unwrap();
    assert_eq!(digest, arena.se_root(next).unwrap());
    assert_eq!(reader.text(), text);
    let before = arena.used();
    drop(reader);
    assert_eq!(arena.used() + pinned, before);
    assert!(arena.peak() <= arena.limit());
    // The producer recorded another flow for the same definition.
    let mut other = lock.clone();
    other.flow = InfoFlow::Global;
    assert_ne!(other, lock);
    let count = arena.node_count();
    assert_eq!(
        arena.restore(&sealed, &s, &[other], limits),
        Err(StorageError::Graph(Error::Binding))
    );
    assert_eq!(arena.node_count(), count);
    s.pins[0].2[0] ^= 1;
    assert!(
        arena
            .restore(&sealed, &s, std::slice::from_ref(&lock), limits)
            .is_err()
    );
    sealed.release(&mut s).unwrap();
    assert!(arena.restore(&sealed, &s, &[lock], limits).is_err());
}
#[test]
fn pressure_refuses_before_publication() {
    let (b, _) = sample();
    let mut a = Arena::with_limit(1);
    assert_eq!(a.intern(&b, 1), Err(Error::Limit));
    assert_eq!((a.used(), a.node_count()), (0, 0));
    let mut a = Arena::with_limit(1 << 20);
    let id = a.intern(&b, 1).unwrap();
    let mut s = Recorded {
        limit: 1,
        pins: vec![],
    };
    assert!(a.seal(id, R1, &mut s).is_err());
    assert!(a.read(id).is_ok());
    assert!(s.pins.is_empty());
}
#[test]
fn evict_digests_before_spilling_under_one_cap() {
    let (b, _) = sample();
    let mut measure = Arena::default();
    measure.intern(&b, 1).unwrap();
    let mut arena = Arena::with_limit(measure.peak() + measure.used() - measure.binding_bytes());
    let mut store = Recorded {
        limit: 4096,
        pins: vec![],
    };
    let id = arena.intern(&b, 1).unwrap();
    arena.se_root(id).unwrap();
    assert_eq!(arena.cached(), 1);
    let Admission::Resident(other) = arena.admit_or_seal(&b, 1, id, R1, &mut store).unwrap() else {
        panic!("cache eviction should suffice")
    };
    assert!(store.pins.is_empty());
    assert_eq!(arena.cached(), 0);
    let r = arena.read(id).unwrap();
    let Admission::Spilled(sealed) = arena.admit_or_seal(&b, 1, id, R1, &mut store).unwrap() else {
        panic!("expected backpressure")
    };
    assert_eq!(arena.intern(&b, 1), Err(Error::Limit));
    assert_eq!(r.text(), arena.read(other).unwrap().text());
    drop(r);
    arena.intern(&b, 1).unwrap();
    assert_eq!(arena.peak(), arena.limit());
    sealed.release(&mut store).unwrap();
}

fn store() -> Recorded {
    Recorded {
        limit: 4096,
        pins: vec![],
    }
}
#[test]
fn pins_survive_retirement() {
    let mut a = Arena::default();
    let mut s = store();
    let mut b = AirBuilder::new();
    let input = b.op(Op::builtin("input", Type::f32([]), 0), &[]);
    let op = Op::builtin("add", Type::f32([]), 0);
    let n = b.op(op.clone(), &[input, input]);
    let id = a.intern(&b, n).unwrap();
    let sealed = a.seal(id, R1, &mut s).unwrap();
    assert_eq!(a.node_count(), 0);
    for field in 0..3 {
        let mut mutant = op.clone();
        match field {
            0 => mutant.def.numerics = Numerics::Opaque,
            1 => mutant.def.commutative_operands.clear(),
            _ => mutant.def.reference[0] ^= 1,
        }
        let r = b.op(mutant, &[input, input]);
        assert_eq!(a.intern(&b, r), Err(Error::Binding));
    }
    assert!(a.used() > 0);
    sealed.release(&mut s).unwrap();
}
#[test]
fn released_retry_preserves_root() {
    let (b, _) = sample();
    let mut a = Arena::default();
    let mut s = store();
    let first = a.intern(&b, 1).unwrap();
    a.seal(first, R1, &mut s).unwrap().release(&mut s).unwrap();
    let next = a.intern(&b, 1).unwrap();
    assert!(matches!(
        a.seal(next, R1, &mut s),
        Err(StorageError::Store(SegmentError::Released))
    ));
    assert!(a.read(next).is_ok());
    assert_eq!(s.pins.len(), 1);
    a.seal(next, R2, &mut s).unwrap().release(&mut s).unwrap();
}
#[test]
fn failed_pressure_edit() {
    let (b, _) = sample();
    let mut measure = Arena::default();
    measure.intern(&b, 1).unwrap();
    let mut a = Arena::with_limit(measure.peak() + 512);
    let root = a.intern(&b, 1).unwrap();
    let before = (
        a.read(root).unwrap(),
        a.node_count(),
        a.se_root(root).unwrap(),
    );
    assert_eq!(a.cached(), 1);
    assert_eq!(a.replace(root, &[0], (&b, 0)), Err(Error::Limit));
    assert_eq!(a.cached(), 0);
    assert_eq!(
        (
            a.read(root).unwrap(),
            a.node_count(),
            a.se_root(root).unwrap()
        ),
        before
    );
}
#[test]
fn pressure_lookup_reports_limit() {
    let (b, _) = sample();
    let mut measure = Arena::default();
    let id = measure.intern(&b, 1).unwrap();
    let wanted = measure.se_root(id).unwrap();
    let mut arena = Arena::with_limit(measure.peak() + 512);
    arena.intern(&b, 1).unwrap();
    let mut small = AirBuilder::new();
    small.push(b.rows()[0].clone());
    arena.intern(&small, 0).unwrap();
    assert_eq!(arena.root(wanted), Err(Error::Limit));
}
