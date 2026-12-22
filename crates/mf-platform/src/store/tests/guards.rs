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
    let kind = ObjectType::BLOB;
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

fn truncate(db: &rusqlite::Connection) -> (i32, i32, i32) {
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })
    .unwrap()
}

#[test]
fn reopen_reaps_before_quota_write() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let now = std::sync::Arc::new(std::sync::Mutex::new(Instant::now()));
    let control = now.clone();
    store.clock = std::sync::Arc::new(move || *control.lock().unwrap());
    let untouched = store.snapshot().unwrap();
    drop(store);
    *now.lock().unwrap() += Duration::from_secs(3);
    for quota in [5000, 6000] {
        let cfg = Config::new(Some(2.), Bytes::new(64), Bytes::new(quota)).unwrap();
        let writer = Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap();
        writer.db.busy_timeout(Duration::ZERO).unwrap();
        assert_eq!(truncate(&writer.db), (0, 0, 0));
    }
    drop(untouched);
}

#[test]
fn idle_reader_releases_for_other_process() {
    require_local_store!();
    if std::env::var_os("MF_CHECKPOINT_CHILD").is_some() {
        let root = std::env::current_dir().unwrap();
        assert_eq!(
            root.parent().unwrap(),
            fs::canonicalize(std::env::temp_dir()).unwrap()
        );
        assert!(
            root.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("store-")
        );
        let mut writer = Store::open(&root, Grant::fixed(DOMAIN), config()).unwrap();
        writer.create_project(PROJECT).unwrap();
        writer.db.busy_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(truncate(&writer.db), (0, 0, 0));
        return;
    }
    let root = Fixture::new();
    let cfg = Config::new(Some(0.5), Bytes::new(64), Bytes::new(4096)).unwrap();
    let mut store = Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap();
    let untouched = store.snapshot().unwrap();
    store.create_project(ProjectId::from_raw(2)).unwrap();
    store.db.busy_timeout(Duration::ZERO).unwrap();
    assert_eq!(truncate(&store.db).0, 1);
    drop(store);
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "store::tests::guards::idle_reader_releases_for_other_process",
            "--nocapture",
        ])
        .current_dir(&root.0)
        .env("MF_CHECKPOINT_CHILD", "1")
        .status()
        .unwrap();
    assert!(status.success());
    drop(untouched);
}

#[test]
fn duplicate_descriptor_cannot_extend_writer_lifetime() {
    require_local_store!();
    let root = Fixture::new();
    let writer = open(&root);
    // Model a descriptor copied by a concurrent process launch before exec.
    let duplicate = writer.files.duplicate_writer_file();
    assert_eq!(
        Store::open(&root.0, Grant::fixed(DOMAIN), config())
            .err()
            .unwrap()
            .code
            .get(),
        6006
    );
    drop(writer);
    let replacement = open(&root);
    drop(duplicate);
    assert_eq!(
        Store::open(&root.0, Grant::fixed(DOMAIN), config())
            .err()
            .unwrap()
            .code
            .get(),
        6006
    );
    drop(replacement);
}

#[test]
fn stalled_query_does_not_hold_other_catalogs() {
    require_local_store!();
    let a = Fixture::new();
    let b = Fixture::new();
    let cfg = Config::new(Some(0.2), Bytes::new(64), Bytes::new(4096)).unwrap();
    let mut first = Store::open(&a.0, Grant::fixed(DOMAIN), cfg.clone()).unwrap();
    let mut second = Store::open(&b.0, Grant::fixed(DOMAIN), cfg).unwrap();
    let stalled = first.snapshot().unwrap();
    let untouched = second.snapshot().unwrap();
    second.create_project(PROJECT).unwrap();
    second.db.busy_timeout(Duration::ZERO).unwrap();
    assert_eq!(truncate(&second.db).0, 1);
    let (began, ready) = std::sync::mpsc::channel();
    let (resume, paused) = std::sync::mpsc::channel();
    let checkpoint = std::thread::scope(|scope| {
        let busy = scope.spawn(move || {
            stalled.query(|_, _| {
                began.send(()).unwrap();
                paused.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(550));
        let checkpoint = truncate(&second.db);
        resume.send(()).unwrap();
        assert_eq!(busy.join().unwrap().unwrap_err().code.get(), 6012);
        checkpoint
    });
    assert_eq!(checkpoint, (0, 0, 0));
    assert_eq!(untouched.has_project(PROJECT).unwrap_err().code.get(), 6012);
}

#[test]
fn retry_timer_start_in_another_catalog() {
    require_local_store!();
    // A new process gives this test sole control of the first timer start.
    if std::env::var_os("MF_FAIL_TIMER_ONCE").is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "store::tests::guards::retry_timer_start_in_another_catalog",
                "--nocapture",
            ])
            .env("MF_FAIL_TIMER_ONCE", "1")
            .status()
            .unwrap();
        assert!(result.success());
        return;
    }
    let a = Fixture::new();
    let b = Fixture::new();
    let mut first = open(&a);
    assert_eq!(first.snapshot().err().unwrap().code.get(), 6001);
    let mut second = open(&b);
    assert!(!second.snapshot().unwrap().has_project(PROJECT).unwrap());
    assert!(first.snapshot().is_ok());
}

