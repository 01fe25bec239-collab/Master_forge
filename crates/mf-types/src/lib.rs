#![forbid(unsafe_code)]
//! The smallest shared set of wave 1: typed digests, IDs, units, error codes,
//! the exact dyadic number, the object ID and the sealed-segment contract.
//!
//! No type here has an authority constructor. A receipt or grant is never made here.

pub mod digest;
pub mod dyadic;
pub mod error;
pub mod id;
pub mod object;
pub mod segment;
pub mod units;

pub use digest::{Digest, MeaningDigest, NanViewDigest, SemDigest};
pub use dyadic::{Dyadic, DyadicError};
pub use error::{Area, Diagnostic, ErrorCode};
pub use id::{BackingId, DomainId, ProjectId, RequestId, RevisionId, RootId};
pub use object::{ObjectId, ObjectIdHasher, ObjectType};
pub use units::{Bytes, Joules, Seconds, Tokens, UnitError};

mod contract;
pub use contract::{Amount, Intent, OrderedRoot, Reason, Receipt, VERSION};
