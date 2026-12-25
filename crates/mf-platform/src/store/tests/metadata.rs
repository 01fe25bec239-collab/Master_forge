use super::*;
use rusqlite::Connection;

fn version(db: &Connection) -> i64 {
    db.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn metadata_constraints() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    store
        .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
        .unwrap();
    let db = &store.db;
    let type_check = db
        .execute("UPDATE revision SET type='artifact'", [])
        .is_err();
    let license_check = db
        .execute("UPDATE artifact SET license_id=NULL", [])
        .is_err();
    let quota_check = db
        .execute("UPDATE domain SET quota_bytes=NULL", [])
        .is_err();
    let revoked_default = db
        .execute(
            "INSERT INTO grant_record(project,id,artifact,grantee,purpose,expires)
      SELECT project,'test',id,'fixture','read',1 FROM artifact",
            [],
        )
        .is_ok();
    assert_eq!(
        (type_check, license_check, quota_check, revoked_default),
        (true, true, true, true)
    );
    assert_eq!(
        db.query_row("SELECT revoked FROM grant_record", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT quota_bytes FROM domain", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        QUOTA as i64
    );
    assert_eq!(
        db.query_row("SELECT license_id FROM artifact", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "fixture"
    );
    assert_eq!(
        db.query_row("SELECT type FROM revision", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "report"
    );
}

#[test]
fn legacy_catalog_constraints_upgrade() {
    require_local_store!();
    let root = Fixture::new();
    drop(legacy(&root));
    let mut store = open(&root);
    assert_eq!(version(&store.db), 5);
    assert!(store.snapshot().unwrap().has_project(PROJECT).unwrap());
    assert_eq!(
        store
            .db
            .query_row("SELECT quota_bytes FROM domain", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        QUOTA as i64
    );
    assert!(
        store
            .db
            .execute("UPDATE domain SET quota_bytes=NULL", [])
            .is_err()
    );
}

#[test]
fn caller_metadata_and_replay() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    let mut req = change(body, 1);
    req.revision_type = RevisionType::Dataset;
    req.license_id = "";
    assert!(store.commit(PROJECT, Some(Head::EMPTY), req).is_err());
    req.license_id = "other";
    let head = store.commit(PROJECT, Some(Head::EMPTY), req).unwrap();
    assert_eq!(store.commit(PROJECT, Some(Head::EMPTY), req).unwrap(), head);
    let row = store
        .db
        .query_row(
            "SELECT type,license_id FROM revision JOIN artifact ON body=artifact.id",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .unwrap();
    assert_eq!(row, ("dataset".to_owned(), "other".to_owned()));
    req.revision_type = RevisionType::Model;
    assert!(store.commit(PROJECT, Some(Head::EMPTY), req).is_err());
    req.revision_type = RevisionType::Dataset;
    req.license_id = "conflicting";
    assert!(store.commit(PROJECT, Some(Head::EMPTY), req).is_err());
    req.request = RequestId::from_raw(2);
    assert!(store.commit(PROJECT, Some(head), req).is_err());
    assert_eq!(store.snapshot().unwrap().head(PROJECT).unwrap(), head);
}

#[test]
fn incompatible_legacy_metadata_preserves_original() {
    require_local_store!();
    for update in [
        "UPDATE artifact SET license_id=NULL",
        "UPDATE revision SET type='artifact'",
    ] {
        let root = Fixture::new();
        let mut store = seeded(&root);
        let body = put(&mut store);
        store
            .commit(PROJECT, Some(Head::EMPTY), change(body, 1))
            .unwrap();
        drop(store);
        downgrade_fixture(&root);
        let db = Connection::open(root.0.join("catalog.sqlite")).unwrap();
        db.execute(update, []).unwrap();
        assert!(Store::open(&root.0, Grant::fixed(DOMAIN), config()).is_err());
        assert_eq!(version(&db), 1);
        assert_eq!(
            db.query_row("SELECT generation FROM head", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM receipt", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}

const TYPES: [(RevisionType, &str); 13] = [
    (RevisionType::Architecture, "architecture"),
    (RevisionType::Mechanism, "mechanism"),
    (RevisionType::Dataset, "dataset"),
    (RevisionType::Config, "config"),
    (RevisionType::Proof, "proof"),
    (RevisionType::Model, "model"),
    (RevisionType::Knowledge, "knowledge"),
    (RevisionType::Finding, "finding"),
    (RevisionType::Evaluation, "evaluation"),
    (RevisionType::Extension, "extension"),
    (RevisionType::Report, "report"),
    (RevisionType::MetricPartition, "metric_partition"),
    (RevisionType::Environment, "environment"),
];

const AIR: AirIdentity = AirIdentity {
    ordered_root: SemDigest::from_bytes([9; 32]),
};

#[test]
fn all_revision_types_round_trip() {
    require_local_store!();
    for (kind, name) in TYPES {
        let root = Fixture::new();
        let mut store = seeded(&root);
        let mut req = change(put(&mut store), 1);
        req.revision_type = kind;
        req.air = (kind == RevisionType::Architecture).then_some(AIR);
        let first = store.commit(PROJECT, Some(Head::EMPTY), req).unwrap();
        assert_eq!(
            store
                .db
                .query_row("SELECT type FROM revision", [], |r| r.get::<_, String>(0))
                .unwrap(),
            name
        );
        assert_eq!(
            store
                .snapshot()
                .unwrap()
                .revision(PROJECT, first.revision.unwrap())
                .unwrap(),
            (req.body, req.air)
        );
    }
}

#[test]
fn architecture_requires_identity_exclusively() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let mut req = change(put(&mut store), 1);
    for (kind, _) in TYPES {
        req.revision_type = kind;
        req.air = (kind != RevisionType::Architecture).then_some(AIR);
        assert_eq!(
            store
                .commit(PROJECT, Some(Head::EMPTY), req)
                .unwrap_err()
                .code
                .get(),
            6025
        );
    }
    assert_eq!(
        store.snapshot().unwrap().head(PROJECT).unwrap(),
        Head::EMPTY
    );
}

#[test]
fn immutable_body_identity_across_projects() {
    require_local_store!();
    for air in [None, Some(AIR)] {
        let root = Fixture::new();
        let mut store = seeded(&root);
        let other = ProjectId::from_raw(11);
        store.create_project(other).unwrap();
        let body = put(&mut store);
        let plain = change(body, 1);
        let arch = Change {
            revision_type: RevisionType::Architecture,
            air: Some(AIR),
            ..plain
        };
        let (original, different) = if air.is_some() {
            (arch, plain)
        } else {
            (plain, arch)
        };
        let head = store.commit(PROJECT, Some(Head::EMPTY), original).unwrap();
        drop(store);
        let mut store = open(&root);
        assert!(store.commit(other, Some(Head::EMPTY), different).is_err());
        assert!(
            store
                .commit(
                    PROJECT,
                    Some(head),
                    Change {
                        request: RequestId::from_raw(2),
                        ..different
                    }
                )
                .is_err()
        );
        store.commit(other, Some(Head::EMPTY), original).unwrap();
        let view = store.snapshot().unwrap();
        for project in [PROJECT, other] {
            assert_eq!(
                view.revision(project, RevisionId::from_raw(1)).unwrap(),
                (body, air)
            );
        }
    }
}

#[test]
fn identity_cannot_be_added_after_pin_or_dependency() {
    require_local_store!();
    for pin in [true, false] {
        let root = Fixture::new();
        let mut store = seeded(&root);
        let body = put(&mut store);
        let head = if pin {
            store.pin(body).unwrap();
            Head::EMPTY
        } else {
            let spec = ObjectSpec {
                expected: ObjectType::BLOB.id_of(b"xyz"),
                ..blob()
            };
            let other = store.put(spec, &b"xyz"[..], spec.length).unwrap();
            store
                .commit(
                    PROJECT,
                    Some(Head::EMPTY),
                    Change {
                        dependencies: &[body],
                        ..change(other, 1)
                    },
                )
                .unwrap()
        };
        let req = Change {
            revision_type: RevisionType::Architecture,
            air: Some(AIR),
            ..change(body, 2)
        };
        assert!(store.commit(PROJECT, Some(head), req).is_err());
    }
}

fn legacy(root: &Fixture) -> Connection {
    let db = Connection::open(root.0.join("catalog.sqlite")).unwrap();
    for step in &migration::STEPS[..3] {
        db.execute_batch(step).unwrap();
    }
    db.execute_batch(
        "PRAGMA user_version=3;
        INSERT INTO domain VALUES(1,'private','local',NULL);
        INSERT INTO project VALUES(1,1,10,'project',1);",
    )
    .unwrap();
    db
}

#[test]
fn migrate_grants_intact() {
    require_local_store!();
    let root = Fixture::new();
    let db = legacy(&root);
    db.execute_batch("INSERT INTO object(domain,digest,kind,bytes,born) VALUES(1,zeroblob(32),'blob',3,1);
        INSERT INTO artifact VALUES(1,1,x'01',zeroblob(32),NULL,NULL,'blob','fixture','local');
        INSERT INTO grant_record VALUES(1,'a',x'01','reader','read',NULL,NULL,10,0),(1,'b',x'01','other','read',1,2,20,1);").unwrap();
    let grants = |db: &Connection| {
        db.prepare("SELECT * FROM grant_record ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                (0..9)
                    .map(|i| row.get::<_, rusqlite::types::Value>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let before = grants(&db);
    drop(db);
    let store = open(&root);
    assert_eq!(version(&store.db), 5);
    assert_eq!(grants(&store.db), before);
}

#[test]
fn quota_changes_on_reopen() {
    require_local_store!();
    let root = Fixture::new();
    drop(open(&root));
    for quota in [512, 8192] {
        let cfg = Config::new(
            Some(2.),
            Bytes::new(64),
            Bytes::new(quota),
            Bytes::new(1 << 30),
            Bytes::new(1 << 20),
        )
        .unwrap();
        let store = Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap();
        assert_eq!(
            store
                .db
                .query_row("SELECT quota_bytes FROM domain WHERE id=1", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            quota as i64
        );
    }
}

#[test]
fn missing_quotas_list_domains_and_preserve_v3() {
    require_local_store!();
    let root = Fixture::new();
    let db = legacy(&root);
    db.execute_batch(
        "INSERT INTO domain VALUES(21,'private','local',NULL),(37,'private','local',NULL)",
    )
    .unwrap();
    let mut cfg = config();
    cfg.migration_quotas
        .insert(DomainId::from_raw(21), Bytes::new(300));
    let err = Store::open(&root.0, Grant::fixed(DOMAIN), cfg)
        .err()
        .unwrap();
    assert_eq!(err.code.get(), 6042);
    let message = err.to_string();
    assert!(
        message.contains("21") && message.contains("37"),
        "{message}"
    );
    assert_eq!(version(&db), 3);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM domain WHERE quota_bytes IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        3
    );
}

#[test]
fn migrate_explicit_domain_quotas() {
    require_local_store!();
    let root = Fixture::new();
    let db = legacy(&root);
    db.execute_batch(
        "INSERT INTO domain VALUES(21,'private','local',NULL),(37,'private','local',123)",
    )
    .unwrap();
    let mut cfg = config();
    cfg.migration_quotas
        .insert(DomainId::from_raw(21), Bytes::new(1000));
    cfg.migration_quotas
        .insert(DomainId::from_raw(37), Bytes::new(9999));
    drop(db);
    let store = Store::open(&root.0, Grant::fixed(DOMAIN), cfg).unwrap();
    assert_eq!(version(&store.db), 5);
    let quotas = store
        .db
        .prepare("SELECT quota_bytes FROM domain ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get::<_, i64>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(quotas, [QUOTA as i64, 1000, 123]);
}

#[test]
fn legacy_revision_labels_do_not_mask_body_identity() {
    require_local_store!();
    let root = Fixture::new();
    let mut store = seeded(&root);
    let body = put(&mut store);
    let mut head = Head::EMPTY;
    for n in 1..=2 {
        let req = Change {
            revision_type: RevisionType::Architecture,
            air: Some(AIR),
            ..change(body, n)
        };
        head = store.commit(PROJECT, Some(head), req).unwrap();
    }
    // Older stores permitted different labels on the same AIR body.
    store
        .db
        .execute("UPDATE revision SET type='report' WHERE id=1", [])
        .unwrap();
    drop(store);
    let view = open(&root).snapshot().unwrap();
    for n in 1..=2 {
        assert_eq!(
            view.revision(PROJECT, RevisionId::from_raw(n)).unwrap(),
            (body, Some(AIR))
        );
    }
}

#[test]
fn conflict_lists_all_required_quotas() {
    require_local_store!();
    let root = Fixture::new();
    let db = legacy(&root);
    db.execute_batch(
        "INSERT INTO domain VALUES(787,'private','local',NULL),(989,'private','local',NULL)",
    )
    .unwrap();
    let mut cfg = config();
    cfg.migration_quotas.insert(DOMAIN, Bytes::new(1));
    let err = Store::open(&root.0, Grant::fixed(DOMAIN), cfg)
        .err()
        .unwrap();
    assert_eq!(err.code.get(), 6042);
    let msg = err.to_string();
    assert!(
        msg.contains("787") && msg.contains("989") && msg.contains("conflict"),
        "{msg}"
    );
    assert_eq!(version(&db), 3);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM domain WHERE quota_bytes IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        3
    );
}
