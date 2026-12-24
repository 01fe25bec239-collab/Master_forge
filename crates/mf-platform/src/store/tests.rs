// Every platform runs the refusal check when durable file publication
// is unavailable. A refused store cannot establish a durability result.
macro_rules! require_local_store {
    () => {
        if !cfg!(any(target_os = "macos", target_os = "linux")) {
            let root = Fixture::new();
            let error = Store::open(&root.0, Grant::fixed(DOMAIN), config())
                .err()
                .unwrap();
            assert_eq!(error.code.get(), 6015);
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);
            eprintln!("Durability not checked: {error}");
            return;
        }
    };
}
mod crash;
pub(super) mod growth;
pub(super) mod room;
use super::*;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const DOMAIN: DomainId = DomainId::from_raw(1);
const BLOB_ID: &str = "7ea6588c4331c5c1dff7ad61c33a626209f2d55900301faa79c9611c3fb75ca2";

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn blob() -> ObjectSpec {
    ObjectSpec {
        kind: ObjectType::BLOB,
        length: Bytes::new(3),
        expected: ObjectId::from_bytes(std::array::from_fn(|i| {
            u8::from_str_radix(&BLOB_ID[i * 2..i * 2 + 2], 16).unwrap()
        })),
    }
}

#[test]
fn recorded_object_vector() {
    require_local_store!();
    let mut preimage = ObjectType::BLOB.header(3);
    preimage.extend_from_slice(b"abc");
    let hex: String = preimage.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "10000000000000006d662d6f626a6563742f3120626c6f620300000000000000616263"
    );
    let root = Fixture::new();
    let mut files = Files::open(&root.0, Grant::fixed(DOMAIN)).unwrap();
    let kept = files.put(blob(), &b"abc"[..], Bytes::new(3)).unwrap();
    assert_eq!(kept.id().to_hex(), BLOB_ID);
    assert_eq!(fs::read(files.path(kept.id())).unwrap(), b"abc");
}

fn kill_at(root: &Path, action: &str, point: &str) {
    static SLOT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "store::tests::killed_file", "--nocapture"])
        .env("MF_TEST_CUT", point)
        .env("MF_TEST_ACTION", action)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // wait() closes stdin before reaping. Keep the barrier open through SIGKILL.
    let barrier = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let marker = format!("\x1eMF-CUT:{point}\x1f");
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout)
            .lines()
            .map_while(std::result::Result::ok)
        {
            if line == marker {
                let _ = send.send(());
                break;
            }
        }
    });
    let reached = receive.recv_timeout(std::time::Duration::from_secs(20));
    // A missing marker must also terminate and reap the blocked child.
    let killed = child.kill();
    // A successful kill request can return before signal delivery. Keep
    // stdin open until wait confirms the child can no longer resume.
    if killed.is_err() {
        drop(barrier);
    }
    let status = child.wait().unwrap();
    reader.join().unwrap();
    assert!(
        reached.is_ok(),
        "writer missed {action}/{point}: {reached:?}, {status}"
    );
    killed.unwrap();
    #[cfg(unix)]
    assert_eq!(status.signal(), Some(9));
}

#[test]
fn killed_file() {
    require_local_store!();
    if let Ok(action) = std::env::var("MF_TEST_ACTION") {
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
        if action == "commit" {
            let mut store = Store::open(&root, Grant::fixed(DOMAIN), config()).unwrap();
            let body = put(&mut store);
            store
                .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
                .unwrap();
            panic!("commit missed cut");
        }
        if action == "grant" {
            room::child(&root);
            panic!("broker missed cut");
        }
        if action != "file" {
            crash::child(&root, &action);
            panic!("writer missed cut");
        }
        assert_eq!(action, "file");
        let mut files = Files::open(&root, Grant::fixed(DOMAIN)).unwrap();
        files.put(blob(), &b"abc"[..], Bytes::new(3)).unwrap();
        panic!("writer did not reach cut");
    }
    let root = Fixture::new();
    kill_at(&root.0, "file", "before rename");
    let files = Files::open(&root.0, Grant::fixed(DOMAIN)).unwrap();
    assert!(!files.path(blob().expected).try_exists().unwrap());
}

