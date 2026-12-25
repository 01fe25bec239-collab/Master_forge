use super::crash::request;
use super::*;
use crate::authority::{Actor, Call, Constraint, Factor, Permit, Policy, Right, Scope};
use crate::broker::{Broker, Cell, Error, Local, Proposal, Refusal};
use mf_types::segment::{SealRequest, SegmentError, SegmentStore};

const CLOSING: u64 = Config::LEAST_CLOSING_SPACE;

thread_local! {
    static MEANWHILE: std::cell::RefCell<Option<Meanwhile>> = const { std::cell::RefCell::new(None) };
}
type Meanwhile = (&'static str, Box<dyn FnOnce()>);
/// Let another handle work once while this thread is at one point.
fn meanwhile(point: &'static str, work: impl FnOnce() + 'static) {
    MEANWHILE.set(Some((point, Box::new(work))));
}
pub(in crate::store) fn pass(name: &str) {
    let now = MEANWHILE.with_borrow_mut(|slot| slot.take_if(|(point, _)| *point == name));
    if let Some((_, work)) = now {
        work();
    }
}

fn limited(limit: u64, closing: u64) -> Config {
    let limits = [64, QUOTA, limit, closing].map(Bytes::new);
    let [segment, quota, limit, closing] = limits;
    Config::new(Some(2.), segment, quota, limit, closing).unwrap()
}
fn reopen(root: &Fixture, limit: u64, closing: u64) -> Result<Store> {
    Store::open(&root.0, Grant::fixed(DOMAIN), limited(limit, closing))
}
/// The whole file and the part of it in use, both in bytes.
fn size(root: &Path) -> (u64, u64) {
    let db = rusqlite::Connection::open(root.join("catalog.sqlite")).unwrap();
    let read = |name: &str| {
        let query = format!("PRAGMA {name}");
        db.query_row(&query, [], |r| r.get::<_, i64>(0)).unwrap() as u64
    };
    let page = read("page_size");
    let file = read("page_count") * page;
    (file, file - read("freelist_count") * page)
}
fn is_full<T>(result: Result<T>) {
    let e = result.err().expect("the catalog is full");
    assert_eq!(e.code.get(), 6017);
    assert!(e.message.contains("larger catalog limit"), "{e}");
}
fn staged(root: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    let mut folders = vec![root.join("domains")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => folders.push(path),
                false => found.push(path),
            }
        }
    }
    found.retain(|path| !path.ends_with("LOCK") && !path.ends_with("lock"));
    found.sort();
    found
}

#[test]
fn the_space_for_closing_work_is_a_part_of_the_limit() {
    let refused = |limit, closing| {
        let limits = [64, QUOTA, limit, closing].map(Bytes::new);
        let [segment, quota, limit, closing] = limits;
        let refused = Config::new(Some(2.), segment, quota, limit, closing).unwrap_err();
        assert_eq!(refused.code.get(), 6018);
        refused.message.to_string()
    };
    for (limit, closing) in [(CLOSING, CLOSING), (CLOSING, CLOSING + 1), (1, u64::MAX)] {
        assert!(refused(limit, closing).contains("smaller than the catalog limit"));
    }
    // It must hold one stop with its row.
    for closing in [0, 1, 4096, 1 << 16, CLOSING - 1] {
        assert!(refused(u64::MAX, closing).contains(&format!("at least {CLOSING} bytes")));
    }
    limited(CLOSING + 1, CLOSING);
    limited(u64::MAX, CLOSING);
}

#[test]
fn a_full_volume_is_not_a_full_catalog() {
    let failed = |code| {
        catalog::sql(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        ))
    };
    assert_eq!(failed(rusqlite::ffi::SQLITE_FULL).code.get(), 6009);
    assert_eq!(failed(rusqlite::ffi::SQLITE_CORRUPT).code.get(), 6011);
}

