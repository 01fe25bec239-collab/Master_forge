use super::*;
use mf_types::segment::{SealRequest, SegmentError::*, SegmentStore, examples::*};

fn seal_request(request: RequestId) -> SealRequest<'static> {
    SealRequest {
        request,
        bytes: SEGMENT,
        expected: segment_id(),
    }
}

#[test]
fn released_replay_after_gc() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let handle = store.seal(seal_request(R1)).unwrap();
    SegmentStore::release(&mut store, handle).unwrap();
    assert_eq!(store.gc(1).unwrap(), 1);
    drop(store);
    let mut store = open(&root);
    assert_eq!(store.seal(seal_request(R1)), Err(Released));
    assert!(!store.files.path(segment_id()).exists());
    let new = store.seal(seal_request(R2)).unwrap();
    assert_ne!(handle, new);
    assert_eq!(SegmentStore::read(&store, &new).unwrap(), SEGMENT);
}

#[test]
fn smaller_limit_preserves_pinned_read() {
    require_local_store!();
    let root = Fixture::new();
    let handle = open(&root).seal(seal_request(R1)).unwrap();
    let mut cfg = config();
    cfg.segment_limit = Bytes::new(1);
    let mut store = Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap();
    assert_eq!(SegmentStore::read(&store, &handle).unwrap(), SEGMENT);
    assert!(matches!(store.seal(seal_request(R2)), Err(TooLarge { .. })));
}

#[test]
fn rollback_only_new_publication() {
    require_local_store!();
    for prior in [false, true] {
        let root = Fixture::new();
        let mut store = open(&root);
        if prior {
            let h = store.seal(seal_request(R2)).unwrap();
            SegmentStore::release(&mut store, h).unwrap();
        }
        store.db.execute_batch("PRAGMA query_only=ON").unwrap();
        assert!(matches!(store.seal(seal_request(R1)), Err(Unavailable(_))));
        drop(store);
        let mut store = open(&root);
        assert_eq!(store.files.path(segment_id()).exists(), prior);
        assert_eq!(store.gc(1).unwrap(), u64::from(prior));
        store.seal(seal_request(R1)).unwrap();
    }
}

#[test]
fn damaged_during_reseal() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let handle = store.seal(seal_request(R1)).unwrap();
    SegmentStore::release(&mut store, handle).unwrap();
    fs::write(store.files.path(segment_id()), DAMAGED).unwrap();
    assert_eq!(
        store.seal(seal_request(R2)),
        Err(Damaged { id: segment_id() })
    );
    assert_eq!(fs::read(store.files.path(segment_id())).unwrap(), DAMAGED);
}

#[test]
fn replay_precedes_reduced_limit() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let released = store.seal(seal_request(R1)).unwrap();
    let live = store.seal(seal_request(R2)).unwrap();
    SegmentStore::release(&mut store, released).unwrap();
    drop(store);
    let mut cfg = config();
    cfg.segment_limit = Bytes::new(1);
    let mut store = Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap();
    assert_eq!(store.seal(seal_request(R1)), Err(Released));
    assert_eq!(
        store.seal(SealRequest {
            bytes: DAMAGED,
            ..seal_request(R1)
        }),
        Err(Released)
    );
    assert_eq!(store.seal(seal_request(R2)), Ok(live));
    assert_eq!(
        store.seal(SealRequest {
            bytes: DAMAGED,
            ..seal_request(R2)
        }),
        Err(Conflict { request: R2 })
    );
    SegmentStore::release(&mut store, live).unwrap();
    assert_eq!(store.gc(1).unwrap(), 1);
    assert_eq!(store.seal(seal_request(R2)), Err(Released));
}

#[test]
fn sync_failure_cleans_new_segment_only() {
    require_local_store!();
    for target in ["pending", "bucket", "incoming"] {
        let root = Fixture::new();
        let mut store = open(&root);
        let path = store.files.path(segment_id());
        publication::fail_sync(if target == "bucket" {
            path.parent().unwrap()
        } else {
            Path::new(target)
        });
        assert!(matches!(store.seal(seal_request(R1)), Err(Unavailable(_))));
        assert!(!path.try_exists().unwrap(), "orphan after {target}");
        assert_eq!(store.gc(1).unwrap(), 0);
        store.seal(seal_request(R1)).unwrap();
    }
}