#[test]
fn typed_stream_limits_and_domain_isolation() {
    require_local_store!();
    let root = Fixture::new();
    let grant = Grant::fixed(DOMAIN);
    let mut files = Files::open(&root.0, grant).unwrap();
    assert!(Files::open(&root.0, grant).is_err());
    assert!(ObjectSpec::new("chunk", blob().length, blob().expected).is_err());
    let other_type = ObjectSpec {
        kind: ObjectType::MANIFEST,
        ..blob()
    };
    assert!(files.put(other_type, &b"abc"[..], Bytes::new(3)).is_err());
    for input in [&b"ab"[..], b"abcd", b"abd"] {
        assert!(files.put(blob(), input, Bytes::new(3)).is_err());
    }
    assert!(files.put(blob(), &b"abc"[..], Bytes::new(2)).is_err());
    assert!(!files.path(blob().expected).exists());
    let kept = files.put(blob(), &b"abc"[..], Bytes::new(3)).unwrap();
    let path = files.path(kept.id());
    drop(files);
    let mut other = Files::open(&root.0, Grant::fixed(DomainId::from_raw(2))).unwrap();
    let absent = other.verified(kept).unwrap_err();
    let local = other.put(blob(), &b"abc"[..], Bytes::new(3)).unwrap();
    assert_eq!(kept.id(), local.id());
    assert_ne!(path, other.path(local.id()));
    assert_eq!(other.verified(kept).unwrap_err(), absent);
    for bad in [&b"abd"[..], b"ab", b"abcd"] {
        fs::write(other.path(local.id()), bad).unwrap();
        assert!(other.verified(local).is_err());
        assert!(other.put(blob(), &b"abc"[..], Bytes::new(3)).is_err());
    }
    assert_eq!(fs::read(path).unwrap(), b"abc");
}

#[test]
fn publication_boundaries() {
    require_local_store!();
    let cuts = [
        "before stage",
        "after stage",
        "after write",
        "after sync",
        "before rename",
        "after rename",
        "after directory sync",
    ];
    let count = std::env::var("MF_STORE_KILLS")
        .map(|s| s.parse().unwrap())
        .unwrap_or(cuts.len());
    assert!(count >= cuts.len());
    for point in cuts.into_iter().cycle().take(count) {
        let root = Fixture::new();
        kill_at(&root.0, "file", point);
        let files = Files::open(&root.0, Grant::fixed(DOMAIN)).unwrap();
        let path = files.path(blob().expected);
        if matches!(point, "after rename" | "after directory sync") {
            assert_eq!(fs::read(path).unwrap(), b"abc");
        } else {
            assert!(!path.try_exists().unwrap());
        }
        assert_eq!(
            fs::read_dir(root.0.join("domains/1/incoming"))
                .unwrap()
                .count(),
            0
        );
    }
    eprintln!(
        "Checked {count} killed writes, including all {} publication cuts",
        cuts.len()
    );
}

/// Room for a few uploads on a volume with units of some kilobytes.
const QUOTA: u64 = 1 << 20;
fn config() -> Config {
    Config::new(
        Some(2.0),
        Bytes::new(64),
        Bytes::new(QUOTA),
        Bytes::new(1 << 30),
        Bytes::new(1 << 20),
    )
    .unwrap()
}

fn open(root: &Fixture) -> Store {
    Store::open(&root.0, Grant::fixed(DOMAIN), config()).unwrap()
}

const PROJECT: ProjectId = ProjectId::from_raw(10);