#[test]
fn a_new_catalog_must_fit_its_limit() {
    require_local_store!();
    let root = Fixture::new();
    is_full(reopen(&root, CLOSING + 4096, CLOSING));
    assert!(size(&root.0).0 <= 4096);
    // Nothing of it stays, so a sufficient limit creates it.
    let mut store = reopen(&root, 1 << 30, CLOSING).unwrap();
    store.create_project(PROJECT).unwrap();
}

#[test]
fn ordinary_store_writes_stop_before_the_closing_space() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = reopen(&root, 1 << 30, CLOSING).unwrap();
    store.create_project(PROJECT).unwrap();
    let body = put(&mut store);
    let first = store
        .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
        .unwrap();
    let pin = store.pin(body).unwrap();
    let handle = store.seal(request()).unwrap();
    drop(store);
    let (file, used) = size(&root.0);
    // The first limit leaves no byte, the second one less than a page.
    for ordinary in [used, used + 1] {
        let mut store = reopen(&root, ordinary + CLOSING, CLOSING).unwrap();
        let files = staged(&root.0);
        let mut create = (0..10_000).map(|n| {
            let project = ProjectId::from_raw(1000 + ordinary + n);
            store.create_project(project)
        });
        let created = create.by_ref().take_while(|answer| answer.is_ok()).count();
        drop(create);
        assert_eq!(created == 0, ordinary == used, "{created}");
        is_full(store.create_project(ProjectId::from_raw(1)));
        assert_eq!(staged(&root.0), files);
        if ordinary > used {
            continue;
        }
        let kind = ObjectType::BLOB;
        let new = ObjectSpec {
            kind,
            length: Bytes::new(1),
            expected: kind.id_of(b"n"),
        };
        is_full(store.put(new, &b"n"[..], Bytes::new(1)));
        is_full(store.pin(body));
        is_full(store.commit(PROJECT, Some(first), change(body, 2)));
        let other = SealRequest {
            request: RequestId::from_raw(777),
            bytes: b"other",
            expected: ObjectType::AIR_SEGMENT.id_of(b"other"),
        };
        let Err(SegmentError::Unavailable(why)) = store.seal(other) else {
            panic!("the catalog is full");
        };
        assert!(why.contains("larger catalog limit"), "{why}");
        assert_eq!(staged(&root.0), files);
        // A repeat of known work gives its answer and writes nothing.
        assert_eq!(
            store.commit(PROJECT, Some(Head::EMPTY), change(body, 1)),
            Ok(first)
        );
        assert_eq!(store.seal(request()), Ok(handle));
        assert_eq!(size(&root.0), (file, used));
    }
    // Closing work goes on, and the catalog still opens and reads.
    let mut store = reopen(&root, used + CLOSING, CLOSING).unwrap();
    store.release(pin).unwrap();
    SegmentStore::release(&mut store, handle).unwrap();
    store.gc(1).unwrap();
    assert_eq!(store.snapshot().unwrap().head(PROJECT), Ok(first));
    assert!(size(&root.0).0 <= used + CLOSING);
}

#[test]
fn a_larger_old_catalog_opens_and_does_not_grow() {
    require_local_store!();
    for (limit, closing) in [(CLOSING + 1, CLOSING), (CLOSING + 4096, CLOSING)] {
        let root = Fixture::new();
        let mut store = open(&root);
        store.create_project(PROJECT).unwrap();
        let pin = put(&mut store);
        let pin = store.pin(pin).unwrap();
        drop(store);
        let before = size(&root.0);
        assert!(before.0 > limit);
        let mut store = reopen(&root, limit, closing).unwrap();
        assert!(store.snapshot().unwrap().has_project(PROJECT).unwrap());
        is_full(store.create_project(ProjectId::from_raw(99)));
        // Another domain is new work as well.
        let other = Grant::fixed(DomainId::from_raw(2));
        drop(store);
        is_full(Store::open(&root.0, other, limited(limit, closing)));
        let mut store = reopen(&root, limit, closing).unwrap();
        store.release(pin).unwrap();
        assert_eq!(size(&root.0).0, before.0);
    }
}

