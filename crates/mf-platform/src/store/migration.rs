use super::*;
use catalog::sql;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::Path;

// Append-only versions. Existing catalog records and reader projections stay intact.
pub(super) const STEPS: &[&str] = &[
    include_str!("schema.sql"),
    "CREATE UNIQUE INDEX receipt_event ON receipt(project,seq);",
    include_str!("indexes.sql"),
    include_str!("constraints.sql"),
    // Decisions outlive physical backings, including the decision of no AIR root.
    "CREATE TABLE identity_decision (
       domain INTEGER REFERENCES domain, digest BLOB CHECK(length(digest)=32),
       semantic_root BLOB CHECK(length(semantic_root)=32), PRIMARY KEY(domain,digest)
     ) STRICT;",
];

pub(super) fn definitions(script: &str) -> impl Iterator<Item = String> {
    script
        .split(';')
        .map(|statement| {
            statement
                .lines()
                .filter(|line| !line.trim_start().starts_with("--"))
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_owned()
        })
        .filter(|statement| !statement.is_empty())
}

fn incompatible() -> Diagnostic {
    error(
        40,
        "Catalog version or schema differs. Keep the original and use a compatible reader.",
    )
}

fn name(statement: &str) -> Result<&str> {
    statement
        .split_whitespace()
        .nth(if statement.starts_with("CREATE UNIQUE") {
            3
        } else {
            2
        })
        .and_then(|s| s.split('(').next())
        .ok_or_else(incompatible)
}

// SQLite changes these constraints by replacing the table. The definition
// and identifier are private constants. The old WAL image stays pinned.
pub(super) fn rebuild(db: &Connection, statement: &str) -> Result<()> {
    let table = name(statement)?;
    cut(&format!("before rebuild {table}"));
    db.execute_batch(&format!(
        "CREATE TEMP TABLE original AS SELECT * FROM {table};
        DROP TABLE {table};"
    ))
    .map_err(sql)?;
    cut(&format!("after drop {table}"));
    db.execute_batch(statement).map_err(sql)?;
    cut(&format!("before copy {table}"));
    db.execute_batch(&format!("INSERT INTO {table} SELECT * FROM original; DROP TABLE temp.original;")).map_err(|_|
        error(42,"Legacy metadata does not meet the new constraints. Retain the old reader and supply missing source metadata."))?;
    cut(&format!("after rebuild {table}"));
    Ok(())
}

// The first managed version kept its control entries in one column. They stay
// as they are, and the chain of the second version continues them.
const WRITER: &[&str] = &[include_str!("writer.sql"), include_str!("chain.sql")];

fn validate(db: &Connection, version: usize) -> Result<()> {
    let mut schema = std::collections::BTreeMap::new();
    for definition in STEPS
        .iter()
        .chain(WRITER)
        .take(version)
        .flat_map(|script| definitions(script))
    {
        schema.insert(name(&definition)?.to_owned(), definition);
    }
    let expected = schema.len() as i64;
    for definition in schema.into_values() {
        let found: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE sql=?)",
                [definition],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if !found {
            return Err(incompatible());
        }
    }
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if count != expected {
        return Err(incompatible());
    }
    Ok(())
}

fn check_data(db: &Connection) -> Result<()> {
    let integrity: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(sql)?;
    let broken = db
        .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
        .optional()
        .map_err(sql)?;
    if integrity != "ok" || broken.is_some() {
        return Err(error(
            41,
            "Catalog integrity check failed. Retain the old catalog for recovery.",
        ));
    }
    Ok(())
}