#[test]
fn quota_and_free_space_are_checked_before_staging() {
    require_local_store!();
    let root = Fixture::new();
    let reopen = |quota| {
        let cfg = Config::new(Some(2.), Bytes::new(64), Bytes::new(quota)).unwrap();
        Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap()
    };
    let add = |store: &mut Store, data: &[u8]| {
        let spec = ObjectSpec {
            kind: ObjectType::BLOB,
            length: Bytes::new(data.len() as u64),
            expected: ObjectType::BLOB.id_of(data),
        };
        store.put(spec, data, spec.length)
    };
    let stored = |data: &[u8]| {
        let hex = ObjectType::BLOB.id_of(data).to_hex();
        let path = root.0.join("domains/1/b3-v1/objects").join(&hex[..2]);
        path.join(hex).exists()
    };
    // Each file takes its bytes and a fixed share of metadata.
    let quota = |files: u64, bytes| files * 1024 + bytes;
    let refused = |store: &mut Store, data: &[u8]| {
        assert_eq!(add(store, data).unwrap_err().code.get(), 6008);
        assert!(!stored(data) || data == b"abc");
    };
    // Bytes alone would fit. The metadata of the first object does not.
    refused(&mut reopen(1023 + 3), b"abc");
    let mut store = reopen(quota(3, 3 + 4 + 3));
    add(&mut store, b"abc").unwrap();
    add(&mut store, b"defg").unwrap();
    // Uncommitted bytes count as well. The same bytes again need room for
    // their staged copy alone and give it back.
    for _ in 0..3 {
        add(&mut store, b"abc").unwrap();
    }
    refused(&mut store, b"four");
    add(&mut store, b"hij").unwrap();
    refused(&mut store, b"abc");
    // Collection moves the bytes to the trash, where they are recoverable and
    // still count. Reopening measures the same use.
    assert_eq!(store.gc(1).unwrap(), 3);
    refused(&mut store, b"h");
    drop(store);
    let mut store = reopen(quota(3, 3 + 4 + 3));
    refused(&mut store, b"h");
    // The final sweep returns the use. An open upload counts until it ends.
    let trash = root.0.join("domains/1/trash/1");
    assert_eq!(std::fs::read_dir(&trash).unwrap().count(), 3);
    std::fs::remove_dir_all(&trash).unwrap();
    let upload = root.0.join("domains/1/incoming/open");
    std::fs::write(&upload, [0; 2000]).unwrap();
    refused(&mut store, b"h");
    std::fs::remove_file(upload).unwrap();
    add(&mut store, b"h").unwrap();
    // A sweep behind an open store is found before it refuses.
    assert_eq!(store.gc(2).unwrap(), 1);
    add(&mut store, b"i").unwrap();
    add(&mut store, b"j").unwrap();
    std::fs::remove_dir_all(root.0.join("domains/1/trash")).unwrap();
    add(&mut store, b"k").unwrap();
    // The quota permits this length, the disk does not.
    drop(store);
    let mut store = reopen(i64::MAX as u64);
    let huge = ObjectSpec {
        length: Bytes::new(1 << 62),
        ..blob()
    };
    let refused = store.put(huge, &b"abc"[..], huge.length).unwrap_err();
    assert_eq!(refused.code.get(), 6009);
}

#[test]
fn a_manifest_waits_for_its_checker() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let kind = ObjectType::MANIFEST;
    let data = b"second revision";
    let spec = ObjectSpec {
        kind,
        length: Bytes::new(data.len() as u64),
        expected: kind.id_of(data),
    };
    let refused = store.put(spec, &data[..], spec.length).unwrap_err();
    assert_eq!(refused.code.get(), 6002);
    assert!(!store.files.path(spec.expected).exists());
}
