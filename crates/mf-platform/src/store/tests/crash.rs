use super::*;
use mf_types::segment::{SealRequest, SegmentStore, examples::*};
use rusqlite::Connection;
use std::collections::BTreeSet;

fn count(db: &Connection, table: &str) -> i64 {
    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn inspect(root: &Fixture) -> Connection {
    let db = Connection::open(root.0.join("catalog.sqlite")).unwrap();
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert_eq!(count(&db, "pragma_foreign_key_check"), 0);
    db
}

fn sides(names: &[&str]) -> Vec<String> {
    names
        .iter()
        .flat_map(|name| [format!("before {name}"), format!("after {name}")])
        .collect()
}

pub(super) fn child(root: &Path, action: &str) {
    let mut store = Store::open(root, Grant::fixed(DOMAIN), config()).unwrap();
    match action {
        "open" => (),
        "stream" => {
            drop(store);
            let cfg = Config::new(Some(2.), Bytes::new(64), Bytes::new(1 << 20)).unwrap();
            store = Store::open(root, Grant::fixed(DOMAIN), cfg).unwrap();
            let data = vec![17; 131_072];
            let kind = ObjectType::BLOB;
            let length = Bytes::new(data.len() as u64);
            let spec = ObjectSpec {
                kind,
                length,
                expected: kind.id_of(&data),
            };
            store.put(spec, &data[..], length).unwrap();
        }
        "project" => store.create_project(PROJECT).unwrap(),
        "revision" => {
            advance(&mut store);
        }
        "metadata" => {
            let tx = store.db.transaction().unwrap();
            for &(name, statement) in METADATA {
                assert_eq!(commit::write(&tx, name, statement, []).unwrap(), 1);
            }
            commit::finish(tx).unwrap();
        }
        "seal" => {
            store.seal(request()).unwrap();
        }
        "release" => {
            let h = store.seal(request()).unwrap();
            SegmentStore::release(&mut store, h).unwrap();
        }
        "pin" | "unpin" | "gc" => {
            let o = put(&mut store);
            let p = store.pin(o).unwrap();
            if action != "pin" {
                store.release(p).unwrap();
            }
            if action == "gc" {
                store.gc(3).unwrap();
            }
        }
        _ => panic!("unexpected writer"),
    }
}

#[test]
fn scope_writes() {
    require_local_store!();
    for (action, table) in [("open", "domain"), ("project", "project")] {
        for point in sides(&[table]) {
            let root = Fixture::new();
            kill_at(&root.0, action, &point);
            assert_eq!(
                count(&inspect(&root), table),
                i64::from(point.starts_with("after"))
            );
        }
    }
}

const REVISION: &[&str] = &[
    "object",
    "artifact",
    "air_identity",
    "identity_decision",
    "revision",
    "execution_index",
    "revision_object",
    "edge",
    "head",
    "event",
    "outbox",
    "receipt",
];

// Tables whose higher-level writers are outside the store. Exercise real rows
// under the same FK constraints, transaction and crash barriers as revisions.
const METADATA: &[(&str, &str)] = &[
    ("binding", "INSERT INTO binding VALUES(1,'fixture')"),
    (
        "membership",
        "INSERT INTO membership VALUES(1,'fixture','owner')",
    ),
    ("run", "INSERT INTO run VALUES(1,'run',1,1,1,1,1,'active')"),
    ("tag", "INSERT INTO tag VALUES(1,'run','fixture')"),
    (
        "reservation",
        "INSERT INTO reservation VALUES(1,'budget',NULL,100,1,0,'unit')",
    ),
    (
        "attempt",
        "INSERT INTO attempt VALUES(1,'run',1,'req','local',NULL,5,'succeeded','budget',1,1)",
    ),
    (
        "observation_batch",
        "INSERT INTO observation_batch VALUES(1,'run',1,1,zeroblob(32))",
    ),
    (
        "scalar",
        "INSERT INTO scalar VALUES(1,'run',1,1,'loss',1,1.25,'nats')",
    ),
    (
        "run_output",
        "INSERT INTO run_output VALUES(1,'run',1,1,'metric',1)",
    ),
    (
        "charge",
        "INSERT INTO charge VALUES(1,'local','receipt','run',1,1,'unit',1)",
    ),
    (
        "replica",
        "INSERT INTO replica SELECT domain,digest,'local',1,'verified' FROM object",
    ),
    (
        "proof_record",
        "INSERT INTO proof_record SELECT project,1,id,id,id,1,'unknown' FROM artifact",
    ),
    (
        "knowledge_record",
        "INSERT INTO knowledge_record VALUES(1,1,'fixture',1,zeroblob(32),'all','fixture')",
    ),
    (
        "model_state",
        "INSERT INTO model_state SELECT project,1,1,id,id,1 FROM artifact",
    ),
    (
        "grant_record",
        "INSERT INTO grant_record SELECT project,'grant',id,'fixture','read',0,1,10,0 FROM artifact",
    ),
    ("sync_cursor", "INSERT INTO sync_cursor VALUES(1,'local',1)"),
];

fn tables(db: &Connection) -> BTreeSet<String> {
    db.prepare("SELECT name FROM sqlite_schema WHERE type='table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn schema_cut_inventory() {
    require_local_store!();
    let reference = Fixture::new();
    let store = open(&reference);
    let mut inventory: BTreeSet<_> = REVISION
        .iter()
        .copied()
        .chain(METADATA.iter().map(|p| p.0))
        .chain(["domain", "project", "pin", "segment_request", "part"])
        .map(str::to_owned)
        .collect();
    assert_eq!(inventory, tables(&store.db));
    // Chunk ingestion is off. Only creation of its relation is legal.
    assert_eq!(count(&store.db, "part"), 0);
    let schema = store
        .db
        .prepare("SELECT name FROM sqlite_schema WHERE sql IS NOT NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<String>>>()
        .unwrap();
    let mut points = vec![
        "migration begin".to_owned(),
        "before validation".into(),
        "after validation".into(),
        "migration published".into(),
    ];
    for name in schema {
        points.extend(sides(&[&format!("create {name}")]));
    }
    for version in 1..=migration::STEPS.len() {
        points.extend(sides(&[&format!("version {version}")]));
    }
    points.extend(sides(&["legacy quota", "backfill decisions"]));
    for table in ["domain", "artifact", "revision", "grant_record"] {
        for step in [
            "before rebuild",
            "after drop",
            "before copy",
            "after rebuild",
        ] {
            points.push(format!("{step} {table}"));
        }
    }
    for point in &points {
        let root = Fixture::new();
        kill_at(&root.0, "open", point);
        let db = inspect(&root);
        let published = point == "migration published";
        assert_eq!(
            count(&db, "sqlite_schema"),
            if published {
                count(&store.db, "sqlite_schema")
            } else {
                0
            },
            "{point}"
        );
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            if published {
                migration::STEPS.len() as i64
            } else {
                0
            }
        );
        if let Some(name) = point.strip_prefix("after create ") {
            inventory.remove(name);
        }
        drop(db);
        assert_eq!(tables(&open(&root).db), tables(&store.db));
    }
    assert!(inventory.is_empty());
    eprintln!("{} schema cuts for {:?}", points.len(), tables(&store.db));
}

fn first(root: &Fixture) {
    let mut store = seeded(root);
    let body = put(&mut store);
    store
        .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
        .unwrap();
}

#[test]
fn migration_publication() {
    require_local_store!();
    for point in [
        "migration begin",
        "after version 2",
        "after version 3",
        "after drop domain",
        "before copy artifact",
        "after rebuild revision",
        "after version 4",
        "before backfill decisions",
        "after backfill decisions",
        "after version 5",
        "before validation",
        "after validation",
        "migration published",
    ] {
        let root = Fixture::new();
        first(&root);
        downgrade_fixture(&root);
        kill_at(&root.0, "open", point);
        let db = inspect(&root);
        let published = point == "migration published";
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            if published { 5 } else { 1 }
        );
        assert_eq!(tables(&db).contains("execution_index"), published);
        drop(db);
        let mut store = open(&root);
        assert_eq!(
            store.snapshot().unwrap().head(PROJECT).unwrap().generation,
            1
        );
        assert_eq!(store.gc(2).unwrap(), 0);
    }
}

fn advance(store: &mut Store) -> Head {
    let data = b"second revision";
    let kind = ObjectType::BLOB;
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
    let dep = put(store);
    let expected = Head {
        revision: Some(RevisionId::from_raw(1)),
        generation: 1,
    };
    store
        .commit(
            PROJECT,
            Some(expected),
            Change {
                request: RequestId::from_raw(2),
                revision_type: RevisionType::Architecture,
                license_id: "fixture",
                body,
                dependencies: &[dep],
                air: Some(AirIdentity {
                    ordered_root: SemDigest::from_bytes([9; 32]),
                }),
                discovery: Some(Discovery {
                    execution: [1; 32],
                    subject: [2; 32],
                    workload: [3; 32],
                }),
            },
        )
        .unwrap()
}

#[test]
fn revision_writes() {
    require_local_store!();
    let mut points = sides(REVISION);
    points.extend(sides(&["begin", "commit"]));
    points.extend(["after guard".to_owned(), "before reply".to_owned()]);
    for point in points {
        let root = Fixture::new();
        first(&root);
        kill_at(&root.0, "revision", &point);
        let published = matches!(point.as_str(), "after commit" | "before reply");
        let db = inspect(&root);
        for &table in REVISION {
            let old = i64::from(matches!(
                table,
                "object"
                    | "identity_decision"
                    | "artifact"
                    | "revision"
                    | "event"
                    | "outbox"
                    | "receipt"
                    | "head"
            ));
            let increment = i64::from(published && table != "head");
            assert_eq!(count(&db, table), old + increment, "{point} {table}");
        }
        drop(db);
        // Each killed round leaves its bytes in the trash.
        let cfg = Config::new(Some(2.), Bytes::new(64), Bytes::new(1 << 16)).unwrap();
        let mut store = Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap();
        let snapshot = store.snapshot().unwrap();
        let head = snapshot.head(PROJECT).unwrap();
        assert_eq!(head.generation, if published { 2 } else { 1 }, "{point}");
        let (body, _) = snapshot.revision(PROJECT, head.revision.unwrap()).unwrap();
        store.files.verified(body).unwrap();
        assert_eq!(store.gc(3).unwrap(), u64::from(!published));
        // Re-delivery after a lost reply must not produce a second effect.
        assert_eq!(advance(&mut store).generation, 2);
        assert_eq!(count(&store.db, "outbox"), 2);
    }
}

#[test]
fn related_metadata_writes() {
    require_local_store!();
    let mut points = sides(&["commit"]);
    for &(name, _) in METADATA {
        points.extend(sides(&[name]));
    }
    for point in points {
        let root = Fixture::new();
        first(&root);
        kill_at(&root.0, "metadata", &point);
        let db = inspect(&root);
        for &(table, _) in METADATA {
            assert_eq!(
                count(&db, table),
                i64::from(point == "after commit"),
                "{point} {table}"
            );
        }
        assert_eq!(
            count(&db, "final_scalar"),
            i64::from(point == "after commit")
        );
        assert_eq!(
            count(&db, "final_run_output"),
            i64::from(point == "after commit")
        );
    }
}

fn request() -> SealRequest<'static> {
    SealRequest {
        request: R1,
        bytes: SEGMENT,
        expected: segment_id(),
    }
}

