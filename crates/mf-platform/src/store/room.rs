//! One size limit for the whole catalog file. Writes which close work keep a
//! part of it for themselves. The write-ahead log beside the file is not counted.
use super::*;
use rusqlite::Connection;

/// Both in bytes. Ordinary writes stop at the lower one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Room {
    whole: u64,
    ordinary: u64,
}

/// The catalog has no automatic vacuum. Its file never shrinks, and it grows
/// only when no page is free. So both numbers count.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pages {
    file: u64,
    used: u64,
}

impl Pages {
    /// The pages as this transaction leaves them, in bytes.
    pub(crate) fn of(db: &Connection) -> rusqlite::Result<Self> {
        let read = |name| {
            db.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0))
                .map(|n| n as u64)
        };
        let (count, free, size) = (
            read("page_count")?,
            read("freelist_count")?,
            read("page_size")?,
        );
        Ok(Self {
            file: count * size,
            used: (count - free) * size,
        })
    }
}

impl Room {
    pub(super) fn new(limit: Bytes, closing: Bytes) -> Result<Self> {
        if closing.get() < growth::LEAST_CLOSING {
            return Err(error(
                18,
                format!(
                    "The space for closing work is too small to write one stop. Choose at least {} bytes.",
                    growth::LEAST_CLOSING
                ),
            ));
        }
        let ordinary = limit.get().checked_sub(closing.get());
        match ordinary {
            Some(ordinary) if ordinary > 0 => Ok(Self {
                whole: limit.get(),
                ordinary,
            }),
            _ => Err(error(
                18,
                "The space for closing work must be smaller than the catalog limit. Choose a larger limit or a smaller space.",
            )),
        }
    }
    /// Whether an ordinary write may begin.
    pub(crate) fn is_open(&self, now: Pages) -> bool {
        now.used < self.ordinary
    }
    /// Whether an ordinary write that adds so many bytes at most may begin.
    pub(super) fn takes(&self, now: Pages, growth: u64) -> bool {
        let used = now.used.checked_add(growth);
        used.is_some_and(|used| used <= self.ordinary)
    }
    /// Whether an ordinary write left the space for closing work alone.
    pub(crate) fn spares_closing(&self, now: Pages) -> bool {
        now.used <= self.ordinary
    }
    /// Whether the file stays within its limit. A file which is already larger
    /// may use its free pages and never grows.
    pub(crate) fn holds(&self, before: Pages, now: Pages) -> bool {
        now.file <= self.whole.max(before.file)
    }

    /// Begin an ordinary write of the store alone.
    pub(super) fn begin(&self, db: &Connection) -> Result<Pages> {
        let now = Pages::of(db).map_err(catalog::sql)?;
        if self.is_open(now) {
            Ok(now)
        } else {
            Err(catalog_full(Purpose::New))
        }
    }
    /// Check it before its commit. A refusal drops the transaction.
    pub(super) fn end(&self, db: &Connection, before: Pages) -> Result<()> {
        let now = Pages::of(db).map_err(catalog::sql)?;
        if self.spares_closing(now) && self.holds(before, now) {
            Ok(())
        } else {
            Err(catalog_full(Purpose::New))
        }
    }
}

/// What a write uses the catalog for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// New records, rights and work.
    New,
    /// The same, for a request that may need up to this many bytes. That is more
    /// than the room for new work.
    NewUpTo(u64),
    /// A read or a check. It adds one line to the log.
    Read,
    /// Stop, settle or release work, or take back a right.
    Closing,
}
pub(crate) fn catalog_full(purpose: Purpose) -> Diagnostic {
    let message = match purpose {
        Purpose::New => {
            "The catalog has no room for new work. This request had no effect, and nothing is ever deleted to make room. The rest of the limit is kept for stopping and closing open work. To add new work, open the store again with a larger catalog limit."
        }
        Purpose::NewUpTo(bytes) => {
            return error(
                17,
                format!(
                    "This request may need up to {bytes} bytes in the catalog, and less is free for new work. It had no effect, and nothing is ever deleted to make room. The rest of the limit is kept for stopping and closing open work. Send a smaller request, or open the store again with a larger catalog limit."
                ),
            );
        }
        Purpose::Read => {
            "The catalog has no room for this read or check. Each one adds a line to the log in the catalog, so nothing was given out. The rest of the limit is kept for stopping and closing open work. Open the store again with a larger catalog limit and ask again."
        }
        Purpose::Closing => {
            "The catalog has used its whole limit. This request to stop or close work was not carried out in the catalog. Open the store again with a larger catalog limit and send it again."
        }
    };
    error(17, message)
}
