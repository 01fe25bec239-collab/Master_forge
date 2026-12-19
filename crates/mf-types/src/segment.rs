//! The frozen storage interface for finished, sealed AIR segments (wave 1).
//!
//! The AIR store hands a sealed segment to a store when its memory is short, and reads
//! it back later. `mf-air` depends on this trait only, never on the store. The real
//! store implements it in `mf-platform`. Both sides test against [`examples`].
//!
//! Rules (the contract):
//! 1. `seal` checks that the bytes have the expected object ID of type
//!    [`ObjectType::AIR_SEGMENT`] before anything is kept. A mismatch keeps nothing.
//! 2. When `seal` returns a handle the bytes are durable and pinned once by that handle.
//! 3. The same request ID with the same bytes returns the same handle again and adds no
//!    pin. The same request ID with other bytes is a conflict and changes nothing.
//! 4. A new request ID for bytes that are already kept returns a new handle: a second pin.
//! 5. `read` returns exactly the sealed bytes while the handle is pinned. The store
//!    checks the object ID on every read; damaged bytes are never returned.
//! 6. `release` drops the pin of that handle. A released handle is refused afterwards.
//!    Bytes without any pin may be collected; other handles to them stay valid.
//! 7. A segment above the store's limit is refused before anything is kept.
//! 8. Every error leaves the store as it was before the call.

use crate::id::RequestId;
use crate::object::{ObjectId, ObjectType};
use crate::units::Bytes;
use std::fmt;

/// A request to keep one sealed segment.
#[derive(Clone, Copy, Debug)]
pub struct SealRequest<'a> {
    /// The request ID. A repeat carries the same ID.
    pub request: RequestId,
    /// The complete segment bytes.
    pub bytes: &'a [u8],
    /// The object ID the caller computed with [`ObjectType::AIR_SEGMENT`].
    pub expected: ObjectId,
}

/// A pin on one kept segment. The store checks every handle on every use.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct SegmentHandle {
    id: ObjectId,
    pin: u64,
}

impl SegmentHandle {
    /// Made by a store. Holding a handle proves nothing; the store looks it up.
    pub const fn new(id: ObjectId, pin: u64) -> Self {
        Self { id, pin }
    }

    /// The object ID of the segment.
    pub const fn id(&self) -> ObjectId {
        self.id
    }

    /// The pin number given by the store.
    pub const fn pin(&self) -> u64 {
        self.pin
    }
}

/// Why a segment call was refused. The store is unchanged after each of these.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SegmentError {
    /// The bytes do not have the expected object ID.
    DigestMismatch {
        /// What the caller expected.
        expected: ObjectId,
        /// What the bytes give.
        actual: ObjectId,
    },
    /// The segment is larger than the store accepts.
    TooLarge {
        /// The store's limit.
        limit: Bytes,
        /// The segment's size.
        size: Bytes,
    },
    /// The request ID was used before for other bytes.
    Conflict {
        /// The repeated request ID.
        request: RequestId,
    },
    /// The handle is unknown to this store.
    UnknownHandle,
    /// The handle was released before.
    Released,
    /// The kept bytes no longer match their object ID.
    Damaged {
        /// The segment that failed its check.
        id: ObjectId,
    },
    /// The store cannot work now, with the reason in plain words.
    Unavailable(String),
}

impl fmt::Display for SegmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DigestMismatch { expected, actual } => write!(
                f,
                "the segment bytes give object ID {actual}, not the expected {expected}; nothing was kept"
            ),
            Self::TooLarge { limit, size } => write!(
                f,
                "the segment has {size}, more than the limit of {limit}; nothing was kept"
            ),
            Self::Conflict { request } => write!(
                f,
                "request {:032x} was already used for other bytes; send new bytes with a new request ID",
                request.raw()
            ),
            Self::UnknownHandle => f.write_str("this store does not know the handle"),
            Self::Released => {
                f.write_str("the handle was released; seal the segment again to read it")
            }
            Self::Damaged { id } => write!(
                f,
                "the kept bytes of segment {id} are damaged and were not returned; restore them from a copy"
            ),
            Self::Unavailable(why) => write!(f, "the store cannot work now: {why}"),
        }
    }
}

impl std::error::Error for SegmentError {}