#[test]
fn catalog_and_snapshot() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    assert!(Store::open(&root.0, Grant::fixed(DOMAIN), config()).is_err());
    let mode: String = store
        .db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    assert!(
        store
            .db
            .execute("INSERT INTO project VALUES(10, 999, 10, 'bad', 1)", [])
            .is_err()
    );
    let old = store.snapshot().unwrap();
    store.create_project(PROJECT).unwrap();
    assert!(!old.has_project(PROJECT).unwrap());
    assert!(store.snapshot().unwrap().has_project(PROJECT).unwrap());
    assert!(store.create_project(PROJECT).is_err());
    drop(store);
    assert!(
        open(&root)
            .snapshot()
            .unwrap()
            .has_project(PROJECT)
            .unwrap()
    );
}

#[test]
fn reader_age_is_required_and_enforced() {
    require_local_store!();
    for age in [
        None,
        Some(0.),
        Some(-1.),
        Some(f64::INFINITY),
        Some(f64::NAN),
    ] {
        assert!(
            Config::new(
                age,
                Bytes::new(64),
                Bytes::new(4096),
                Bytes::new(1 << 30),
                Bytes::new(1 << 20)
            )
            .is_err()
        );
    }
    let root = Fixture::new();
    let mut store = open(&root);
    let now = std::sync::Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
    let control = now.clone();
    store.clock = std::sync::Arc::new(move || *control.lock().unwrap());
    let old = store.snapshot().unwrap();
    *now.lock().unwrap() += std::time::Duration::from_secs(2);
    assert!(!old.has_project(PROJECT).unwrap());
    *now.lock().unwrap() += std::time::Duration::from_nanos(1);
    assert!(old.has_project(PROJECT).is_err());
    assert!(store.snapshot().unwrap().has_project(PROJECT).is_ok());
}

fn put(store: &mut Store) -> VerifiedObject {
    store.put(blob(), &b"abc"[..], blob().length).unwrap()
}
fn change(object: VerifiedObject, n: u128) -> Change<'static> {
    Change {
        request: RequestId::from_raw(n),
        revision_type: RevisionType::Report,
        license_id: "fixture",
        body: object,
        dependencies: &[],
        air: None,
        discovery: None,
    }
}
fn seeded(root: &Fixture) -> Store {
    let mut store = open(root);
    store.create_project(PROJECT).unwrap();
    store
}

#[test]
fn expected_head_and_replay() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    let old = store.snapshot().unwrap();
    assert!(store.commit(PROJECT, None, change(body, 1)).is_err());
    let head = store
        .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
        .unwrap();
    assert_eq!(old.head(PROJECT).unwrap(), Head::EMPTY);
    assert!(
        store
            .commit(PROJECT, Some(Head::EMPTY), change(body, 2))
            .is_err()
    );
    assert_eq!(
        store
            .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
            .unwrap(),
        head
    );
    assert!(store.commit(PROJECT, Some(head), change(body, 1)).is_err());
    assert_eq!(store.snapshot().unwrap().head(PROJECT).unwrap(), head);
    assert_eq!(head.generation, 1);
}

#[test]
fn reject_non_durable() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    fs::remove_file(store.files.path(body.id())).unwrap();
    assert!(
        store
            .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
            .is_err()
    );
    assert!(store.pin(body).is_err());
    assert_eq!(
        store.snapshot().unwrap().head(PROJECT).unwrap(),
        Head::EMPTY
    );
}

#[test]
fn reject_foreign_and_mistyped() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    let mut bad = body;
    bad.spec.kind = ObjectType::MANIFEST;
    assert!(
        store
            .commit(PROJECT, Some(Head::EMPTY), change(bad, 1))
            .is_err()
    );
    drop(store);
    let mut other = Store::open(&root.0, Grant::fixed(DomainId::from_raw(2)), config()).unwrap();
    other.create_project(PROJECT).unwrap();
    put(&mut other);
    assert!(
        other
            .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
            .is_err()
    );
}