#[test]
fn sync_failure_preserves_existing_segment() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let live = store.seal(seal_request(R1)).unwrap();
    let path = store.files.path(segment_id());
    publication::fail_sync(path.parent().unwrap());
    assert!(matches!(store.seal(seal_request(R2)), Err(Unavailable(_))));
    assert_eq!(SegmentStore::read(&store, &live).unwrap(), SEGMENT);
    assert_eq!(store.gc(1).unwrap(), 0);
}

#[test]
fn sync_failure_preserves_unregistered_bytes() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let spec = ObjectSpec {
        kind: ObjectType::AIR_SEGMENT,
        expected: segment_id(),
        length: Bytes::new(SEGMENT.len() as u64),
    };
    store.put(spec, SEGMENT, spec.length).unwrap();
    let path = store.files.path(segment_id());
    publication::fail_sync(path.parent().unwrap());
    assert!(matches!(store.seal(seal_request(R1)), Err(Unavailable(_))));
    assert_eq!(fs::read(path).unwrap(), SEGMENT);
    assert_eq!(store.gc(1).unwrap(), 1);
}

#[test]
fn seal_cannot_repair_registered_bytes() {
    require_local_store!();
    for missing in [true, false] {
        for released in [false, true] {
            let root = Fixture::new();
            let mut store = open(&root);
            let live = store.seal(seal_request(R1)).unwrap();
            let path = store.files.path(segment_id());
            if released {
                SegmentStore::release(&mut store, live).unwrap();
            }
            if missing {
                fs::remove_file(&path).unwrap();
            } else {
                fs::write(&path, DAMAGED).unwrap();
            }
            publication::fail_sync(path.parent().unwrap());
            let result = store.seal(seal_request(R2));
            let unused = publication::clear_fault();
            assert_eq!(result, Err(Damaged { id: segment_id() }));
            assert!(unused);
            let expected = Err(if released {
                Released
            } else {
                Damaged { id: segment_id() }
            });
            assert_eq!(SegmentStore::read(&store, &live), expected);
            drop(store);
            let mut store = open(&root);
            assert_eq!(SegmentStore::read(&store, &live), expected);
            assert_eq!(
                store.seal(seal_request(R2)),
                Err(Damaged { id: segment_id() })
            );
            if missing {
                assert!(!path.try_exists().unwrap());
            } else {
                assert_eq!(fs::read(&path).unwrap(), DAMAGED);
            }
        }
    }
}

fn assert_sync_failed(store: &mut Store) {
    let Err(Unavailable(why)) = store.seal(seal_request(R1)) else {
        panic!("sync was skipped")
    };
    assert!(why.contains("MF6001"), "{why}");
    assert!(!publication::clear_fault());
    assert!(!store.files.path(segment_id()).try_exists().unwrap());
    assert_eq!(
        store
            .db
            .query_row("SELECT count(*) FROM object", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn objects_parent_sync_failure() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    publication::fail_sync(&store.files.objects);
    assert_sync_failed(&mut store);
}

#[test]
fn upload_directory_sync_failure() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    publication::reset_events();
    publication::fail_sync(Path::new("current upload"));
    assert_sync_failed(&mut store);
    publication::assert_incoming_after_fault(&root.0.join("domains/1/incoming"));
}

#[test]
fn rollback_deletion_sync_failure() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    store.db.execute_batch("PRAGMA query_only=ON").unwrap();
    let path = store.files.path(segment_id());
    publication::fail_nth_sync(path.parent().unwrap(), 2);
    assert_sync_failed(&mut store);
}

#[test]
fn failed_uploads_do_not_accumulate() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let incoming = root.0.join("domains/1/incoming");
    for _ in 0..4 {
        publication::fail_sync(Path::new("current upload"));
        assert_sync_failed(&mut store);
    }
    store.seal(seal_request(R1)).unwrap();
    assert_eq!(fs::read_dir(&incoming).unwrap().count(), 0);
}

#[test]
fn cleanup_preserves_original_failure() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    publication::reset_events();
    publication::fail_sync(Path::new("current upload"));
    assert_eq!(
        store
            .put(blob(), &b"bad"[..], blob().length)
            .unwrap_err()
            .code
            .get(),
        6004
    );
    assert!(!publication::clear_fault());
    publication::assert_incoming_after_fault(&root.0.join("domains/1/incoming"));
    assert_eq!(
        fs::read_dir(root.0.join("domains/1/incoming"))
            .unwrap()
            .count(),
        0
    );
}
