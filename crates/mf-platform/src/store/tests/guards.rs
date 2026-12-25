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
        let cfg = Config::new(
            Some(2.),
            Bytes::new(64),
            Bytes::new(quota),
            Bytes::new(1 << 30),
            Bytes::new(1 << 20),
        )
        .unwrap();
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
    let cfg = Config::new(
        Some(0.5),
        Bytes::new(64),
        Bytes::new(4096),
        Bytes::new(1 << 30),
        Bytes::new(1 << 20),
    )
    .unwrap();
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
    let cfg = Config::new(
        Some(0.2),
        Bytes::new(64),
        Bytes::new(4096),
        Bytes::new(1 << 30),
        Bytes::new(1 << 20),
    )
    .unwrap();
    let mut first = Store::open(&a.0, Grant::fixed(DOMAIN), cfg.clone()).unwrap();
    let mut second = Store::open(&b.0, Grant::fixed(DOMAIN), cfg).unwrap();
    let now = std::sync::Arc::new(std::sync::Mutex::new(Instant::now()));
    for store in [&mut first, &mut second] {
        let control = now.clone();
        store.clock = std::sync::Arc::new(move || *control.lock().unwrap());
    }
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
                paused.recv_timeout(Duration::from_secs(30)).unwrap();
                Ok(())
            })
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        // Both readers are too old now, and one of them is inside its query.
        // The timer of this process releases the other one.
        *now.lock().unwrap() += Duration::from_secs(1);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut checkpoint = truncate(&second.db);
        while checkpoint.0 != 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            checkpoint = truncate(&second.db);
        }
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

fn upload(store: &mut Store, data: &[u8]) -> Result<VerifiedObject> {
    let spec = ObjectSpec {
        kind: ObjectType::BLOB,
        length: Bytes::new(data.len() as u64),
        expected: ObjectType::BLOB.id_of(data),
    };
    store.put(spec, data, spec.length)
}
fn quota(root: &Fixture, bytes: u64) -> Store {
    let cfg = Config::new(
        Some(2.),
        Bytes::new(64),
        Bytes::new(bytes),
        Bytes::new(1 << 30),
        Bytes::new(1 << 20),
    )
    .unwrap();
    Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap()
}

#[test]
fn the_quota_counts_allocated_storage() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = quota(&root, i64::MAX as u64);
    let unit = mf_os::storage_unit(&root.0).unwrap();
    let held = |path: &Path| mf_os::allocated(&fs::metadata(path).unwrap()).unwrap();
    // One byte takes a whole unit, and one byte more than a unit takes two.
    let long = vec![7; unit as usize + 1];
    let mut before = store.files.measure().unwrap();
    for (data, units) in [(&b"a"[..], 1), (&long, 2)] {
        let object = upload(&mut store, data).unwrap();
        let path = store.files.path(object.id());
        assert!(held(&path) >= units * unit);
        // The sum kept from upload to upload equals a new measure.
        let after = store.files.measure().unwrap();
        assert_eq!(store.files.used, Some(after));
        assert!(after >= before + units * unit);
        before = after;
        // Known bytes leave nothing behind.
        upload(&mut store, data).unwrap();
        assert_eq!(store.files.used, Some(after));
    }
    // A long file with no storage behind it takes none.
    let hole = root.0.join("domains/1/incoming/hole");
    fs::File::create(&hole).unwrap().set_len(1 << 30).unwrap();
    assert_eq!(store.files.measure().unwrap(), before + held(&hole));
    assert!(held(&hole) < 1 << 30);
}

#[test]
fn more_storage_than_reserved_is_refused_before_publication() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let before = store.files.measure().unwrap();
    store.files.reserve(blob(), QUOTA).unwrap();
    // As if the volume had taken all of the room for the staged bytes.
    store.files.used = Some(QUOTA);
    let refused = store.files.put(blob(), &b"abc"[..], blob().length);
    assert_eq!(refused.unwrap_err().code.get(), 6008);
    assert!(!store.files.path(blob().expected).exists());
    assert_eq!(store.files.measure().unwrap(), before);
    assert_eq!(store.files.used, None);
    upload(&mut store, b"abc").unwrap();
}

#[test]
fn quota_and_free_space_are_checked_before_staging() {
    require_local_store!();
    let root = Fixture::new();
    drop(open(&root));
    let unit = mf_os::storage_unit(&root.0).unwrap();
    // One unit for the bytes and one for each of the four folders.
    let growth = 5 * unit;
    let used = || {
        let store = quota(&root, i64::MAX as u64);
        store.files.measure().unwrap()
    };
    let refused = |store: &mut Store, data: &[u8]| {
        let there = store.files.path(ObjectType::BLOB.id_of(data)).exists();
        assert_eq!(upload(store, data).unwrap_err().code.get(), 6008);
        let after = store.files.path(ObjectType::BLOB.id_of(data)).exists();
        assert_eq!(after, there);
    };
    let enough = used() + growth;
    refused(&mut quota(&root, enough - 1), b"abc");
    upload(&mut quota(&root, enough), b"abc").unwrap();
    // Uncommitted bytes count as well. The same bytes again need room for
    // their staged copy alone and give it back.
    let enough = used() + growth;
    refused(&mut quota(&root, enough - 1), b"abc");
    let mut store = quota(&root, enough);
    for _ in 0..3 {
        upload(&mut store, b"abc").unwrap();
    }
    upload(&mut store, b"defg").unwrap();
    refused(&mut store, b"hij");
    // Collection moves the bytes to the trash, where they are recoverable and
    // still count. Reopening measures the same use.
    assert_eq!(store.gc(1).unwrap(), 2);
    refused(&mut store, b"h");
    drop(store);
    let mut store = quota(&root, enough);
    refused(&mut store, b"h");
    // The final sweep returns the use, and an open store finds it before it
    // refuses. An open upload counts until it ends.
    let trash = root.0.join("domains/1/trash");
    assert_eq!(fs::read_dir(trash.join("1")).unwrap().count(), 2);
    fs::remove_dir_all(&trash).unwrap();
    let open = root.0.join("domains/1/incoming/open");
    fs::write(&open, vec![1; 2 * unit as usize]).unwrap();
    refused(&mut store, b"h");
    fs::remove_file(open).unwrap();
    upload(&mut store, b"h").unwrap();
    // The quota permits this length, the disk does not.
    drop(store);
    let mut store = quota(&root, i64::MAX as u64);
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