const POINTS: [&str; 5] = [
    "row probe",
    "after reservation",
    "before settlement",
    "before position",
    "after position",
];
pub(super) fn broker(root: &Path, limit: u64) -> Broker {
    for name in ["control", "catalog", "project", "backup"] {
        fs::create_dir_all(root.join(name)).unwrap();
    }
    let open = match root.join("catalog/catalog.sqlite").exists() {
        true => Broker::open,
        false => Broker::create,
    };
    let scope = Scope {
        domain: DOMAIN,
        project: PROJECT,
        incarnation: 1,
    };
    let local = Local {
        control: root.join("control"),
        project: root.join("project"),
        backup: root.join("backup"),
        key: [42; 32],
        store_id: 1,
        generation: 1,
    };
    open(&root.join("catalog"), scope, limited(limit, CLOSING), local).unwrap()
}
pub(super) fn caller() -> Call {
    let actor = Actor {
        principal: 1,
        session: 1,
        audience: 1,
        purpose: 1,
        recipient: 1,
        attempt: 1,
    };
    Call {
        actor,
        grant: 1,
        now: 1,
    }
}
/// A review with one row for each of many cells.
pub(super) fn wide(id: u64, byte: u8) -> Proposal {
    Proposal {
        id,
        policy: 1,
        evidence_epoch: 1,
        deadline: 50,
        cells: (0..200)
            .map(|cell| (cell, (Cell::default(), vec![byte])))
            .collect(),
        evidence: vec![1],
    }
}
fn permit(rights: &[Right]) -> Permit {
    let factors = Factor::ALL.map(|f| (f, Constraint::Rights(rights.iter().copied().collect())));
    Permit {
        policy: Policy {
            factors: factors.into(),
            extension: false,
            campaign: false,
            revision: 1,
        },
        parent: None,
        objects: None,
        expires: 100,
        quota: 4096,
    }
}
pub(super) fn granted(root: &Path) {
    let mut b = broker(root, 1 << 30);
    let rights = [
        Right::Read,
        Right::WriteNew,
        Right::Promote,
        Right::Cancel,
        Right::Execute,
    ];
    b.grant(caller(), permit(&rights)).unwrap();
}
/// A grant with one row for each object, which takes several pages. It stages
/// nothing.
fn wide_grant(b: &mut Broker) -> crate::broker::Result<()> {
    let mut permit = permit(&[Right::Read]);
    let objects = (0..200u64).map(|n| (ObjectType::BLOB.id_of(&n.to_le_bytes()), 0..1));
    permit.objects = Some(objects.collect());
    b.grant(
        Call {
            grant: 2,
            ..caller()
        },
        permit,
    )
}
const FULL: Error = Error::CatalogFull(Purpose::New);
/// The killed process of the test below.
pub(super) fn child(root: &Path) {
    let limit = fs::read_to_string(root.join("limit")).unwrap();
    let mut b = broker(root, limit.parse().unwrap());
    let _ = wide_grant(&mut b);
}

#[test]
fn a_kill_around_a_refusal_changes_nothing_else() {
    require_local_store!();
    for point in POINTS {
        let root = Fixture::new();
        granted(&root.0);
        let catalog = root.0.join("catalog");
        // The row of an abort has room below the line. The effect has not.
        let limit = size(&catalog).1 + 8 * 4096 + CLOSING;
        fs::write(root.0.join("limit"), limit.to_string()).unwrap();
        let control = |root: &Fixture| {
            let file = fs::read_dir(root.0.join("control")).unwrap().next();
            fs::read(file.unwrap().unwrap().path()).unwrap()
        };
        let rows = |table: &str| {
            let db = rusqlite::Connection::open(catalog.join("catalog.sqlite")).unwrap();
            let query = format!("SELECT count(*) FROM {table}");
            db.query_row(&query, [], |r| r.get::<_, i64>(0)).unwrap()
        };
        let (kept, chain) = (control(&root), rows("chain"));
        kill_at(&root.0, "grant", point);
        assert_eq!(rows("permission") + rows("grant_range"), 1);
        let settled = i64::from(point.ends_with("position"));
        assert_eq!(rows("chain"), chain + settled, "{point}");
        assert_eq!(control(&root) == kept, point == "row probe", "{point}");
        assert!(size(&catalog).0 <= limit);

        let mut b = broker(&root.0, limit);
        if !matches!(point, "row probe" | "after position") {
            // A position which was reserved and not settled holds the scope, as
            // for every other request.
            assert_eq!(wide_grant(&mut b), Err(Error::RecoveryOnly), "{point}");
            continue;
        }
        if point == "row probe" {
            assert_eq!(wide_grant(&mut b), Err(FULL));
            assert_eq!(rows("chain"), chain + 1);
        }
        let at = b.position().unwrap().sequence;
        let refused = Ok(Err(Refusal::Broker(FULL)));
        assert_eq!(b.recorded::<()>(at), refused);
        drop(b);
        // With more room the same request succeeds.
        wide_grant(&mut broker(&root.0, 1 << 30)).unwrap();
    }
}

