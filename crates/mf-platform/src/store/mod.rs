//! Local immutable objects and their transactional catalog.
mod catalog;
mod commit;
mod files;
mod growth;
mod queries;
mod room;
pub use queries::{Discovery, Filter};
mod handles;
mod migration;
mod segment;
pub use catalog::{Config, Snapshot, Store};
pub use commit::{AirIdentity, Change, Head, RevisionType};
use files::Files;
pub(crate) use files::{is_upload, upload_uuid};
pub(crate) use growth::Growth;
pub use handles::Pin;
use mf_types::ProjectId;
use mf_types::{Area, Bytes, Diagnostic, DomainId, ErrorCode, ObjectId, ObjectType};
use mf_types::{BackingId, RequestId, RevisionId, SemDigest};
pub use room::Purpose;
pub(crate) use room::{Pages, Room, catalog_full};
pub(crate) use segment::Staged;
use std::io;

#[cfg(test)]
mod tests;

pub type Result<T> = std::result::Result<T, Diagnostic>;

fn error(n: u16, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(ErrorCode::of(Area::Store, n), message)
}

fn io_error(e: io::Error) -> Diagnostic {
    error(
        1,
        format!("Store I/O failed ({e}). Check the local volume and retry."),
    )
}

/// Internal storage boundary. Callers receive only broker projections.
#[derive(Clone, Copy, Debug)]
pub struct Grant {
    domain: DomainId,
    scope: Option<(ObjectId, u64, u64)>,
}

impl Grant {
    #[cfg(test)]
    pub(crate) fn fixed(domain: DomainId) -> Self {
        Self {
            domain,
            scope: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectSpec {
    pub kind: ObjectType,
    pub length: Bytes,
    pub expected: ObjectId,
}

impl ObjectSpec {
    /// Ingest only names for which the object contract defines an identity.
    pub fn new(name: &str, length: Bytes, expected: ObjectId) -> Result<Self> {
        let kind = ObjectType::ALL
            .into_iter()
            .find(|t| t.name() == name)
            .ok_or_else(|| {
                error(
                    2,
                    "Unsupported object type. Supply blob, manifest or air-segment bytes.",
                )
            })?;
        Ok(Self {
            kind,
            length,
            expected,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerifiedObject {
    domain: DomainId,
    spec: ObjectSpec,
}

impl VerifiedObject {
    pub fn id(self) -> ObjectId {
        self.spec.expected
    }
    pub fn spec(self) -> ObjectSpec {
        self.spec
    }
}

#[inline]
pub(crate) fn cut(_name: &str) {
    #[cfg(test)]
    tests::publication::record(std::path::Path::new(_name));
    #[cfg(test)]
    tests::room::pass(_name);
    #[cfg(test)]
    if std::env::var("MF_TEST_CUT").as_deref() == Ok(_name)
        && std::env::var_os("MF_TEST_ACTION").is_some()
    {
        use std::io::Write;
        println!("\n\x1eMF-CUT:{_name}\x1f");
        io::stdout().flush().unwrap();
        let mut line = String::new();
        io::stdin().read_line(&mut line).unwrap();
        panic!("parent disconnected at {_name}");
    }
}

impl Store {
    pub(crate) fn managed(
        root: &std::path::Path,
        domain: DomainId,
        config: Config,
    ) -> Result<Self> {
        Self::connect(
            root,
            Grant {
                domain,
                scope: None,
            },
            config,
            true,
        )
    }
    pub(crate) fn stage(&mut self, data: &[u8]) -> Result<VerifiedObject> {
        let kind = ObjectType::BLOB;
        let length = Bytes::new(data.len() as u64);
        let spec = ObjectSpec {
            kind,
            length,
            expected: kind.id_of(data),
        };
        let object = self.put_bytes(spec, data, self.config.segment_limit)?;
        self.files.durable(object)?;
        Ok(object)
    }
    /// Stage every part of one request. `rest` counts the rows of the request
    /// which do not register or pin a part. If the catalog may have no room for
    /// all of its rows, no part is staged, and none stays which a killed request
    /// left.
    pub(crate) fn stage_all<'a>(
        &mut self,
        parts: impl Iterator<Item = &'a [u8]> + Clone,
        rest: impl FnOnce(&mut Growth<'_>) -> Result<()>,
    ) -> Result<Vec<VerifiedObject>> {
        let count = parts.clone().count() as u64;
        if let Err(e) = self.admit(count, rest) {
            if e.code == catalog_full(Purpose::New).code {
                for part in parts {
                    self.drop_object(ObjectType::BLOB.id_of(part))?;
                }
            }
            return Err(e);
        }
        parts.map(|part| self.stage(part)).collect()
    }
    /// Refuse a request before it stages a byte, unless all of its rows surely
    /// fit below the closing space: those for this many objects and the rest.
    pub(super) fn admit(
        &self,
        objects: u64,
        rest: impl FnOnce(&mut Growth<'_>) -> Result<()>,
    ) -> Result<()> {
        let now = self.config.room.begin(&self.db)?;
        let mut growth = Growth::new(&self.db)?;
        growth.objects(objects)?;
        rest(&mut growth)?;
        if self.config.room.takes(now, growth.bytes()) {
            Ok(())
        } else {
            Err(catalog_full(Purpose::New))
        }
    }
    /// Take back staged bytes which no transaction registered.
    pub(crate) fn unstage(&mut self, objects: &[VerifiedObject]) -> Result<()> {
        objects.iter().try_for_each(|o| self.drop_object(o.id()))
    }
    pub(crate) fn retain(db: &rusqlite::Connection, object: VerifiedObject) -> Result<()> {
        handles::add_pin(db, object).map(drop)
    }
}

impl Store {
    pub(crate) fn excerpt(&self, id: ObjectId, range: std::ops::Range<u64>) -> Result<Vec<u8>> {
        use std::io::Read;
        let length = self
            .db
            .query_row(
                "SELECT bytes FROM object WHERE domain=? AND digest=? AND kind='blob'",
                rusqlite::params![self.domain(), id.as_bytes()],
                |r| r.get::<_, i64>(0),
            )
            .map_err(catalog::sql)?;
        let domain = self.files.domain;
        let object = VerifiedObject {
            domain,
            spec: ObjectSpec {
                expected: id,
                length: Bytes::new(length as u64),
                kind: ObjectType::BLOB,
            },
        };
        let grant = Grant {
            domain,
            scope: Some((id, range.start, range.end)),
        };
        let mut bytes = Vec::new();
        self.read(object, range, grant)?
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        Ok(bytes)
    }
}
impl Store {
    pub(crate) fn verify_pins(&self) -> Result<()> {
        let mut stmt=self.db.prepare("SELECT DISTINCT digest,kind,bytes FROM pin JOIN object USING(domain,digest) WHERE domain=?").map_err(catalog::sql)?;
        let mut rows = stmt.query([self.domain()]).map_err(catalog::sql)?;
        while let Some(row) = rows.next().map_err(catalog::sql)? {
            let id = ObjectId::from_bytes(row.get(0).map_err(catalog::sql)?);
            let kind: String = row.get(1).map_err(catalog::sql)?;
            let length = Bytes::new(row.get::<_, i64>(2).map_err(catalog::sql)? as u64);
            self.files.verified(VerifiedObject {
                domain: self.files.domain,
                spec: ObjectSpec::new(&kind, length, id)?,
            })?;
        }
        Ok(())
    }
}
