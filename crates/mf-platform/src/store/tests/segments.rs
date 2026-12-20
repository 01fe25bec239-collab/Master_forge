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
