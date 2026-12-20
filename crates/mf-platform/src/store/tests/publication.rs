use super::*;
use std::cell::RefCell;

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
