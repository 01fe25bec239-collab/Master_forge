use super::*;
use std::sync::Barrier;
use std::time::{Duration, Instant};

#[test]
fn abandoned_reader_checkpoint() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let now = std::sync::Arc::new(std::sync::Mutex::new(Instant::now()));
    let control = now.clone();
    store.clock = std::sync::Arc::new(move || *control.lock().unwrap());
    let untouched = store.snapshot().unwrap();
    drop(store);
    let mut replacement = open(&root);
    replacement.db.busy_timeout(Duration::ZERO).unwrap();
    replacement.create_project(ProjectId::from_raw(2)).unwrap();
    let checkpoint = |replacement: &Store| {
        replacement
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((
                    r.get::<_, i32>(0)?,
                    r.get::<_, i32>(1)?,
                    r.get::<_, i32>(2)?,
                ))
            })
            .unwrap()
    };
    assert_eq!(checkpoint(&replacement).0, 1);
    *now.lock().unwrap() += Duration::from_secs(3);
    replacement.create_project(PROJECT).unwrap();
    let result = checkpoint(&replacement);
    assert_eq!(result, (0, 0, 0));
    drop(untouched);
}

#[test]
fn collected_dependency_prohibits_commit() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let dependency = put(&mut store);
    assert_eq!(store.gc(1).unwrap(), 1);
    let kind = ObjectType::MANIFEST;
    let data = b"valid body";
    let length = Bytes::new(data.len() as u64);
    let body = store
        .put(
            ObjectSpec {
                kind,
                length,
                expected: kind.id_of(data),
            },
            &data[..],
            length,
        )
        .unwrap();
    let req = Change {
        dependencies: &[dependency],
        ..change(body, 1)
    };
    let before = store.db.total_changes();
    assert!(store.commit(PROJECT, Some(Head::EMPTY), req).is_err());
    assert_eq!(store.db.total_changes(), before);
    assert_eq!(
        store.snapshot().unwrap().head(PROJECT).unwrap(),
        Head::EMPTY
    );
}

#[test]
fn sql_generation_guard() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    let head = store
        .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
        .unwrap();
    // Change the generation between the Rust guard and the SQL comparison.
    store
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER stale BEFORE INSERT ON head BEGIN
        UPDATE head SET generation=generation+1 WHERE project=NEW.project; END;",
        )
        .unwrap();
    let err = store
        .commit(PROJECT, Some(head), change(body, 2))
        .unwrap_err();
    assert_eq!(err.code.get(), 6023);
    assert_eq!(store.snapshot().unwrap().head(PROJECT).unwrap(), head);
    assert_one(&store);
}

fn assert_one(store: &Store) {
    for table in ["revision", "event", "outbox", "receipt"] {
        assert_eq!(
            store
                .db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}

#[test]
fn two_writers_at_barrier() {
    require_local_store!();
    let root = Fixture::new();
    drop(seeded(&root));
    let barrier = Barrier::new(2);
    let writer = || {
        barrier.wait();
        let result = Store::open(&root.0, Grant::fixed(DOMAIN), config());
        barrier.wait();
        match result {
            Ok(mut store) => {
                let obj = put(&mut store);
                store
                    .commit(PROJECT, Some(Head::EMPTY), change(obj, 1))
                    .unwrap();
                0
            }
            Err(e) => e.code.get(),
        }
    };
    let mut results = std::thread::scope(|s| {
        let a = s.spawn(writer);
        let b = s.spawn(writer);
        [a.join().unwrap(), b.join().unwrap()]
    });
    results.sort();
    assert_eq!(results, [0, 6006]);
    assert_one(&open(&root));
}
