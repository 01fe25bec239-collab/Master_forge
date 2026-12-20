use super::*;
use catalog::sql;
use rusqlite::{Connection, Params, params};

/// Exact discovery keys. A match is a candidate, never a serving decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Discovery {
    pub execution: [u8; 32],
    pub subject: [u8; 32],
    pub workload: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filter {
    Execution([u8; 32]),
    Subject([u8; 32]),
    Workload([u8; 32]),
}

fn page(db: &Connection, query: &str, args: impl Params, limit: u32) -> Result<Vec<RevisionId>> {
    if limit == 0 {
        return Err(error(50, "Empty page limit. Specify a positive row count."));
    }
    let mut stmt = db.prepare(query).map_err(sql)?;
    stmt.query_map(args, |r| {
        r.get::<_, i64>(0).map(|v| RevisionId::from_raw(v as u64))
    })
    .map_err(sql)?
    .collect::<rusqlite::Result<_>>()
    .map_err(sql)
}

fn number(id: RevisionId) -> Result<i64> {
    i64::try_from(id.raw())
        .map_err(|_| error(51, "Invalid revision. Use an ID returned by this catalog."))
}

impl Snapshot {
    pub fn children(
        &self,
        project: ProjectId,
        parent: RevisionId,
        after: Option<RevisionId>,
        limit: u32,
    ) -> Result<Vec<RevisionId>> {
        self.query(|db,domain| page(db,
            "SELECT child FROM edge WHERE project=? AND parent=? AND child>? ORDER BY child LIMIT ?",
            params![commit::project(db,domain,project)?,number(parent)?,after.map(number).transpose()?.unwrap_or(0),limit],limit))
    }

    pub fn discover(
        &self,
        project: ProjectId,
        filter: Filter,
        after: Option<RevisionId>,
        limit: u32,
    ) -> Result<Vec<RevisionId>> {
        let (column, value) = match filter {
            Filter::Execution(v) => ("execution", v),
            Filter::Subject(v) => ("subject", v),
            Filter::Workload(v) => ("workload", v),
        };
        self.query(|db,domain| page(db,
            &format!("SELECT revision FROM execution_index WHERE project=? AND {column}=? AND revision>? ORDER BY revision LIMIT ?"),
            params![commit::project(db,domain,project)?,value,after.map(number).transpose()?.unwrap_or(0),limit],limit))
    }

    pub fn revision(
        &self,
        project: ProjectId,
        revision: RevisionId,
    ) -> Result<(VerifiedObject, Option<AirIdentity>)> {
        self.query(|db, domain| {
            let key = commit::project(db, domain, project)?;
            let (digest, kind, bytes, root) = db
                .query_row(
                    "SELECT o.digest,o.kind,o.bytes,s.semantic_root FROM revision r
                 JOIN artifact a ON a.project=r.project AND a.id=r.body
                 JOIN object o ON o.domain=a.domain AND o.digest=a.digest
                 LEFT JOIN air_identity s ON s.domain=o.domain AND s.digest=o.digest
                   AND r.type='architecture' AND s.profile='ordered' AND s.schema_version='air-se/2'
                 WHERE r.project=? AND r.id=?",
                    params![key, number(revision)?],
                    |r| {
                        Ok((
                            r.get::<_, [u8; 32]>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, Option<[u8; 32]>>(3)?,
                        ))
                    },
                )
                .map_err(|_| {
                    error(
                        52,
                        "Revision unavailable. Check the project and revision ID.",
                    )
                })?;
            let spec = ObjectSpec::new(
                &kind,
                Bytes::new(bytes as u64),
                ObjectId::from_bytes(digest),
            )?;
            Ok((
                VerifiedObject {
                    domain: DomainId::from_raw(domain as u64),
                    spec,
                },
                root.map(|b| AirIdentity {
                    ordered_root: SemDigest::from_bytes(b),
                }),
            ))
        })
    }
}
