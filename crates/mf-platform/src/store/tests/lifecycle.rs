use super::*;
use mf_types::segment::{
    SealRequest,
    SegmentError::{Damaged, DigestMismatch, Released, Unavailable},
    SegmentHandle, SegmentStore,
    examples::*,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
enum Op {
    Put,
    Pin,
    Unpin,
    Collect,
    Reopen,
    Seal(usize),
    Release(usize),
    Commit(bool),
    Stale,
    Reader,
    Advance,
    Remove,
    Corrupt,
    FailSync,
    FailCatalog,
    WrongId,
    TooLarge,
    Conflict(usize),
}

fn sequence(mut seed: u64) -> Vec<Op> {
    use Op::*;
    (0..64)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let slot = (seed as usize >> 8) % 4;
            match seed % 24 {
                0..=2 => Put,
                3 => Pin,
                4 => Unpin,
                5 | 6 => Collect,
                7 => Reopen,
                8..=10 => Seal(slot),
                11 | 12 => Release(slot),
                13 => Commit(true),
                14 => Commit(false),
                15 => Stale,
                16 => Reader,
                17 => Advance,
                18 => Remove,
                19 => Corrupt,
                20 => FailSync,
                21 => FailCatalog,
                22 => WrongId,
                _ if seed & 256 == 0 => TooLarge,
                _ => Conflict(slot),
            }
        })
        .collect()
}

fn object() -> VerifiedObject {
    VerifiedObject {
        domain: DOMAIN,
        spec: ObjectSpec {
            kind: ObjectType::AIR_SEGMENT,
            expected: segment_id(),
            length: Bytes::new(SEGMENT.len() as u64),
        },
    }
}

const AIR: AirIdentity = AirIdentity {
    ordered_root: SemDigest::from_bytes([7; 32]),
};

// One content ID shared by direct pins, revisions and independent seal requests.
// Only successful operations change the model. Damage is an external input.
#[derive(Default)]
struct Model {
    bytes: Option<&'static [u8]>,
    registered: bool,
    identity: Option<Option<AirIdentity>>,
    pin: Option<Pin>,
    requests: [Option<(SegmentHandle, bool)>; 4],
    generation: u64,
    readers: Vec<(Snapshot, Instant, u64)>,
}

impl Model {
    fn pins(&self) -> usize {
        usize::from(self.pin.is_some())
            + self
                .requests
                .iter()
                .flatten()
                .filter(|(_, released)| !*released)
                .count()
    }
    fn register(&mut self, air: Option<AirIdentity>) {
        self.registered = true;
        self.identity.get_or_insert(air);
    }
    fn check(&self, store: &mut Store, now: Instant) {
        let path = store.files.path(segment_id());
        let bytes = match fs::read(path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(bytes.as_deref(), self.bytes);
        for (table, expected) in [
            ("object", i64::from(self.registered)),
            ("pin", self.pins() as i64),
            (
                "segment_request",
                self.requests.iter().flatten().count() as i64,
            ),
            ("artifact", i64::from(self.generation > 0)),
            ("air_identity", i64::from(self.identity.flatten().is_some())),
            ("revision", self.generation as i64),
            ("event", self.generation as i64),
            ("receipt", self.generation as i64),
            ("outbox", self.generation as i64),
        ] {
            assert_eq!(
                store
                    .db
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                expected,
                "{table}"
            );
        }
        let decision = store.db.query_row(
            "SELECT semantic_root FROM identity_decision WHERE domain=1 AND digest=?",
            [segment_id().as_bytes()],
            |r| r.get::<_, Option<[u8; 32]>>(0),
        );
        use rusqlite::OptionalExtension;
        assert_eq!(
            decision.optional().unwrap(),
            self.identity
                .map(|root| root.map(|air| *air.ordered_root.as_bytes()))
        );
        let current = store.snapshot().unwrap();
        assert_eq!(current.head(PROJECT).unwrap().generation, self.generation);
        for id in 1..=self.generation {
            assert_eq!(
                current.revision(PROJECT, RevisionId::from_raw(id)).unwrap(),
                (object(), self.identity.flatten())
            );
        }
        let good = self.bytes == Some(SEGMENT);
        if let Some(pin) = self.pin {
            assert_eq!(
                store.map_whole(pin.backing(), Grant::fixed(DOMAIN)).is_ok(),
                good
            );
        }
        for (handle, released) in self.requests.iter().flatten() {
            let expected = if *released {
                Err(Released)
            } else if good {
                Ok(SEGMENT.to_vec())
            } else {
                Err(Damaged { id: segment_id() })
            };
            assert_eq!(SegmentStore::read(store, handle), expected);
        }
        for (view, start, generation) in &self.readers {
            let head = view.head(PROJECT);
            if now.duration_since(*start) > Duration::from_secs(2) {
                assert_eq!(head.unwrap_err().code.get(), 6012);
            } else {
                assert_eq!(head.unwrap().generation, *generation);
            }
        }
    }
}

// Compare all mutable rows as well as the modeled state after a refusal.
fn rows(store: &Store) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
    let tables = store
        .db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    tables
        .iter()
        .map(|name| {
            let mut stmt = store
                .db
                .prepare(&format!("SELECT * FROM {name} ORDER BY rowid"))
                .unwrap();
            let n = stmt.column_count();
            stmt.query_map([], |r| (0..n).map(|i| r.get(i)).collect())
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        })
        .collect()
}