#[test]
fn a_refusal_before_staging_takes_back_what_a_kill_left() {
    require_local_store!();
    let root = Fixture::new();
    granted(&root.0);
    let catalog = root.0.join("catalog");
    let files = staged(&catalog);
    // As a killed review leaves them: durable, and known to no row.
    for data in [&[1u8][..], &[7]] {
        let hex = ObjectType::BLOB.id_of(data).to_hex();
        let bucket = catalog.join("domains/1/b3-v1/objects").join(&hex[..2]);
        fs::create_dir_all(&bucket).unwrap();
        fs::write(bucket.join(hex), data).unwrap();
    }
    assert_eq!(staged(&catalog).len(), files.len() + 2);
    let mut b = broker(&root.0, size(&catalog).1 + 4096 + CLOSING);
    let at = b.position();
    let refused = b.review(caller(), &wide(1, 7));
    assert!(matches!(
        refused,
        Err(Error::CatalogFull(Purpose::NewUpTo(_)))
    ));
    assert_eq!((staged(&catalog), b.position()), (files, at));
    drop(b);
    broker(&root.0, 1 << 30)
        .review(caller(), &wide(1, 7))
        .unwrap();
}

/// Another handle uses up the ordinary room between the check and the
/// reservation. The second line then refuses, and it takes the bytes back.
#[test]
fn bytes_staged_before_the_room_was_gone_are_taken_back() {
    require_local_store!();
    for request_of in ["review", "seal", "seal after a kill"] {
        let root = Fixture::new();
        granted(&root.0);
        let catalog = root.0.join("catalog");
        let files = staged(&catalog);
        let limit = size(&catalog).1 + 120 * 4096 + CLOSING;
        let line = limit - CLOSING;
        let mut b = broker(&root.0, limit);
        let id = ObjectType::AIR_SEGMENT.id_of(b"ab");
        if request_of == "seal after a kill" {
            let hex = id.to_hex();
            let bucket = catalog.join("domains/1/b3-v1/objects").join(&hex[..2]);
            fs::create_dir_all(&bucket).unwrap();
            fs::write(bucket.join(hex), b"ab").unwrap();
        }
        let (folder, before) = (catalog.clone(), files.len());
        meanwhile("after directory sync", move || {
            assert!(staged(&folder).len() > before);
            // Stands for the many rows of another handle. No table changes, so the
            // chain still verifies.
            rusqlite::Connection::open(folder.join("catalog.sqlite"))
                .unwrap()
                .execute_batch("CREATE INDEX filler ON chain(zeroblob(250000))")
                .unwrap();
            assert!(size(&folder).1 >= line);
        });
        if request_of == "review" {
            let mut one = wide(1, 7);
            one.cells.retain(|&cell, _| cell == 0);
            assert_eq!(b.review(caller(), &one), Err(FULL));
        } else {
            let refused = b.segments(caller()).seal(SealRequest {
                request: RequestId::from_raw(1),
                bytes: b"ab",
                expected: id,
            });
            let Err(SegmentError::Unavailable(why)) = refused else {
                panic!("the catalog is full: {refused:?}");
            };
            assert_eq!(why, FULL.to_string());
        }
        assert!(MEANWHILE.take().is_none(), "nothing was staged");
        assert_eq!(staged(&catalog), files, "{request_of}");
        assert!(size(&catalog).0 <= limit);
    }
}

