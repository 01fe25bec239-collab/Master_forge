#![forbid(unsafe_code)]
//! Immutable, first-order architecture graphs. Local handles are scoped to their arena.

mod types;
pub use types::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    Unsupported(&'static str),
    Limit,
    Decode { offset: usize, reason: &'static str },
    Binding,
    UnsupportedInteraction,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid graph: {s}"),
            Self::Unsupported(s) => write!(f, "unsupported representation: {s}"),
            Self::Limit => {
                f.write_str("resource limit exceeded, reduce the graph or release pinned data")
            }
            Self::Decode { offset, reason } => {
                write!(f, "invalid encoding at byte {offset}: {reason}")
            }
            Self::Binding => f.write_str(
                "operation differs from the locked definition, use a new operation version",
            ),
            Self::UnsupportedInteraction => {
                f.write_str("live interaction requires a different execution model")
            }
        }
    }
}
impl std::error::Error for Error {}
mod graph;
pub use graph::*;
pub use mf_types::{MeaningDigest, RootId, SemDigest};
mod encoding;
mod meaning;
pub use encoding::*;
mod segment;
pub use segment::*;
mod control;
pub use control::*;
mod opaque;
pub use opaque::*;
mod validate;