fn run(ops: &[Op]) {
    use Op::*;
    let root = Fixture::new();
    let mut store = seeded(&root);
    let mut model = Model::default();
    let clock = Arc::new(Mutex::new(Instant::now()));
    let control = clock.clone();
    let now = Arc::new(move || *control.lock().unwrap());
    store.clock = now.clone();
    let obj = object();
    let path = store.files.path(obj.id());
    for (step, &op) in ops.iter().enumerate() {
        let good = model.bytes == Some(SEGMENT);
        let before = rows(&store);
        let mut refused = false;
        let request = |slot: usize| SealRequest {
            request: RequestId::from_raw(100 + slot as u128),
            bytes: SEGMENT,
            expected: segment_id(),
        };
        match op {
            Put => {
                let result = store.put(obj.spec, SEGMENT, obj.spec.length);
                if model.bytes == Some(DAMAGED) {
                    assert_eq!(result.unwrap_err().code.get(), 6004);
                    refused = true;
                } else {
                    assert_eq!(result.unwrap(), obj);
                    model.bytes = Some(SEGMENT);
                }
            }
            Pin => {
                if model.pin.is_none() {
                    let result = store.pin(obj);
                    if good {
                        model.pin = Some(result.unwrap());
                        model.register(None);
                    } else {
                        assert!(result.is_err());
                        refused = true;
                    }
                }
            }
            Unpin => {
                if let Some(pin) = model.pin.take() {
                    store.release(pin).unwrap();
                }
            }
            Collect => {
                let collect = model.pins() == 0 && model.generation == 0 && model.bytes.is_some();
                assert_eq!(store.gc(step as u64).unwrap(), u64::from(collect));
                if collect {
                    model.bytes = None;
                    model.registered = false;
                }
            }
            Reopen => {
                drop(store);
                store = open(&root);
                store.clock = now.clone();
            }
            Seal(slot) => {
                let result = store.seal(request(slot));
                let prior = model.requests[slot];
                if matches!(prior, Some((_, true))) {
                    assert_eq!(result, Err(Released));
                    refused = true;
                } else if model.bytes == Some(DAMAGED) || (model.registered && !good) {
                    assert_eq!(result, Err(Damaged { id: segment_id() }));
                    refused = true;
                } else if let Some((handle, _)) = prior {
                    assert_eq!(result, Ok(handle));
                } else {
                    let handle = result.unwrap();
                    assert_eq!(handle.id(), segment_id());
                    assert!(
                        model
                            .requests
                            .iter()
                            .flatten()
                            .all(|(old, _)| *old != handle)
                    );
                    model.requests[slot] = Some((handle, false));
                    model.bytes = Some(SEGMENT);
                    model.register(None);
                }
            }
            Release(slot) => {
                if let Some((handle, released)) = &mut model.requests[slot] {
                    let result = SegmentStore::release(&mut store, *handle);
                    if *released {
                        assert_eq!(result, Err(Released));
                        refused = true;
                    } else {
                        result.unwrap();
                        *released = true;
                    }
                }
            }
            Commit(_) | Stale => {
                let air = matches!(op, Commit(true)).then_some(AIR);
                let req = Change {
                    air,
                    revision_type: if air.is_some() {
                        RevisionType::Architecture
                    } else {
                        RevisionType::Report
                    },
                    ..change(obj, step as u128 + 1)
                };
                let expected = Head {
                    generation: model.generation,
                    revision: (model.generation > 0)
                        .then(|| RevisionId::from_raw(model.generation)),
                };
                let prior = match op {
                    Stale if model.generation > 0 => Some(Head::EMPTY),
                    Stale => None,
                    _ => Some(expected),
                };
                let result = store.commit(PROJECT, prior, req);
                if matches!(op, Stale) || !good || model.identity.is_some_and(|first| first != air)
                {
                    assert!(
                        result.is_err(),
                        "accepted {op:?} after {:?}",
                        model.identity
                    );
                    refused = true;
                } else {
                    model.generation += 1;
                    assert_eq!(result.unwrap().generation, model.generation);
                    model.register(air);
                }
            }
            Reader => model
                .readers
                .push((store.snapshot().unwrap(), now(), model.generation)),
            Advance => *clock.lock().unwrap() += Duration::from_secs(2),
            Remove => {
                if model.bytes.take().is_some() {
                    fs::remove_file(&path).unwrap();
                }
            }
            Corrupt => {
                if model.bytes.is_some() {
                    fs::write(&path, DAMAGED).unwrap();
                    model.bytes = Some(DAMAGED);
                }
            }
            FailSync | FailCatalog => {
                let damaged = model.bytes == Some(DAMAGED) || (model.registered && !good);
                if matches!(op, FailSync) {
                    publication::fail_sync(path.parent().unwrap());
                }
                if matches!(op, FailCatalog) {
                    store.db.execute_batch("PRAGMA query_only=ON").unwrap();
                }
                let result = store.seal(request(4));
                if matches!(op, FailSync) {
                    assert_eq!(publication::clear_fault(), damaged);
                }
                store.db.execute_batch("PRAGMA query_only=OFF").unwrap();
                if damaged {
                    assert_eq!(result, Err(Damaged { id: segment_id() }));
                } else {
                    assert!(matches!(result, Err(Unavailable(_))));
                }
                refused = true;
            }
            WrongId => {
                let actual = ObjectType::AIR_SEGMENT.id_of(DAMAGED);
                assert_eq!(
                    store.seal(SealRequest {
                        bytes: DAMAGED,
                        ..request(4)
                    }),
                    Err(DigestMismatch {
                        expected: segment_id(),
                        actual
                    })
                );
                refused = true;
            }
            TooLarge => {
                assert_eq!(
                    store.seal(SealRequest {
                        bytes: &[0; 65],
                        ..request(4)
                    }),
                    Err(mf_types::segment::SegmentError::TooLarge {
                        limit: LIMIT,
                        size: Bytes::new(65)
                    })
                );
                refused = true;
            }
            Conflict(slot) => {
                if let Some((_, released)) = model.requests[slot] {
                    let req = SealRequest {
                        bytes: DAMAGED,
                        ..request(slot)
                    };
                    assert_eq!(
                        store.seal(req),
                        Err(if released {
                            Released
                        } else {
                            mf_types::segment::SegmentError::Conflict {
                                request: req.request,
                            }
                        })
                    );
                    refused = true;
                }
            }
        }
        if refused {
            assert_eq!(rows(&store), before, "{op:?}");
        }
        model.check(&mut store, now());
        assert_eq!(
            fs::read_dir(root.0.join("domains/1/incoming"))
                .unwrap()
                .count(),
            0
        );
    }
}

