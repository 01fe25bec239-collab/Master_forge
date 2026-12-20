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
        4096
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
    let db = Connection::open(root.0.join("catalog.sqlite")).unwrap();
    for step in &migration::STEPS[..3] {
        db.execute_batch(step).unwrap();
    }
    db.execute_batch(
        "PRAGMA user_version=3; INSERT INTO domain VALUES(1,'private','local',NULL);
        INSERT INTO project VALUES(1,1,10,'project',1);",
    )
    .unwrap();
    drop(db);
    let mut store = open(&root);
    assert_eq!(version(&store.db), 4);
    assert!(store.snapshot().unwrap().has_project(PROJECT).unwrap());
    assert_eq!(
        store
            .db
            .query_row("SELECT quota_bytes FROM domain", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4096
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
