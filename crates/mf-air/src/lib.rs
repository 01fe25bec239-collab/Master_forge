#![forbid(unsafe_code)]
//! Immutable, first-order architecture graphs. Local handles are scoped to their arena.

mod signature;
mod types;
pub use types::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    Unsupported(&'static str),
    /// The lock has no row for this operation.
    UnknownOperation(String),
    Limit,
    /// More than `MAX_REGION_DEPTH` regions run one another.
    RegionDepth,
    Decode {
        offset: usize,
        reason: &'static str,
    },
    Binding,
    UnsupportedInteraction,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid graph: {s}"),
            Self::Unsupported(s) => write!(f, "unsupported representation: {s}"),
            Self::UnknownOperation(name) => write!(
                f,
                "the lock has no operation {name}, open the design with the lock of its producer or only inspect it"
            ),
            Self::Limit => {
                f.write_str("resource limit exceeded, reduce the graph or release pinned data")
            }
            Self::RegionDepth => write!(
                f,
                "regions run one another more than {MAX_REGION_DEPTH} levels deep, put the inner ones into the regions that run them"
            ),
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
mod pruning;
pub mod registry;
pub use encoding::*;
mod lengths;
mod segment;
mod slots;
pub use segment::*;
mod control;
mod flow;
mod ports;
mod tensor;
pub use ports::InfoFlow;
mod edit;
mod writing;
pub use control::*;
mod opaque;
pub use opaque::*;
mod validate;

/// Inspection surface for consumers that never execute or lower an operation.
pub mod inspection {
    pub use crate::registry::{Entry, lock};
    use crate::{Arena, SemDigest};
    pub use crate::{
        DType, Definition, Error, Kind, Limits, MAX_REGION_DEPTH, MAX_TYPE_DEPTH, Reader, View,
        inspect,
    };
    use mf_types::ObjectId;

    /// Open a design with the lock of its producer, as for reuse.
    pub fn decode(
        bytes: &[u8],
        id: ObjectId,
        lock: &[Entry],
        limits: Limits,
    ) -> Result<Reader, Error> {
        let mut arena = Arena::default();
        let root = arena.load(bytes, id, lock, limits)?;
        arena.read(root)
    }
    /// Look at an old segment of which only the definitions are known. The
    /// result is bounded by the limits and never enters an arena of the caller.
    pub fn history(
        bytes: &[u8],
        id: ObjectId,
        definitions: &[Definition],
        limits: Limits,
    ) -> Result<Reader, Error> {
        let rows = definitions.iter().map(|d| (d, None));
        let graph = crate::segment::read(bytes, id, rows, limits)?;
        let mut arena = Arena::default();
        let root = arena.intern(&graph, graph.rows().len() - 1)?;
        arena.read(root)
    }
    pub fn validate(reader: &Reader) -> Result<(), Error> {
        reader.graph().check_graph()
    }
    /// Whether an array of this type may stand in a graph. The size has to fit in
    /// memory addresses and one form is reserved. For consumers with their own
    /// programs, which meet the limits of the registry before they run.
    pub fn array(element: DType, dims: &[usize]) -> Result<(), Error> {
        crate::ports::unreserved(&sized(element, dims)?)
    }
    /// Whether an array of this shape has a possible size, also one that is no
    /// result of an operation.
    pub fn size(element: DType, dims: &[usize]) -> Result<(), Error> {
        sized(element, dims).map(|_| ())
    }
    fn sized(element: DType, dims: &[usize]) -> Result<crate::Type, Error> {
        let dims = dims
            .iter()
            .map(|&n| u32::try_from(n).map(crate::Dim::Lit))
            .collect::<Result<_, _>>()
            .map_err(|_| Error::Limit)?;
        let precision = crate::Precision {
            requested: element,
            floor: None,
            unit: None,
        };
        let ty = crate::Type::Tensor(precision, dims);
        let none = crate::AirBuilder::new();
        let none = crate::validate::Plain::new(&none);
        let declared = crate::validate::Declared::new(&none);
        ty.check(false, &mut Default::default(), &declared)?;
        Ok(ty)
    }
    /// The element that the registry counts for a value with the default floor. It
    /// keeps narrow floats in f32.
    pub fn floored(element: DType) -> DType {
        let floored = element.with_floor(DType::F32);
        floored.unwrap_or(element)
    }
    /// Whether the result of this operation comes from a running sum, which has
    /// that floor.
    pub fn accumulates(name: &str) -> bool {
        crate::registry::entry(name, 1).is_some_and(|e| e.definition.numerics.sums())
    }
    /// Whether an occurrence returns several values, in the typed or the
    /// legacy form. Only a projection reads them.
    pub fn aggregate(reader: &Reader, index: usize) -> bool {
        reader.views().nth(index).is_some_and(|view| {
            matches!(view.kind, Kind::Op(op)
                if matches!(op.ty, crate::Type::Tuple(_)) || crate::ports::marker(&op.ty))
        })
    }
    /// Dimensions of an occurrence which returns one f32 tensor. None denotes T.
    pub fn dimensions(reader: &Reader, index: usize) -> Result<Vec<Option<usize>>, Error> {
        let view = reader
            .views()
            .nth(index)
            .ok_or(Error::Invalid("unknown occurrence"))?;
        let Kind::Op(op) = view.kind else {
            return Err(Error::Invalid("expected an operation"));
        };
        let crate::Type::Tensor(_, dims) = &op.ty else {
            return Err(Error::Unsupported("expected a tensor"));
        };
        if op.ty != crate::Type::f32(dims.clone()) || crate::ports::marker(&op.ty) {
            return Err(Error::Unsupported("expected one f32 tensor"));
        }
        dims.iter()
            .map(|dim| match dim {
                crate::Dim::Lit(n) => Ok(Some(*n as usize)),
                crate::Dim::Var(name) if name == "T" => Ok(None),
                _ => Err(Error::Unsupported("expected a literal dimension or T")),
            })
            .collect()
    }
    pub fn digest(reader: &Reader) -> Result<SemDigest, Error> {
        let b = reader.graph();
        b.ordered(b.rows().len() - 1)
    }
}
mod memory;
mod storage;
pub use edit::{Coverage, Size};
pub use storage::*;
pub mod learning;
