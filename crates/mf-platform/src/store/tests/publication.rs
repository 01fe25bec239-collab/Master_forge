use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;

thread_local! {
    static EVENTS: RefCell<Vec<PathBuf>> = const {RefCell::new(Vec::new())};
}

pub(in crate::store) fn record(path: &Path) {
    EVENTS.with_borrow_mut(|events| events.push(path.to_owned()));
}

fn assert_order(bucket: &Path, start: usize, end: &str) {
    EVENTS.with_borrow(|events| {
        let events = &events[start..];
        let last = events.iter().position(|e| e == Path::new(end)).unwrap();
        assert!(
            events[..last].iter().any(|e| e == bucket),
            "missing sync before {end}: {events:?}"
        );
    });
}

#[test]
fn bucket_sync_after_rename() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let obj = put(&mut store);
    let path = store.files.path(obj.id());
    let start = EVENTS.with_borrow(|events| {
        events
            .iter()
            .position(|e| e == Path::new("after rename"))
            .unwrap()
            + 1
    });
    EVENTS.with_borrow(|events| {
        let written = events
            .iter()
            .position(|e| e == Path::new("after write"))
            .unwrap();
        let rename = events
            .iter()
            .position(|e| e == Path::new("before rename"))
            .unwrap();
        assert!(
            events[written + 1..rename]
                .iter()
                .any(|e| e.ends_with("pending"))
        );
    });
    assert_order(path.parent().unwrap(), start, "after directory sync");
}

#[test]
fn reused_after_interrupted_rename() {
    require_local_store!();
    for pin in [false, true] {
        let root = Fixture::new();
        let mut store = seeded(&root);
        let obj = put(&mut store);
        assert_eq!(store.gc(1).unwrap(), 1);
        drop(store);
        kill_at(&root.0, "file", "after rename");
        let mut store = open(&root);
        EVENTS.with_borrow_mut(Vec::clear);
        if pin {
            store.pin(obj).unwrap();
        } else {
            store
                .commit(PROJECT, Some(Head::EMPTY), change(obj, 1))
                .unwrap();
        }
        assert_order(
            store.files.path(obj.id()).parent().unwrap(),
            0,
            "before object",
        );
    }
}

#[test]
fn upload_directories_are_unique() {
    require_local_store!();
    let root = Fixture::new();
    let incoming = root.0.join("domains/1/incoming");
    let mut names = std::collections::HashSet::new();
    for _ in 0..2 {
        kill_at(&root.0, "file", "after stage");
        let mut dirs = fs::read_dir(&incoming).unwrap();
        let entry = dirs.next().unwrap().unwrap();
        assert!(entry.file_type().unwrap().is_dir());
        assert!(dirs.next().is_none());
        let name = entry.file_name().into_string().unwrap();
        assert_eq!(name.len(), 36);
        assert_eq!(&name[14..15], "4");
        assert!(names.insert(name));
        drop(open(&root));
        assert_eq!(fs::read_dir(&incoming).unwrap().count(), 0);
    }
}

thread_local! {
    static FAIL_SYNC: RefCell<VecDeque<(PathBuf,usize)>> = const { RefCell::new(VecDeque::new()) };
}

pub(super) fn fail_sync(path: &Path) {
    fail_nth_sync(path, 1);
}

pub(super) fn fail_nth_sync(path: &Path, n: usize) {
    FAIL_SYNC.with_borrow_mut(|target| {
        assert!(target.is_empty());
        target.push_back((path.to_owned(), n));
    });
}

