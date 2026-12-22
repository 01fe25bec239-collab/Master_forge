use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;

thread_local! {
    static READ_ONLY_AT: RefCell<Option<(&'static str, PathBuf)>> = const { RefCell::new(None) };
    // Storage that folders take at one step, as another volume would. The name
    // `*` stands for every entry of its folder.
    static GROWTH: RefCell<Vec<(&'static str, PathBuf, u64)>> = const { RefCell::new(Vec::new()) };
    static EVENTS: RefCell<Vec<PathBuf>> = const {RefCell::new(Vec::new())};
}

pub(in crate::store) fn record(path: &Path) {
    READ_ONLY_AT.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_some_and(|(point, _)| path == Path::new(point))
        {
            let (_, bucket) = slot.take().unwrap();
            let mut permissions = fs::metadata(&bucket).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(bucket, permissions).unwrap();
        }
    });
    EVENTS.with_borrow_mut(|events| events.push(path.to_owned()));
}

// Deny changes only at the requested step, and restore the fixture even
// if the operation panics while the bucket is read-only.
pub(super) fn with_read_only_bucket<T>(
    bucket: &Path,
    point: &'static str,
    operation: impl FnOnce() -> T,
) -> T {
    struct Restore<'a>(&'a Path, fs::Permissions);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            READ_ONLY_AT.take();
            fs::set_permissions(self.0, self.1.clone()).unwrap();
        }
    }

    fs::create_dir_all(bucket).unwrap();
    let _restore = Restore(bucket, fs::metadata(bucket).unwrap().permissions());
    assert!(
        READ_ONLY_AT
            .replace(Some((point, bucket.to_owned())))
            .is_none()
    );
    let result = operation();
    assert!(READ_ONLY_AT.take().is_none(), "never reached {point}");
    result
}

pub(in crate::store) fn growth(path: &Path) -> u64 {
    let reached = |point| EVENTS.with_borrow(|events| events.iter().any(|e| e == Path::new(point)));
    GROWTH.with_borrow(|slots| {
        let grown = slots.iter().filter(|(point, folder, _)| {
            (path == folder || folder.ends_with("*") && path.parent() == folder.parent())
                && reached(*point)
        });
        grown.map(|(_, _, bytes)| bytes).sum()
    })
}