pub(super) fn upgrade(
    db: &mut Connection,
    path: &Path,
    quotas: &std::collections::BTreeMap<DomainId, Bytes>,
    conflict: bool,
    managed: bool,
    room: Room,
) -> Result<()> {
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql)?;
    let latest = STEPS.len() + if managed { WRITER.len() } else { 0 };
    if !(0..=latest as i64).contains(&version) {
        return Err(incompatible());
    }
    let version = version as usize;
    // Only an empty database can become a new managed catalog. A plain
    // catalog has no authenticated prefix to authorize that transition.
    if managed && (1..=STEPS.len()).contains(&version) {
        return Err(incompatible());
    }
    validate(db, version)?;
    if version >= 4 && conflict {
        return Err(error(
            42,
            "Active domain quotas conflict. Supply one value.",
        ));
    }
    if version == latest {
        return Ok(());
    }

    // Pin the old WAL image until validation and publication have both succeeded.
    let old = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
    old.execute_batch("BEGIN; SELECT name FROM sqlite_schema LIMIT 1;")
        .map_err(sql)?;
    // Private migration connection, before Store::open exposes a writer. Disable
    // automatic FK actions only for table replacement, then check every FK
    // before commit. Any error closes this connection and rolls back the DDL.
    db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA temp_store=MEMORY;")
        .map_err(sql)?;
    let tx = db.transaction().map_err(sql)?;
    cut("migration begin");
    let before = Pages::of(&tx).map_err(sql)?;
    for (i, script) in STEPS
        .iter()
        .chain(WRITER)
        .take(latest)
        .enumerate()
        .skip(version)
    {
        if i == 3 {
            let needs = tx
                .prepare("SELECT id FROM domain WHERE quota_bytes IS NULL ORDER BY id")
                .map_err(sql)?
                .query_map([], |r| {
                    r.get::<_, i64>(0).map(|v| DomainId::from_raw(v as u64))
                })
                .map_err(sql)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sql)?;
            let required = needs.iter().map(|id| id.raw()).collect::<Vec<_>>();
            if conflict {
                return Err(error(
                    42,
                    format!(
                        "Active domain quotas conflict. Supply one value and explicit quotas for legacy domains {required:?}."
                    ),
                ));
            }
            let values = needs.iter().map(|id| {
                quotas.get(id).and_then(|q|i64::try_from(q.get()).ok())
                    .ok_or_else(||error(42,format!("Legacy domains {required:?} require explicit quotas. Supply a valid quota for domain {}.",id.raw())))
            }).collect::<Result<Vec<_>>>()?;
            cut("before legacy quota");
            for (id, quota) in needs.into_iter().zip(values) {
                tx.execute(
                    "UPDATE domain SET quota_bytes=? WHERE id=? AND quota_bytes IS NULL",
                    [quota, id.raw() as i64],
                )
                .map_err(sql)?;
            }
            cut("after legacy quota");
            for statement in definitions(script) {
                rebuild(&tx, &statement)?;
            }
            let index = definitions(STEPS[2])
                .find(|s| s.starts_with("CREATE INDEX by_digest "))
                .ok_or_else(incompatible)?;
            tx.execute_batch(&index).map_err(sql)?;
        } else {
            for statement in definitions(script) {
                let name = name(&statement)?;
                cut(&format!("before create {name}"));
                tx.execute_batch(&statement).map_err(sql)?;
                cut(&format!("after create {name}"));
            }
        }
        if i == 4 {
            // Released request records may be the only remaining evidence
            // of a segment that was collected by the previous version.
            commit::write(&tx,"backfill decisions",
                "INSERT INTO identity_decision
                 SELECT ids.domain,ids.digest,s.semantic_root
                 FROM (SELECT domain,digest FROM object UNION SELECT domain,digest FROM segment_request) ids
                 LEFT JOIN air_identity s ON s.domain=ids.domain AND s.digest=ids.digest
                 AND s.profile='ordered' AND s.schema_version='air-se/2'", [])?;
        }
        cut(&format!("before version {}", i + 1));
        tx.pragma_update(None, "user_version", i as i64 + 1)
            .map_err(sql)?;
        cut(&format!("after version {}", i + 1));
    }
    cut("before validation");
    validate(&tx, latest)?;
    check_data(&tx)?;
    // A new catalog must fit its limit. The steps for one that exists may make it
    // grow past the limit, for a catalog that does not open can stop nothing. No
    // later write of any handle does so.
    if version == 0 {
        room.end(&tx, before)?;
    }
    cut("after validation");
    tx.commit().map_err(sql)?;
    cut("migration published");
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA temp_store=DEFAULT;")
        .map_err(sql)?;
    drop(old);
    Ok(())
}
