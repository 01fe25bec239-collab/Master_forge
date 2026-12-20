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
    let _barrier = child.stdin.take().unwrap();
    let reached = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .any(|line| line.unwrap() == "at cut");
    if reached {
        child.kill().unwrap();
    }
    let status = child.wait().unwrap();
    assert!(reached, "writer missed {action}/{point}: {status}");
    assert_eq!(status.signal(), Some(9));
}

#[test]
fn killed_file() {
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

fn config() -> Config {
    Config::new(Some(2.0), Bytes::new(64)).unwrap()
}

fn open(root: &Fixture) -> Store {
    Store::open(&root.0, Grant::fixed(DOMAIN), config()).unwrap()
}

const PROJECT: ProjectId = ProjectId::from_raw(10);

#[test]
fn catalog_and_snapshot() {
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
    for age in [
        None,
        Some(0.),
        Some(-1.),
        Some(f64::INFINITY),
        Some(f64::NAN),
    ] {
        assert!(Config::new(age, Bytes::new(64)).is_err());
    }
    let root = Fixture::new();
    let mut store = open(&root);
    let now = std::rc::Rc::new(std::cell::Cell::new(std::time::Instant::now()));
    let control = now.clone();
    store.clock = std::rc::Rc::new(move || control.get());
    let old = store.snapshot().unwrap();
    now.set(now.get() + std::time::Duration::from_secs(2));
    assert!(!old.has_project(PROJECT).unwrap());
    now.set(now.get() + std::time::Duration::from_nanos(1));
    assert!(old.has_project(PROJECT).is_err());
    assert!(store.snapshot().unwrap().has_project(PROJECT).is_ok());
}
