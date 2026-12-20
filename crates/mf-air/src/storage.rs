//! Move a finished, closed root to a pinned segment. Only a successful seal
//! retires the local root. A restored root always gets a fresh local ID.
use crate::*;
use mf_types::{
    ObjectType, RequestId,
    segment::{SealRequest, SegmentError, SegmentHandle, SegmentStore},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StorageError {
    Graph(Error),
    Store(SegmentError),
    Integrity,
}
impl From<Error> for StorageError {
    fn from(e: Error) -> Self {
        Self::Graph(e)
    }
}
impl From<SegmentError> for StorageError {
    fn from(e: SegmentError) -> Self {
        Self::Store(e)
    }
}
impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Graph(e) => e.fmt(f),
            Self::Store(e) => e.fmt(f),
            Self::Integrity => {
                f.write_str("stored segment changed, restore it from a verified copy")
            }
        }
    }
}
impl std::error::Error for StorageError {}

#[must_use = "retain this handle until the pin is explicitly released"]
#[derive(Debug)]
pub struct Sealed {
    handle: SegmentHandle,
    len: usize,
    ordered: SemDigest,
}
impl Sealed {
    pub fn handle(&self) -> SegmentHandle {
        self.handle
    }
    pub fn release(&self, store: &mut impl SegmentStore) -> Result<(), SegmentError> {
        store.release(self.handle)
    }
}
#[derive(Debug)]
pub enum Admission {
    Resident(RootId),
    /// Caller retains this pin and retries the original request after any
    /// old readers have released their snapshots.
    Spilled(Sealed),
}

impl Arena {
    pub fn admit_or_seal(
        &mut self,
        b: &AirBuilder,
        root: usize,
        finished: RootId,
        request: RequestId,
        store: &mut impl SegmentStore,
    ) -> Result<Admission, StorageError> {
        match self.intern(b, root) {
            Ok(id) => Ok(Admission::Resident(id)),
            Err(Error::Limit) => self.seal(finished, request, store).map(Admission::Spilled),
            Err(e) => Err(e.into()),
        }
    }

    pub fn seal(
        &mut self,
        root: RootId,
        request: RequestId,
        store: &mut impl SegmentStore,
    ) -> Result<Sealed, StorageError> {
        let reader = self.read(root)?;
        self.clear_cache();
        let _work = self.reserve(memory::scratch(reader.bytes()))?;
        let b = reader.graph();
        let last = b.rows().len() - 1;
        let ordered = b.ordered(last)?;
        let bytes = b.encode_segment(last)?;
        let expected = ObjectType::AIR_SEGMENT.id_of(&bytes);
        let handle = store.seal(SealRequest {
            request,
            bytes: &bytes,
            expected,
        })?;
        if handle.id() != expected {
            return Err(StorageError::Integrity);
        }
        self.retire(root);
        Ok(Sealed {
            handle,
            len: bytes.len(),
            ordered,
        })
    }

    pub fn restore(
        &mut self,
        segment: &Sealed,
        store: &impl SegmentStore,
        lock: &[Definition],
        limits: Limits,
    ) -> Result<RootId, StorageError> {
        if segment.len > limits.bytes {
            return Err(Error::Limit.into());
        }
        let _read = self.reserve(segment.len)?;
        let _work = self.reserve(memory::decode_work(segment.len, lock, limits))?;
        let bytes = store.read(&segment.handle)?;
        if bytes.len() != segment.len {
            return Err(StorageError::Integrity);
        }
        let b = decode(&bytes, segment.handle.id(), lock, limits)?;
        let last = b.rows().len() - 1;
        if b.ordered(last)? != segment.ordered {
            return Err(StorageError::Integrity);
        }
        Ok(self.intern(&b, last)?)
    }
}
