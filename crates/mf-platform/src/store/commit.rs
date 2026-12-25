use super::*;
use catalog::{project_key, sql};
use rusqlite::{Connection, OptionalExtension, Params, Transaction, params};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    pub revision: Option<RevisionId>,
    pub generation: u64,
}

impl Head {
    /// An explicit expectation for the first write.
    pub const EMPTY: Self = Self {
        revision: None,
        generation: 0,
    };

    fn at(n: u64) -> Self {
        Self {
            revision: Some(RevisionId::from_raw(n)),
            generation: n,
        }
    }
}

/// Validated by the AIR caller. Object identity and semantic identity are distinct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AirIdentity {
    pub ordered_root: SemDigest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevisionType {
    Architecture,
    Mechanism,
    Dataset,
    Config,
    Proof,
    Model,
    Knowledge,
    Finding,
    Evaluation,
    Extension,
    Report,
    MetricPartition,
    Environment,
}

impl RevisionType {
    fn name(self) -> &'static str {
        match self {
            Self::Architecture => "architecture",
            Self::Mechanism => "mechanism",
            Self::Dataset => "dataset",
            Self::Config => "config",
            Self::Proof => "proof",
            Self::Model => "model",
            Self::Knowledge => "knowledge",
            Self::Finding => "finding",
            Self::Evaluation => "evaluation",
            Self::Extension => "extension",
            Self::Report => "report",
            Self::MetricPartition => "metric_partition",
            Self::Environment => "environment",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Change<'a> {
    pub request: RequestId,
    pub revision_type: RevisionType,
    /// Applies to all artifacts in this change.
    pub license_id: &'a str,
    pub body: VerifiedObject,
    pub dependencies: &'a [VerifiedObject],
    pub air: Option<AirIdentity>,
    pub discovery: Option<Discovery>,
}

pub(super) fn project(db: &Connection, domain: i64, id: ProjectId) -> Result<i64> {
    project_key(db, domain, id)?
        .ok_or_else(|| error(20, "Project unavailable. Open a project in this domain."))
}

fn head(db: &Connection, key: i64) -> Result<Head> {
    db.query_row(
        "SELECT revision,generation FROM head WHERE project=? AND name='main'",
        [key],
        |r| {
            Ok(Head {
                revision: Some(RevisionId::from_raw(r.get::<_, i64>(0)? as u64)),
                generation: r.get::<_, i64>(1)? as u64,
            })
        },
    )
    .optional()
    .map_err(sql)
    .map(|h| h.unwrap_or(Head::EMPTY))
}

impl Snapshot {
    pub fn head(&self, id: ProjectId) -> Result<Head> {
        self.query(|db, domain| head(db, project(db, domain, id)?))
    }
}

pub(super) fn write(
    db: &Connection,
    name: &str,
    statement: &str,
    args: impl Params,
) -> Result<usize> {
    cut(&format!("before {name}"));
    let n = db.execute(statement, args).map_err(sql)?;
    cut(&format!("after {name}"));
    Ok(n)
}

/// One statement that begins new work, in its own transaction.
pub(super) fn write_new(
    db: &Connection,
    room: Room,
    name: &str,
    statement: &str,
    args: impl Params,
) -> Result<()> {
    let tx = db.unchecked_transaction().map_err(sql)?;
    let before = room.begin(&tx)?;
    cut(&format!("before {name}"));
    tx.execute(statement, args).map_err(sql)?;
    room.end(&tx, before)?;
    tx.commit().map_err(sql)?;
    cut(&format!("after {name}"));
    Ok(())
}

pub(super) fn register(
    db: &Connection,
    object: VerifiedObject,
    air: Option<AirIdentity>,
) -> Result<BackingId> {
    let spec = object.spec;
    let length = i64::try_from(spec.length.get()).map_err(|_| {
        error(
            26,
            "Object too large for this catalog. Use a smaller object.",
        )
    })?;
    let domain = object.domain.raw() as i64;
    write(
        db,
        "object",
        "INSERT INTO object(domain,digest,kind,bytes,born) VALUES(?,?,?,?,unixepoch())
        ON CONFLICT(domain,digest) DO NOTHING",
        params![domain, spec.expected.as_bytes(), spec.kind.name(), length],
    )?;
    write(
        db,
        "identity_decision",
        "INSERT INTO identity_decision VALUES(?,?,?) ON CONFLICT(domain,digest) DO NOTHING",
        params![
            domain,
            spec.expected.as_bytes(),
            air.map(|a| *a.ordered_root.as_bytes())
        ],
    )?;
    db.query_row(
        "SELECT backing FROM object WHERE domain=? AND digest=? AND kind=? AND bytes=?",
        params![domain, spec.expected.as_bytes(), spec.kind.name(), length],
        |r| r.get::<_, i64>(0).map(|id| BackingId::from_raw(id as u64)),
    )
    .map_err(sql)
}

pub(super) fn finish(tx: Transaction<'_>) -> Result<()> {
    cut("before commit");
    tx.commit().map_err(sql)?;
    cut("after commit");
    Ok(())
}

impl Store {
    /// Publish the closure only after each object is installed and independently verified.
    /// One local branch per project. Its revision number advances with its generation.
    pub fn commit(
        &mut self,
        id: ProjectId,
        expected: Option<Head>,
        change: Change<'_>,
    ) -> Result<Head> {
        let prior = expected.ok_or_else(|| {
            error(
                21,
                "Expected head missing. Supply the observed head or an explicit empty head.",
            )
        })?;
        if change.license_id.trim().is_empty() {
            return Err(error(27, "Artifact license missing. Supply a license ID."));
        }
        if (change.revision_type == RevisionType::Architecture) != change.air.is_some() {
            return Err(error(
                25,
                "Supply an AIR identity exactly for architecture revisions.",
            ));
        }
        let domain = self.domain();
        let request = change.request.raw().to_le_bytes();
        let body = change.body.id();
        let objects = || std::iter::once(change.body).chain(change.dependencies.iter().copied());
        let mut payload = Vec::new();
        payload.extend(prior.generation.to_le_bytes());
        payload.push(prior.revision.is_some() as u8);
        payload.extend(prior.revision.map_or(0, RevisionId::raw).to_le_bytes());
        payload.push(change.air.is_some() as u8);
        if let Some(air) = change.air {
            payload.extend(air.ordered_root.as_bytes());
        }
        for object in objects() {
            self.files.durable(object)?;
            payload.extend(object.id().as_bytes());
        }
        if let Some(keys) = change.discovery {
            // The extra discriminator distinguishes this suffix from three more object IDs.
            payload.push(1);
            payload.extend(keys.execution);
            payload.extend(keys.subject);
            payload.extend(keys.workload);
        }
        let mut hash = blake3::Hasher::new();
        hash.update(&payload);
        hash.update(change.revision_type.name().as_bytes());
        hash.update(&[0]);
        hash.update(change.license_id.as_bytes());
        let envelope = hash.finalize();
        self.reap();
        cut("before begin");
        let tx = self.db.transaction().map_err(sql)?;
        cut("after begin");
        let key = project(&tx, domain, id)?;
        // The first registration fixes both presence and value, including
        // registrations made by pins and dependencies in other projects.
        let registered = tx
            .query_row(
                "SELECT semantic_root FROM identity_decision WHERE domain=? AND digest=?",
                params![domain, body.as_bytes()],
                |r| r.get::<_, Option<[u8; 32]>>(0),
            )
            .optional()
            .map_err(sql)?;
        if registered.is_some_and(|root| root != change.air.map(|air| *air.ordered_root.as_bytes()))
        {
            return Err(error(
                25,
                "The AIR identity differs from the registered body. Check the original identity.",
            ));
        }
        let replay = tx
            .query_row(
                "SELECT r.revision,e.payload,v.type,a.license_id
            FROM receipt r JOIN event e USING(project,seq)
            JOIN revision v ON v.project=r.project AND v.id=r.revision
            JOIN artifact a ON a.project=v.project AND a.id=v.body
            WHERE r.project=? AND r.request=?",
                params![key, request],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)? as u64,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(sql)?;
        if let Some((n, bytes, kind, license)) = replay {
            return if bytes == payload
                && kind == change.revision_type.name()
                && license == change.license_id
            {
                Ok(Head::at(n))
            } else {
                Err(error(
                    22,
                    "Request already used for a different change. Use a fresh request ID.",
                ))
            };
        }
        if head(&tx, key)? != prior {
            return Err(error(
                23,
                "The project head changed. Read a new snapshot before committing.",
            ));
        }
        cut("after guard");
        let before = self.config.room.begin(&tx)?;
        let next = prior
            .generation
            .checked_add(1)
            .and_then(|n| i64::try_from(n).ok())
            .ok_or_else(|| error(24, "No generation remains. Keep the prior revision."))?;
        for o in objects() {
            register(&tx, o, if o == change.body { change.air } else { None })?;
            let written = write(
                &tx,
                "artifact",
                "INSERT INTO artifact(project,domain,id,digest,media_type,classification,license_id)
                VALUES(?1,?2,?3,?3,?4,'local',?5) ON CONFLICT(project,id)
                DO UPDATE SET license_id=excluded.license_id WHERE license_id=excluded.license_id",
                params![key, domain, o.id().as_bytes(), o.spec.kind.name(),change.license_id],
            )?;
            if written != 1 {
                return Err(error(
                    28,
                    "Artifact license differs. Check the original license ID.",
                ));
            }
        }
        if let (None, Some(air)) = (registered, change.air) {
            write(
                &tx,
                "air_identity",
                "INSERT INTO air_identity VALUES(?,?,'ordered','air-se/2',?)",
                params![domain, body.as_bytes(), air.ordered_root.as_bytes()],
            )?;
        }
        write(
            &tx,
            "revision",
            "INSERT INTO revision VALUES(?,?,?,?,'local',unixepoch())",
            params![key, next, change.revision_type.name(), body.as_bytes()],
        )?;
        if let Some(keys) = change.discovery {
            write(
                &tx,
                "execution_index",
                "INSERT INTO execution_index VALUES(?,?,?,?,?)",
                params![key, next, keys.execution, keys.subject, keys.workload],
            )?;
        }
        for (i, dep) in change.dependencies.iter().enumerate() {
            write(
                &tx,
                "revision_object",
                "INSERT INTO revision_object VALUES(?,?,?,?)",
                params![key, next, i as i64, dep.id().as_bytes()],
            )?;
        }
        if let Some(parent) = prior.revision {
            write(
                &tx,
                "edge",
                "INSERT INTO edge VALUES(?,?,?,'parent')",
                params![key, next, parent.raw() as i64],
            )?;
        }
        let updated = write(
            &tx,
            "head",
            "INSERT INTO head VALUES(?1,'main',?2,?2)
            ON CONFLICT(project,name) DO UPDATE SET revision=?2,generation=?2 WHERE generation=?3",
            params![key, next, prior.generation as i64],
        )?;
        if updated != 1 {
            return Err(error(
                23,
                "Stale generation. Read a new snapshot before committing.",
            ));
        }
        write(
            &tx,
            "event",
            "INSERT INTO event VALUES(?1,?2,'local',?2,?3,'local','revision',?4,?5)",
            params![key, next, request, payload, envelope.as_bytes()],
        )?;
        write(
            &tx,
            "outbox",
            "INSERT INTO outbox VALUES(?,?)",
            params![key, next],
        )?;
        write(
            &tx,
            "receipt",
            "INSERT INTO receipt VALUES(?1,?2,?3,?3)",
            params![key, request, next],
        )?;
        self.config.room.end(&tx, before)?;
        finish(tx)?;
        cut("before reply");
        Ok(Head::at(next as u64))
    }
}
