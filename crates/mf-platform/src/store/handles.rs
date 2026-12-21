use super::*;
use catalog::sql;
use commit::{finish, register, write};
use rusqlite::{Connection, params};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

fn denied() -> Diagnostic {
    error(
        30,
        "This grant does not cover the requested bytes. Request a matching grant.",
    )
}

impl Grant {
    pub fn restrict(self, id: ObjectId, range: Range<u64>) -> Result<Self> {
        if range.start > range.end || !self.covers(id, &range) {
            return Err(denied());
        }
        Ok(Self {
            domain: self.domain,
            scope: Some((id, range.start, range.end)),
        })
    }

    fn covers(self, id: ObjectId, range: &Range<u64>) -> bool {
        self.scope.is_none_or(|(allowed, start, end)| {
            allowed == id && start <= range.start && range.end <= end
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Pin {
    object: VerifiedObject,
    backing: BackingId,
    pub(super) owner: i64,
}

impl Pin {
    pub fn backing(self) -> BackingId {
        self.backing
    }
}

pub(super) fn add_pin(db: &Connection, object: VerifiedObject) -> Result<Pin> {
    let backing = register(db, object, None)?;
    cut("before pin");
    let owner = db
        .query_row(
            "INSERT INTO pin(domain,digest) VALUES(?,?) RETURNING owner",
            params![object.domain.raw() as i64, object.id().as_bytes()],
            |r| r.get(0),
        )
        .map_err(sql)?;
    cut("after pin");
    Ok(Pin {
        object,
        backing,
        owner,
    })
}

impl Store {
    /// Verify the entire immutable file before releasing even a narrow byte range.
    pub fn read(
        &self,
        object: VerifiedObject,
        range: Range<u64>,
        grant: Grant,
    ) -> Result<impl Read + use<>> {
        if grant.domain != self.files.domain || !grant.covers(object.id(), &range) {
            return Err(denied());
        }
        if range.start > range.end || range.end > object.spec.length.get() {
            return Err(error(
                31,
                "Invalid byte range. Use ordered bounds inside the object.",
            ));
        }
        let mut file = self.files.verified(object)?;
        file.seek(SeekFrom::Start(range.start)).map_err(io_error)?;
        Ok(file.take(range.end - range.start))
    }

    /// The returned descriptor is opened read-only and covers the entire backing.
    pub fn map_whole(&self, backing: BackingId, grant: Grant) -> Result<File> {
        if grant.domain != self.files.domain || grant.scope.is_some() {
            return Err(denied());
        }
        let (digest, kind, length) = self
            .db
            .query_row(
                "SELECT digest,kind,bytes FROM object WHERE domain=? AND backing=?",
                params![self.domain(), backing.raw() as i64],
                |r| {
                    Ok((
                        r.get::<_, [u8; 32]>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .map_err(|_| error(32, "Backing unavailable. Obtain a current backing handle."))?;
        self.files.verified(VerifiedObject {
            domain: grant.domain,
            spec: ObjectSpec::new(&kind, Bytes::new(length), ObjectId::from_bytes(digest))?,
        })
    }

    pub fn pin(&mut self, object: VerifiedObject) -> Result<Pin> {
        self.files.durable(object)?;
        self.reap();
        let tx = self.db.transaction().map_err(sql)?;
        let pin = add_pin(&tx, object)?;
        finish(tx)?;
        Ok(pin)
    }

    pub fn release(&mut self, pin: Pin) -> Result<()> {
        if pin.object.domain != self.files.domain {
            return Err(denied());
        }
        self.reap();
        let n = write(
            &self.db,
            "release",
            "DELETE FROM pin WHERE domain=? AND digest=? AND owner=?",
            params![self.domain(), pin.object.id().as_bytes(), pin.owner],
        )?;
        if n != 1 {
            return Err(error(
                33,
                "This pin is no longer active. Obtain a fresh pin.",
            ));
        }
        Ok(())
    }

    /// Reclaim only unpublished or unreferenced bytes. The writer lock fences put,
    /// commit and collection. A kill between catalog removal and unlink leaves an orphan.
    pub fn gc(&mut self, epoch: u64) -> Result<u64> {
        self.reap();
        self.files.used = None;
        let mut removed = 0;
        let domain = self.domain();
        for bucket in fs::read_dir(&self.files.objects).map_err(io_error)? {
            let bucket = bucket.map_err(io_error)?;
            if !bucket.file_type().map_err(io_error)?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(bucket.path()).map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                let name = entry.file_name();
                let Some(hex) = name.to_str() else { continue };
                if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let digest = std::array::from_fn(|i| {
                    u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()
                });
                if self.files.path(ObjectId::from_bytes(digest)) != entry.path()
                    || !entry.file_type().map_err(io_error)?.is_file()
                {
                    continue;
                }
                let args = params![domain, digest];
                let referenced: bool = self
                    .db
                    .query_row(
                        "SELECT
                    EXISTS(SELECT 1 FROM artifact WHERE domain=?1 AND digest=?2) OR
                    EXISTS(SELECT 1 FROM pin WHERE domain=?1 AND digest=?2) OR
                    EXISTS(SELECT 1 FROM part WHERE domain=?1 AND (manifest=?2 OR chunk=?2)) OR
                    EXISTS(SELECT 1 FROM replica WHERE domain=?1 AND digest=?2) OR
                    EXISTS(SELECT 1 FROM air_identity WHERE domain=?1 AND digest=?2)",
                        args,
                        |r| r.get(0),
                    )
                    .map_err(sql)?;
                if referenced {
                    continue;
                }
                write(
                    &self.db,
                    "unregister",
                    "DELETE FROM object WHERE domain=? AND digest=?",
                    args,
                )?;
                let domain_root = self.files.objects.parent().unwrap().parent().unwrap();
                let trash =
                    files::directory(&files::directory(domain_root, "trash")?, &epoch.to_string())?;
                cut("before tombstone");
                fs::rename(entry.path(), trash.join(hex)).map_err(io_error)?;
                files::sync_dir(&trash)?;
                files::sync_dir(&bucket.path())?;
                cut("after tombstone");
                removed += 1;
            }
        }
        Ok(removed)
    }
}