#[test]
fn killed_before_commit_leaves_orphan() {
    require_local_store!();
    let root = Fixture::new();
    drop(seeded(&root));
    kill_at(&root.0, "commit", "before commit");
    let mut store = open(&root);
    assert_eq!(fs::read(store.files.path(blob().expected)).unwrap(), b"abc");
    assert_eq!(
        store.snapshot().unwrap().head(PROJECT).unwrap(),
        Head::EMPTY
    );
    for table in [
        "object", "artifact", "revision", "head", "event", "outbox", "receipt",
    ] {
        assert_eq!(
            store
                .db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    assert_eq!(store.gc(1).unwrap(), 1);
    assert!(!store.files.path(blob().expected).exists());
}

#[test]
fn segment_contract() {
    require_local_store!();
    use mf_types::segment::{SealRequest, SegmentError::*, SegmentStore, examples::*};
    let root = Fixture::new();
    let mut store = open(&root);
    let mut handles = std::collections::HashMap::new();
    for (i, &(call, answer)) in SCRIPT.iter().enumerate() {
        match call {
            Call::Seal(request, bytes) | Call::SealWrongId(request, bytes) => {
                let expected = match call {
                    Call::SealWrongId(..) => segment_id(),
                    _ => ObjectType::AIR_SEGMENT.id_of(bytes),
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
                        if i == n {
                            assert!(!handles.values().any(|v| *v == handle));
                            handles.insert(n, handle);
                        } else {
                            assert_eq!(handles[&n], handle);
                        }
                    }
                    Answer::Conflict => assert_eq!(result, Err(Conflict { request })),
                    Answer::TooLarge => assert_eq!(
                        result,
                        Err(TooLarge {
                            limit: LIMIT,
                            size: Bytes::new(65)
                        })
                    ),
                    Answer::DigestMismatch => assert_eq!(
                        result,
                        Err(DigestMismatch {
                            expected,
                            actual: ObjectType::AIR_SEGMENT.id_of(DAMAGED)
                        })
                    ),
                    _ => panic!(),
                }
            }
            Call::Read(n) => match answer {
                Answer::Bytes(b) => {
                    assert_eq!(SegmentStore::read(&store, &handles[&n]).unwrap(), b)
                }
                Answer::Released => {
                    assert_eq!(SegmentStore::read(&store, &handles[&n]), Err(Released))
                }
                _ => panic!(),
            },
            Call::Release(n) => assert_eq!(
                SegmentStore::release(&mut store, handles[&n]),
                if answer == Answer::Done {
                    Ok(())
                } else {
                    assert_eq!(answer, Answer::Released);
                    Err(Released)
                }
            ),
        }
        drop(store);
        store = open(&root);
    }
    assert_eq!(store.gc(1).unwrap(), 1);
}

#[test]
fn read_ranges_grants_and_corruption() {
    require_local_store!();
    use std::io::Read;
    let root = Fixture::new();
    let mut store = open(&root);
    let body = put(&mut store);
    let pin = store.pin(body).unwrap();
    let grant = Grant::fixed(DOMAIN);
    let narrow = grant.restrict(body.id(), 1..2).unwrap();
    let mut data = Vec::new();
    store
        .read(body, 1..2, narrow)
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, b"b");
    assert!(store.read(body, 0..2, narrow).is_err());
    assert!(store.read(body, 0..4, grant).is_err());
    assert!(store.map_whole(pin.backing(), narrow).is_err());
    let mut file = store.map_whole(pin.backing(), grant).unwrap();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"abc");
    assert_eq!(store.gc(1).unwrap(), 0);
    for bad in [&b"ab"[..], b"abX"] {
        fs::write(store.files.path(body.id()), bad).unwrap();
        assert!(store.read(body, 0..1, grant).is_err());
        assert!(store.map_whole(pin.backing(), grant).is_err());
    }
    store.release(pin).unwrap();
    assert!(store.release(pin).is_err());
}

