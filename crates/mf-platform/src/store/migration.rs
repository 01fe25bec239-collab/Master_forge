use super::*;
use catalog::sql;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::Path;

// Append-only versions. Existing catalog records and reader projections stay intact.
pub(super) const STEPS: &[&str] = &[
    include_str!("schema.sql"),
    "CREATE UNIQUE INDEX receipt_event ON receipt(project,seq);",
    include_str!("indexes.sql"),
];

fn definitions(script: &str) -> impl Iterator<Item = String> {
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

fn validate(db: &Connection, version: usize) -> Result<()> {
    let mut expected = 0;
    for definition in STEPS[..version]
        .iter()
        .flat_map(|script| definitions(script))
    {
        expected += 1;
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

pub(super) fn upgrade(db: &mut Connection, path: &Path) -> Result<()> {
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql)?;
    if !(0..=STEPS.len() as i64).contains(&version) {
        return Err(incompatible());
    }
    let version = version as usize;
    validate(db, version)?;
    if version == STEPS.len() {
        return Ok(());
    }

    // Pin the old WAL image until validation and publication have both succeeded.
    let old = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
    old.execute_batch("BEGIN; SELECT name FROM sqlite_schema LIMIT 1;")
        .map_err(sql)?;
    let tx = db.transaction().map_err(sql)?;
    cut("migration begin");
    for (i, script) in STEPS.iter().enumerate().skip(version) {
        for statement in definitions(script) {
            let name = statement
                .split_whitespace()
                .nth(if statement.starts_with("CREATE UNIQUE") {
                    3
                } else {
                    2
                })
                .ok_or_else(incompatible)?
                .split('(')
                .next()
                .unwrap();
            cut(&format!("before create {name}"));
            tx.execute_batch(&statement).map_err(sql)?;
            cut(&format!("after create {name}"));
        }
        cut(&format!("before version {}", i + 1));
        tx.pragma_update(None, "user_version", i as i64 + 1)
            .map_err(sql)?;
        cut(&format!("after version {}", i + 1));
    }
    cut("before validation");
    validate(&tx, STEPS.len())?;
    check_data(&tx)?;
    cut("after validation");
    tx.commit().map_err(sql)?;
    cut("migration published");
    drop(old);
    Ok(())
}