#[test]
fn folder_growth_beyond_the_quota_is_refused() {
    require_local_store!();
    let bucket = |files: &Files| files.path(blob().expected).parent().unwrap().to_owned();
    let incoming = |files: &Files| files.objects.ancestors().nth(2).unwrap().join("incoming");
    type Folder<'a> = &'a dyn Fn(&Files) -> PathBuf;
    let cases: [(&'static str, Folder); 4] = [
        ("after stage", &incoming),
        ("before rename", &|files| files.objects.clone()),
        ("after rename", &bucket),
        ("after directory sync", &incoming),
    ];
    for (point, folder) in cases {
        let root = Fixture::new();
        let mut store = open(&root);
        let before = store.files.measure().unwrap();
        // The reservation expects one unit for each folder. This one takes more.
        for (growth, fits) in [(QUOTA, false), (QUOTA / 2, true)] {
            EVENTS.with_borrow_mut(Vec::clear);
            GROWTH.set(vec![(point, folder(&store.files), growth)]);
            let result = store.put(blob(), &b"abc"[..], blob().length);
            GROWTH.take();
            assert_eq!(store.files.path(blob().expected).exists(), fits, "{point}");
            if fits {
                result.unwrap();
                assert!(store.files.used.unwrap() >= before + growth, "{point}");
            } else {
                assert_eq!(result.unwrap_err().code.get(), 6008, "{point}");
                assert_eq!(store.files.used, None);
                assert_eq!(store.files.measure().unwrap(), before, "{point}");
            }
        }
    }
}

#[test]
fn the_highest_use_of_one_upload_stays_in_the_quota() {
    require_local_store!();
    let half = QUOTA / 2;
    // The open upload and the bucket fit one at a time and not together. The
    // upload folder is gone again when the call ends.
    for (point, known) in [
        ("after sync", false),
        ("before rename", false),
        ("after rename", false),
        ("after directory sync", true),
    ] {
        let root = Fixture::new();
        let mut store = open(&root);
        if known {
            put(&mut store);
        }
        let dest = store.files.path(blob().expected);
        let bucket = dest.parent().unwrap().to_owned();
        let upload = bucket.ancestors().nth(3).unwrap().join("incoming/*");
        let before = store.files.measure().unwrap();
        for growth in [
            vec![("after stage", upload.clone(), half)],
            vec![(point, bucket.clone(), half)],
            vec![
                ("after stage", upload.clone(), half),
                (point, bucket.clone(), half),
            ],
        ] {
            let fits = growth.len() == 1;
            EVENTS.with_borrow_mut(Vec::clear);
            GROWTH.set(growth);
            let result = store.put(blob(), &b"abc"[..], blob().length);
            let events = EVENTS.take();
            GROWTH.take();
            if fits {
                result.unwrap();
                if !known {
                    fs::remove_dir_all(&bucket).unwrap();
                    store.files.used = None;
                }
                continue;
            }
            assert_eq!(result.unwrap_err().code.get(), 6008, "{point}");
            // Nothing stays behind, and a use known too high publishes nothing.
            assert_eq!(dest.exists(), known, "{point}");
            assert_eq!(store.files.used, None);
            assert_eq!(store.files.measure().unwrap(), before, "{point}");
            let renamed = events.iter().any(|e| e == Path::new("after rename"));
            assert_eq!(renamed, point.ends_with("rename"), "{point}");
        }
        put(&mut store);
    }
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
    #[cfg(unix)]
    static UPLOAD: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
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
    // Remember the exact upload even when its own sync fails. Check its
    // absence at the parent sync, before later cleanup could hide a mistake.
    let upload = path.parent().is_some_and(|dir| dir.ends_with("incoming"));
    if upload {
        UPLOAD.set(Some(path.to_owned()));
    } else if path.ends_with("incoming")
        && let Some(folder) = UPLOAD.take()
    {
        assert_eq!(folder.parent(), Some(path));
        assert!(
            !folder.try_exists().unwrap(),
            "upload still present at incoming sync: {folder:?}"
        );
    }
    FAIL_SYNC.with_borrow_mut(|target| {
        let Some((p, left)) = target.front_mut() else {
            return file;
        };
        if (upload && p == Path::new("current upload")) || path.ends_with(&*p) {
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

#[test]
fn collection_stays_in_the_quota() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    // A registered object whose only pin has ended.
    let register = |store: &mut Store| {
        let object = put(store);
        let pin = store.pin(object).unwrap();
        store.release(pin).unwrap();
    };
    let registered = |store: &Store| -> i64 {
        let query = "SELECT count(*) FROM object";
        store.db.query_row(query, [], |r| r.get(0)).unwrap()
    };
    register(&mut store);
    let dest = store.files.path(blob().expected);
    let domain = dest.ancestors().nth(4).unwrap().to_owned();
    let trash = domain.join("trash");
    let before = store.files.measure().unwrap();
    let limit = |store: &Store, bytes: u64| {
        let set = "UPDATE domain SET quota_bytes=?";
        store.db.execute(set, [bytes as i64]).unwrap();
    };
    let unchanged = |store: &Store| {
        assert!(dest.exists() && !trash.exists());
        assert_eq!(store.files.measure().unwrap(), before);
    };
    // The trash, its epoch and the names in both need room.
    let room = 3 * mf_os::storage_unit(&root.0).unwrap();
    limit(&store, before + room - 1);
    assert_eq!(store.gc(1).unwrap_err().code.get(), 6008);
    unchanged(&store);
    assert_eq!(registered(&store), 1);
    // A folder that takes more than expected, before and after the move.
    limit(&store, QUOTA);
    for (point, folder) in [
        ("after stage", trash.clone()),
        ("after stage", trash.join("1")),
        ("before tombstone", trash.join("1")),
    ] {
        EVENTS.with_borrow_mut(|events| {
            events.retain(|e| e != Path::new("before tombstone"));
        });
        GROWTH.set(vec![(point, folder, QUOTA)]);
        let refused = store.gc(1);
        GROWTH.take();
        assert_eq!(refused.unwrap_err().code.get(), 6008, "{point}");
        unchanged(&store);
        // Before the move the object keeps its registration. After it the
        // bytes come back as an orphan, which a later put registers again.
        let moved = point == "before tombstone";
        assert_eq!(registered(&store), i64::from(!moved), "{point}");
    }
    register(&mut store);
    assert_eq!(registered(&store), 1);
    limit(&store, before + room);
    assert_eq!(store.gc(1).unwrap(), 1);
    assert_eq!(registered(&store), 0);
    assert!(store.files.measure().unwrap() <= before + room);
    // Without anything to collect, a full domain is no obstacle.
    limit(&store, 1);
    assert_eq!(store.gc(2).unwrap(), 0);
}