#[test]
fn pins_and_releases() {
    require_local_store!();
    for (action, steps) in [
        (
            "seal",
            &[
                "object",
                "identity_decision",
                "pin",
                "segment_request",
                "commit",
            ][..],
        ),
        (
            "release",
            &["release segment", "drop segment pin", "commit"][..],
        ),
        ("pin", &["object", "identity_decision", "pin", "commit"][..]),
        ("unpin", &["release"][..]),
    ] {
        for point in sides(steps) {
            let root = Fixture::new();
            let old = if action == "release" {
                Some(open(&root).seal(request()).unwrap())
            } else {
                None
            };
            kill_at(&root.0, action, &point);
            let db = inspect(&root);
            let done = point == "after commit" || point == "after release";
            let releasing = matches!(action, "release" | "unpin");
            assert_eq!(
                count(&db, "pin"),
                i64::from(releasing != done),
                "{action} {point}"
            );
            assert_eq!(count(&db, "object"), i64::from(releasing || done));
            assert_eq!(
                count(&db, "identity_decision"),
                i64::from(releasing || done)
            );
            assert_eq!(
                count(&db, "segment_request"),
                i64::from(action == "release" || action == "seal" && done)
            );
            drop(db);
            let mut store = open(&root);
            if let Some(h) = old {
                assert_eq!(SegmentStore::read(&store, &h).is_err(), done);
            } else if action == "seal" {
                let h = store.seal(request()).unwrap();
                assert_eq!(SegmentStore::read(&store, &h).unwrap(), SEGMENT);
                assert_eq!(count(&store.db, "pin"), 1);
            }
        }
    }
}