// Feed an unsyncable descriptor to the actual syscall once. Skipping
// sync_all then makes the operation succeed and the failure tests turn red.
#[cfg(unix)]
pub(in crate::store) fn sync_target(file: fs::File, path: &Path) -> fs::File {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    FAIL_SYNC.with_borrow_mut(|target| {
        let Some((p, left)) = target.front_mut() else {
            return file;
        };
        // The generated UUID is the directory immediately under incoming.
        let upload = p == Path::new("current upload")
            && path.parent().is_some_and(|dir| dir.ends_with("incoming"));
        if upload || path.ends_with(&*p) {
            *left -= 1;
            if *left > 0 {
                return file;
            }
            target.pop_front();
            record(Path::new("injected sync fault"));
            let (socket, _) = UnixStream::pair().unwrap();
            return fs::File::from(OwnedFd::from(socket));
        }
        file
    })
}

#[test]
fn stage_sync_failure_prevents_rename() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    fail_sync(Path::new("pending"));
    assert_eq!(
        store
            .put(blob(), &b"abc"[..], blob().length)
            .unwrap_err()
            .code
            .get(),
        6001
    );
    assert!(!store.files.path(blob().expected).exists());
    assert_eq!(
        fs::read_dir(root.0.join("domains/1/incoming"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn bucket_sync_failure_prevents_publication() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let dest = store.files.path(blob().expected);
    for _ in 0..2 {
        fail_sync(dest.parent().unwrap());
        assert_eq!(
            store
                .put(blob(), &b"abc"[..], blob().length)
                .unwrap_err()
                .code
                .get(),
            6001
        );
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
    }
    assert_eq!(store.gc(1).unwrap(), 1);
}

#[test]
fn bucket_sync_failure_prevents_registration() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let obj = put(&mut store);
    let path = store.files.path(obj.id());
    let spec = ObjectSpec {
        expected: ObjectType::BLOB.id_of(b"xyz"),
        ..blob()
    };
    let other = store.put(spec, &b"xyz"[..], spec.length).unwrap();
    let before = store.db.total_changes();
    fail_sync(path.parent().unwrap());
    assert_eq!(store.pin(obj).unwrap_err().code.get(), 6001);
    for (body, dependencies) in [(obj, &[][..]), (other, &[obj][..])] {
        fail_sync(path.parent().unwrap());
        let req = Change {
            dependencies,
            ..change(body, 1)
        };
        assert_eq!(
            store
                .commit(PROJECT, Some(Head::EMPTY), req)
                .unwrap_err()
                .code
                .get(),
            6001
        );
    }
    assert_eq!(store.db.total_changes(), before);
    assert_eq!(
        store.snapshot().unwrap().head(PROJECT).unwrap(),
        Head::EMPTY
    );
}

pub(super) fn clear_fault() -> bool {
    FAIL_SYNC.with_borrow_mut(|target| !std::mem::take(target).is_empty())
}

pub(super) fn reset_events() {
    EVENTS.with_borrow_mut(Vec::clear);
}

pub(super) fn assert_incoming_after_fault(incoming: &Path) {
    let incoming = incoming.canonicalize().unwrap();
    EVENTS.with_borrow(|events| {
        let failure = events
            .iter()
            .position(|e| e == Path::new("injected sync fault"))
            .unwrap();
        assert!(
            events[failure + 1..].contains(&incoming),
            "missing incoming sync after failed upload cleanup: {events:?}"
        );
    });
}

pub(super) fn then_fail_sync(path: &Path) {
    FAIL_SYNC.with_borrow_mut(|queue| {
        assert!(!queue.is_empty());
        queue.push_back((path.to_owned(), 1));
    });
}

pub(super) fn assert_aborted_at(point: &str) {
    EVENTS.with_borrow(|events| {
        assert!(
            events.contains(&PathBuf::from(format!("before {point}"))),
            "never reached {point}: {events:?}"
        );
        assert!(
            !events.contains(&PathBuf::from(format!("after {point}"))),
            "passed {point}: {events:?}"
        );
    });
}

pub(super) fn assert_sync_count(path: &Path, expected: usize) {
    EVENTS.with_borrow(|events| {
        assert_eq!(
            events.iter().filter(|e| e.as_path() == path).count(),
            expected,
            "sync count for {path:?}: {events:?}"
        );
    });
}
