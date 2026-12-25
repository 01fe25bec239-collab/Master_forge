#![forbid(unsafe_code)]
//! The slow exact interpreter that judges every fast route. It shares no code
//! with an engine, the compiler or the comparison library.

/// One causal convolution step. The next lag is the current input.
pub fn two_tap<const N: usize>(x: [f64; N], lag: [f64; N]) -> [f64; N] {
    let mut u = [0.; N];
    for i in 0..N {
        u[i] = (3. * x[i] + lag[i]) / 4.;
    }
    u
}

mod numbers;
mod ops;
mod random;
mod run;
mod types;
pub use mf_wire::record::ElementType as Element;
pub use numbers::{arithmetic, exp};
pub use random::{PathStep, block, blocks, derive};
pub use run::reference;
// The limits of the registry, not a copy of them.
use mf_air::inspection::{self, MAX_TYPE_DEPTH};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported(String),
    SettingInvalid,
    IntegerOverflow,
    NotExact,
    ShapeMismatch,
    AxisMissing,
    AxisRepeated,
    EmptyAxis,
    NotPermutation,
    ElementCount,
    LoopBoundExceeded,
    WrongArithmetic,
    InvalidProgram,
    Budget,
    InvalidArtifact,
}
impl Error {
    pub fn kind(&self) -> &'static str {
        use Error::*;
        match self {
            Unsupported(_) => "Unsupported",
            SettingInvalid => "SettingInvalid",
            IntegerOverflow => "IntegerOverflow",
            NotExact => "NotExact",
            ShapeMismatch => "ShapeMismatch",
            AxisMissing => "AxisMissing",
            AxisRepeated => "AxisRepeated",
            EmptyAxis => "EmptyAxis",
            NotPermutation => "NotPermutation",
            ElementCount => "ElementCount",
            LoopBoundExceeded => "LoopBoundExceeded",
            WrongArithmetic => "WrongArithmetic",
            InvalidProgram => "InvalidProgram",
            Budget => "Budget",
            InvalidArtifact => "InvalidArtifact",
        }
    }
}
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Number {
    Int(i128),
    Float(f64),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Array(Element, Vec<usize>),
    Tuple,
}

impl Type {
    fn array(&self) -> Result<(Element, &[usize])> {
        match self {
            Self::Array(e, d) => Ok((*e, d)),
            _ => Err(Error::ShapeMismatch),
        }
    }
}

/// Choice for the small reference process. The wire has separate byte limits.
const MAX_ELEMENTS: usize = 1 << 20;
/// Refuse a region below the levels that the registry allows, in its words.
fn nested(depth: usize) -> Result<()> {
    if depth > inspection::MAX_REGION_DEPTH {
        let why = inspection::Error::RegionDepth;
        return Err(Error::Unsupported(why.to_string()));
    }
    Ok(())
}
fn count(d: &[usize]) -> Result<usize> {
    if d.len() > mf_wire::MAX_LINKS {
        return Err(Error::Budget);
    }
    if d.contains(&0) {
        return Ok(0);
    }
    d.iter().try_fold(1usize, |a, &b| {
        a.checked_mul(b)
            .filter(|n| *n <= MAX_ELEMENTS)
            .ok_or(Error::Budget)
    })
}

#[derive(Clone, Debug)]
pub struct Tensor {
    pub ty: Type,
    pub data: Arc<[Number]>,
}
impl Tensor {
    pub fn floats(dims: Vec<usize>, values: impl IntoIterator<Item = f64>) -> Self {
        Self {
            ty: Type::Array(Element::F64, dims),
            data: values.into_iter().map(Number::Float).collect(),
        }
    }
    fn check(&self, name: &str) -> Result<()> {
        let (e, d) = self.ty.array()?;
        if self.data.len() != count(d)? {
            return Err(Error::ShapeMismatch);
        }
        numbers::supported(e, name)?;
        for &v in self.data.iter() {
            v.check(e)?;
            if matches!(name, "input" | "weight" | "state_in")
                && let Number::Float(x) = v
                && x.is_finite()
                && v.convert(e)? != v
            {
                return Err(Error::NotExact);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Default, Debug)]
pub struct Node {
    pub op: String,
    pub word: u32,
    pub types: Vec<Type>,
    pub args: Vec<String>,
    pub results: Vec<String>,
    pub regions: Vec<String>,
    pub bound: Option<u64>,
    pub axes: Option<Vec<u32>>,
    pub reverse: bool,
}
impl Node {
    pub fn new(op: &str, word: u32) -> Self {
        Self {
            op: op.into(),
            word,
            ..Self::default()
        }
    }
    fn setting(&self) -> Result<()> {
        let Some(entry) = inventory().get(self.op.as_str()) else {
            return Err(Error::Unsupported(self.op.clone()));
        };
        if (entry.zero && self.word != 0)
            // A split without a child is no valid record.
            || (self.op == "rng_split" && self.word == 0)
            || (self.op != "scan" && self.reverse)
            || (self.op != "while" && self.bound.is_some())
            || (self.axes.is_some() && !matches!(self.op.as_str(), "reduce_sum" | "reduce_max"))
        {
            return Err(Error::SettingInvalid);
        }
        if !entry.supported {
            return Err(Error::Unsupported(self.op.clone()));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Default)]
pub struct Region {
    pub nodes: Vec<Node>,
    pub returns: Vec<String>,
}
#[derive(Clone, Debug, Default)]
pub struct Program {
    pub regions: BTreeMap<String, Region>,
}
#[derive(Debug)]
pub struct Report {
    pub outputs: Vec<Tensor>,
    pub state: Vec<Tensor>,
    pub nonfinite: u64,
}

pub struct Entry {
    pub version: u16,
    pub rule: String,
    pub effect: String,
    pub supported: bool,
    zero: bool,
}
pub fn inventory() -> &'static BTreeMap<&'static str, Entry> {
    static TABLE: LazyLock<BTreeMap<&str, Entry>> = LazyLock::new(|| {
        include_str!("../../../schemas/inventory/v1.toml")
            .split("[[op]]")
            .skip(1)
            .map(|table| {
                let fields: BTreeMap<_, _> = table
                    .lines()
                    .filter_map(|s| s.split_once(" = "))
                    .map(|(k, v)| (k, v.trim_matches('"')))
                    .collect();
                let name = fields["name"];
                let key = matches!(
                    name,
                    "rng_split" | "fold_in" | "rng_bits" | "sample" | "bernoulli"
                );
                (
                    name,
                    Entry {
                        version: fields.get("version").unwrap_or(&"1").parse().unwrap(),
                        rule: fields.get("rule").map_or_else(
                            || format!("air-core/1 type rule {name}"),
                            |s| s.to_string(),
                        ),
                        effect: fields
                            .get("effect")
                            .copied()
                            .unwrap_or(if key { "explicit-key" } else { "pure" })
                            .into(),
                        supported: fields["reference"] == "true",
                        zero: fields["setting"] == "0",
                    },
                )
            })
            .collect()
    });
    &TABLE
}

mod design;
pub use design::Design;
mod cell;
pub use cell::{Carry, Frame, Readout, trace};