#[test]
fn orphan_collection() {
    require_local_store!();
    for point in sides(&["unregister", "tombstone"]) {
        let root = Fixture::new();
        kill_at(&root.0, "gc", &point);
        let db = inspect(&root);
        assert_eq!(count(&db, "pin"), 0);
        assert_eq!(
            count(&db, "object"),
            i64::from(point == "before unregister")
        );
        drop(db);
        let mut store = open(&root);
        let live = store.files.path(blob().expected);
        assert_eq!(count(&store.db, "identity_decision"), 1);
        let trash = root.0.join("domains/1/trash/3").join(BLOB_ID);
        assert_ne!(live.exists(), trash.exists());
        assert_eq!(store.gc(3).unwrap(), u64::from(point != "after tombstone"));
        assert_eq!(fs::read(trash).unwrap(), b"abc");
    }
}

#[test]
fn interrupted_stream_never_publishes_a_prefix() {
    require_local_store!();
    let root = Fixture::new();
    kill_at(&root.0, "stream", "partial stream");
    let stage = fs::read_dir(root.0.join("domains/1/incoming"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("pending");
    let partial = fs::metadata(&stage).unwrap().len();
    assert!(partial > 0 && partial < 131_072);
    let mut store = open(&root);
    assert!(!stage.exists());
    assert_eq!(store.gc(1).unwrap(), 0);
}