/// A store for sealed segments.
pub trait SegmentStore {
    /// Keeps a sealed segment durably and pins it (rules 1–4, 7, 8).
    fn seal(&mut self, request: SealRequest<'_>) -> Result<SegmentHandle, SegmentError>;
    /// Reads the exact bytes of a pinned segment (rule 5).
    fn read(&self, handle: &SegmentHandle) -> Result<Vec<u8>, SegmentError>;
    /// Drops the pin of this handle (rule 6).
    fn release(&mut self, handle: SegmentHandle) -> Result<(), SegmentError>;
}

/// Recorded examples. Both sides of the contract must give exactly these answers.
pub mod examples {
    use super::*;

    /// Example segment bytes. Their content means nothing to the store.
    pub const SEGMENT: &[u8] = b"mf air segment example v1";
    /// Object ID of [`SEGMENT`], computed independently from the BLAKE3 specification.
    pub const SEGMENT_ID_HEX: &str =
        "c451e76e40d330b63db359b16a74f95a0fb59af2b879d84b6139ecc777be81f3";
    /// The same bytes with the last byte changed.
    pub const DAMAGED: &[u8] = b"mf air segment example v2";
    /// Request IDs used in the script.
    pub const R1: RequestId = RequestId::from_raw(1);
    /// Second request ID.
    pub const R2: RequestId = RequestId::from_raw(2);
    /// Third request ID.
    pub const R3: RequestId = RequestId::from_raw(3);
    /// Store limit used in the script.
    pub const LIMIT: Bytes = Bytes::new(64);

    /// One call of the script. Handles are named by the step that returned them.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Call {
        /// `seal` of these bytes with this request ID; `expected` is the true ID of the bytes.
        Seal(RequestId, &'static [u8]),
        /// `seal` of these bytes with `expected` set to the ID of [`SEGMENT`] (a wrong ID).
        SealWrongId(RequestId, &'static [u8]),
        /// `read` of the handle returned in step `n`.
        Read(usize),
        /// `release` of the handle returned in step `n`.
        Release(usize),
    }

    /// The expected answer of one call.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Answer {
        /// A handle equal to the one of step `n` (or new if `n` is this step).
        Handle(usize),
        /// Exactly these bytes.
        Bytes(&'static [u8]),
        /// Released without error.
        Done,
        /// [`SegmentError::DigestMismatch`].
        DigestMismatch,
        /// [`SegmentError::TooLarge`].
        TooLarge,
        /// [`SegmentError::Conflict`].
        Conflict,
        /// [`SegmentError::Released`].
        Released,
    }

    /// 65 bytes, one above [`LIMIT`].
    pub const OVERSIZED: &[u8] = &[7u8; 65];

    /// The script, run on a new store with limit [`LIMIT`]. Step numbers start at 0.
    /// Step 0 fails, so request `R1` is still unused at step 1 (rule 8).
    pub const SCRIPT: &[(Call, Answer)] = &[
        (Call::SealWrongId(R1, DAMAGED), Answer::DigestMismatch),
        (Call::Seal(R1, SEGMENT), Answer::Handle(1)),
        (Call::Seal(R1, SEGMENT), Answer::Handle(1)),
        (Call::Read(1), Answer::Bytes(SEGMENT)),
        (Call::Seal(R2, SEGMENT), Answer::Handle(4)),
        (Call::Release(1), Answer::Done),
        (Call::Read(1), Answer::Released),
        (Call::Read(4), Answer::Bytes(SEGMENT)),
        (Call::Release(1), Answer::Released),
        (Call::Seal(R2, DAMAGED), Answer::Conflict),
        (Call::Seal(R3, OVERSIZED), Answer::TooLarge),
        (Call::Release(4), Answer::Done),
    ];

    /// The object ID of [`SEGMENT`].
    pub fn segment_id() -> ObjectId {
        ObjectType::AIR_SEGMENT.id_of(SEGMENT)
    }
}

#[cfg(test)]
mod tests {
    use super::examples::*;

    #[test]
    fn recorded_segment_id() {
        assert_eq!(segment_id().to_hex(), SEGMENT_ID_HEX);
        assert_eq!(SEGMENT.len(), DAMAGED.len());
        assert!(OVERSIZED.len() as u64 > LIMIT.get());
    }

    #[test]
    fn script_names_only_earlier_handles() {
        for (i, (call, answer)) in SCRIPT.iter().enumerate() {
            if let Call::Read(n) | Call::Release(n) = call {
                assert!(*n < i);
                assert!(matches!(SCRIPT[*n].1, Answer::Handle(m) if m == *n));
            }
            if let Answer::Handle(n) = answer {
                assert!(*n <= i);
            }
        }
    }
}