#[test]
fn lifecycle_sequences() {
    require_local_store!();
    let start = Instant::now();
    for seed in 1..=16 {
        eprintln!("lifecycle seed {seed}");
        run(&sequence(seed));
    }
    eprintln!("16 lifecycle seeds x 64 steps in {:?}", start.elapsed());
}

#[test]
fn missing_segment_rejected_before_sync() {
    require_local_store!();
    use Op::*;
    run(&[Seal(3), Remove, FailSync]);
}

#[test]
fn identity_survives_pin_collection() {
    require_local_store!();
    use Op::*;
    run(&[
        Put,
        Pin,
        Unpin,
        Collect,
        Reopen,
        Put,
        Commit(true),
        Commit(false),
    ]);
}

#[test]
fn identity_survives_segment_collection() {
    require_local_store!();
    use Op::*;
    run(&[
        Seal(0),
        Release(0),
        Collect,
        Reopen,
        Put,
        Commit(true),
        Commit(false),
    ]);
}

#[test]
fn v4_decisions_survive_upgrade_and_collection() {
    require_local_store!();
    use Op::*;
    for history in [Pin, Seal(0), Commit(true)] {
        let root = Fixture::new();
        let mut store = seeded(&root);
        let obj = object();
        store.put(obj.spec, SEGMENT, obj.spec.length).unwrap();
        let mut head = Head::EMPTY;
        match history {
            Pin => {
                let p = store.pin(obj).unwrap();
                store.release(p).unwrap();
            }
            Seal(_) => {
                let h = store
                    .seal(SealRequest {
                        request: R1,
                        bytes: SEGMENT,
                        expected: segment_id(),
                    })
                    .unwrap();
                SegmentStore::release(&mut store, h).unwrap();
                assert_eq!(store.gc(1).unwrap(), 1);
            }
            _ => {
                let req = Change {
                    revision_type: RevisionType::Architecture,
                    air: Some(AIR),
                    ..change(obj, 1)
                };
                head = store.commit(PROJECT, Some(head), req).unwrap();
            }
        }
        store
            .db
            .execute_batch("DROP TABLE IF EXISTS identity_decision; PRAGMA user_version=4;")
            .unwrap();
        drop(store);
        let mut store = open(&root);
        store.gc(2).unwrap();
        store.put(obj.spec, SEGMENT, obj.spec.length).unwrap();
        let arch = Change {
            revision_type: RevisionType::Architecture,
            air: Some(AIR),
            ..change(obj, 2)
        };
        let plain = change(obj, 2);
        let (wrong, right) = if head == Head::EMPTY {
            (arch, plain)
        } else {
            (plain, arch)
        };
        assert_eq!(
            store
                .commit(PROJECT, Some(head), wrong)
                .unwrap_err()
                .code
                .get(),
            6025
        );
        store.commit(PROJECT, Some(head), right).unwrap();
    }
}