#[test]
fn segment_damage_and_foreign_handle() {
    require_local_store!();
    use mf_types::segment::{
        SealRequest, SegmentError::*, SegmentHandle, SegmentStore, examples::*,
    };
    let root = Fixture::new();
    let mut store = open(&root);
    let request = SealRequest {
        request: R1,
        bytes: SEGMENT,
        expected: segment_id(),
    };
    let first = store.seal(request).unwrap();
    let unknown = SegmentHandle::new(first.id(), first.pin() ^ 1);
    assert_eq!(SegmentStore::read(&store, &unknown), Err(UnknownHandle));
    assert_eq!(
        SegmentStore::release(&mut store, unknown),
        Err(UnknownHandle)
    );
    let path = store.files.path(first.id());
    for bad in [DAMAGED, &SEGMENT[..SEGMENT.len() - 1]] {
        fs::write(&path, bad).unwrap();
        assert_eq!(
            SegmentStore::read(&store, &first),
            Err(Damaged { id: first.id() })
        );
        assert_eq!(store.seal(request), Err(Damaged { id: first.id() }));
    }
    drop(store);
    let mut other = Store::open(&root.0, Grant::fixed(DomainId::from_raw(2)), config()).unwrap();
    let second = other.seal(request).unwrap();
    assert_eq!(SegmentStore::read(&other, &first), Err(UnknownHandle));
    assert_eq!(SegmentStore::release(&mut other, first), Err(UnknownHandle));
    assert_eq!(SegmentStore::read(&other, &second).unwrap(), SEGMENT);
}

#[test]
fn reject_type_on_read() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let mut body = put(&mut store);
    body.spec.kind = ObjectType::MANIFEST;
    assert!(store.read(body, 0..3, Grant::fixed(DOMAIN)).is_err());
}

#[test]
fn reject_domain_on_read() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    let object = put(&mut store);
    drop(store);
    let other = Grant::fixed(DomainId::from_raw(2));
    let mut store = Store::open(&root.0, other, config()).unwrap();
    let local = put(&mut store);
    assert!(store.read(object, 0..3, other).is_err());
    assert!(store.read(local, 0..3, Grant::fixed(DOMAIN)).is_err());
}

fn downgrade_fixture(root: &Fixture) {
    let db = rusqlite::Connection::open(root.0.join("catalog.sqlite")).unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=OFF; BEGIN; DROP TABLE identity_decision; DROP TABLE execution_index;
        DROP INDEX by_digest; DROP INDEX descend; DROP INDEX runs_by_arch;
        DROP INDEX tagged; DROP INDEX ranges; DROP INDEX receipt_event; PRAGMA user_version=1;",
    )
    .unwrap();
    for table in ["domain", "artifact", "revision", "grant_record"] {
        let ddl = migration::definitions(migration::STEPS[0])
            .find(|s| s.starts_with(&format!("CREATE TABLE {table} (")))
            .unwrap();
        migration::rebuild(&db, &ddl).unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
}