/// Each write of the store alone that begins below the line and would cross it.
#[test]
fn each_store_write_checks_the_line_at_its_end() {
    require_local_store!();
    for way in ["project", "commit", "pin", "seal"] {
        let root = Fixture::new();
        let mut store = reopen(&root, 1 << 30, CLOSING).unwrap();
        store.create_project(PROJECT).unwrap();
        let body = put(&mut store);
        let mut head = store
            .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
            .unwrap();
        store.seal(request()).unwrap();
        drop(store);
        let used = size(&root.0).1;
        let mut store = reopen(&root, used + 1 + CLOSING, CLOSING).unwrap();
        let mut passed = 0;
        let refused = loop {
            let n = 5000 + passed;
            let answer = match way {
                "commit" => store
                    .commit(PROJECT, Some(head), change(body, n))
                    .map(|next| head = next)
                    .map_err(|e| e.message.to_string()),
                "project" => store
                    .create_project(ProjectId::from_raw(n as u64))
                    .map(drop)
                    .map_err(|e| e.message.to_string()),
                "pin" => store.pin(body).map(drop).map_err(|e| e.message.to_string()),
                // The bytes are staged already, so only the pin is new.
                _ => {
                    let staged = crate::store::Staged::Bytes {
                        object: body,
                        existed: true,
                    };
                    store
                        .seal_staged(RequestId::from_raw(n), &staged)
                        .map(drop)
                        .map_err(|e| format!("{e:?}"))
                }
            };
            match answer {
                Ok(()) => passed += 1,
                Err(why) => break why,
            }
            assert!(passed < 5_000);
        };
        assert!(refused.contains("larger catalog limit"), "{way}: {refused}");
        assert!(passed > 0, "{way}");
        assert_eq!(size(&root.0).1, used, "{way} crossed the line");
    }
}

/// Free pages are room for new work.
#[test]
fn free_pages_are_room_for_new_work() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = open(&root);
    store.create_project(PROJECT).unwrap();
    drop(store);
    let db = rusqlite::Connection::open(root.0.join("catalog.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE gone(b); INSERT INTO gone VALUES(zeroblob(200000)); DROP TABLE gone;",
    )
    .unwrap();
    drop(db);
    let (file, used) = size(&root.0);
    assert!(file > used + 100_000, "{file} {used}");
    // The line lies above what is used and below the size of the file.
    let mut store = reopen(&root, used + 40_960 + CLOSING, CLOSING).unwrap();
    store.create_project(ProjectId::from_raw(99)).unwrap();
    assert_eq!(size(&root.0).0, file);
}

#[test]
fn a_seal_after_a_kill_leaves_no_bytes_in_a_full_catalog() {
    require_local_store!();
    let root = Fixture::new();
    granted(&root.0);
    let catalog = root.0.join("catalog");
    let files = staged(&catalog);
    // As a killed seal leaves them: durable, and known to no row.
    let id = ObjectType::AIR_SEGMENT.id_of(b"ab");
    let hex = id.to_hex();
    let bucket = catalog.join("domains/1/b3-v1/objects").join(&hex[..2]);
    fs::create_dir_all(&bucket).unwrap();
    fs::write(bucket.join(hex), b"ab").unwrap();
    let full = size(&catalog).1 + CLOSING;
    let mut s = broker(&root.0, full).segments(caller());
    let refused = s.seal(SealRequest {
        request: RequestId::from_raw(1),
        bytes: b"ab",
        expected: id,
    });
    let Err(SegmentError::Unavailable(why)) = refused else {
        panic!("the catalog is full: {refused:?}");
    };
    assert!(why.contains("larger catalog limit"), "{why}");
    assert_eq!(staged(&catalog), files);
}