#[test]
fn migrate_with_reader_and_refuse_unknown_version() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    let old = store
        .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
        .unwrap();
    drop(store);
    downgrade_fixture(&root);
    let reader = rusqlite::Connection::open_with_flags(
        root.0.join("catalog.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let old_head = || {
        assert_eq!(
            reader
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        reader
            .query_row("SELECT generation FROM head", [], |r| r.get::<_, i64>(0))
            .unwrap() as u64
    };
    assert_eq!(old_head(), old.generation);
    let mut store = open(&root);
    let current = store.commit(PROJECT, Some(old), change(body, 2)).unwrap();
    assert_eq!(old_head(), old.generation);
    assert_eq!(store.snapshot().unwrap().head(PROJECT).unwrap(), current);
    store.db.pragma_update(None, "user_version", 999).unwrap();
    drop(store);
    assert!(Store::open(&root.0, Grant::fixed(DOMAIN), config()).is_err());
    assert_eq!(old_head(), old.generation);
}

#[test]
fn invalid_migration_preserves_old_version() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    let head = store
        .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
        .unwrap();
    drop(store);
    downgrade_fixture(&root);
    let db = rusqlite::Connection::open(root.0.join("catalog.sqlite")).unwrap();
    db.execute(
        "INSERT INTO receipt SELECT project,x'01',revision,seq FROM receipt",
        [],
    )
    .unwrap();
    db.execute_batch("BEGIN; SELECT * FROM head;").unwrap();
    assert!(Store::open(&root.0, Grant::fixed(DOMAIN), config()).is_err());
    assert_eq!(
        db.query_row("SELECT generation FROM head", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        head.generation as i64
    );
    db.execute_batch("COMMIT").unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='receipt_event'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn migration_validation_rolls_back_invalid_references() {
    require_local_store!();
    let root = Fixture::new();
    drop(seeded(&root));
    downgrade_fixture(&root);
    let db = rusqlite::Connection::open(root.0.join("catalog.sqlite")).unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO outbox VALUES(1,1);")
        .unwrap();
    assert!(Store::open(&root.0, Grant::fixed(DOMAIN), config()).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='receipt_event'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn bounded_discovery_and_lineage() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    let identity = AirIdentity {
        ordered_root: SemDigest::from_bytes([9; 32]),
    };
    let keys = Discovery {
        execution: [7; 32],
        subject: [8; 32],
        workload: [9; 32],
    };
    let mut head = Head::EMPTY;
    for i in 1..=3 {
        let mut request = change(body, i);
        request.revision_type = RevisionType::Architecture;
        request.air = Some(identity);
        request.discovery = Some(keys);
        head = store.commit(PROJECT, Some(head), request).unwrap();
    }
    let view = store.snapshot().unwrap();
    let one = RevisionId::from_raw(1);
    let two = RevisionId::from_raw(2);
    let three = RevisionId::from_raw(3);
    assert_eq!(view.revision(PROJECT, one).unwrap(), (body, Some(identity)));
    assert_eq!(view.children(PROJECT, one, None, 1).unwrap(), vec![two]);
    assert!(view.children(PROJECT, one, None, 0).is_err());
    for filter in [
        Filter::Execution(keys.execution),
        Filter::Subject(keys.subject),
        Filter::Workload(keys.workload),
    ] {
        assert_eq!(
            view.discover(PROJECT, filter, None, 2).unwrap(),
            vec![one, two]
        );
        assert_eq!(
            view.discover(PROJECT, filter, Some(two), 2).unwrap(),
            vec![three]
        );
        assert!(view.discover(PROJECT, filter, None, 0).is_err());
    }
    assert!(
        view.discover(PROJECT, Filter::Subject([0; 32]), None, 1)
            .unwrap()
            .is_empty()
    );
    let mut req = change(body, 4);
    req.revision_type = RevisionType::Architecture;
    req.air = Some(AirIdentity {
        ordered_root: SemDigest::from_bytes([1; 32]),
    });
    assert!(store.commit(PROJECT, Some(head), req).is_err());
    assert_eq!(store.snapshot().unwrap().head(PROJECT).unwrap(), head);
    assert_eq!(store.gc(3).unwrap(), 0);
    for (query, index) in [
        (
            "SELECT child FROM edge WHERE project=1 AND parent=1 ORDER BY child LIMIT 1",
            "descend",
        ),
        (
            "SELECT revision FROM execution_index WHERE project=1 AND subject=x'00' ORDER BY revision LIMIT 2",
            "by_subject",
        ),
    ] {
        let plan: String = store
            .db
            .query_row(&format!("EXPLAIN QUERY PLAN {query}"), [], |r| r.get(3))
            .unwrap();
        assert!(plan.contains(index), "{plan}");
    }
}

mod guards;
mod lifecycle;
mod metadata;
pub(super) mod publication;
mod segments;

#[test]
fn catalog_kinds_do_not_mix() {
    require_local_store!();
    let plain = Fixture::new();
    let managed = Fixture::new();
    let normal = |p: &Path| Store::open(p, Grant::fixed(DOMAIN), config());
    let writer = |p: &Path| Store::managed(p, DOMAIN, config());
    drop(normal(&plain.0).unwrap());
    drop(writer(&managed.0).unwrap());
    assert!(normal(&managed.0).is_err());
    assert!(writer(&plain.0).is_err());
    drop(normal(&plain.0).unwrap());
    drop(writer(&managed.0).unwrap());
}
