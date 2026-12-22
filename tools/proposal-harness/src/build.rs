//! From the flat tables of a proposal to one graph for each named region.
//! Rows stand in dependency order from the result, so the order of the tables
//! does not matter. Every index must fit and every entry must be used. Only a node
//! may have no reader. The graph library judges it next to the graph that it
//! reads from.
use crate::{GRAPH, Refusal, TABLES, UNKNOWN_OPERATION, refuse, unread};
use mf_air::{
    AirBuilder, BoundedDim, Control, DType, Dim, InfoFlow, Kind, Op, Precision, Row, Type, registry,
};
use mf_wire::record::*;
use std::collections::{BTreeMap, btree_map::Entry};

/// Entries of one dimension or type after its parts are written out (choice).
const MAX_SIZE: usize = 4096;
/// The same, over all nodes and regions of one proposal (choice).
const MAX_TOTAL: usize = 1 << 22;

/// The graph that ends in one region.
#[derive(Debug)]
pub struct Part {
    pub graph: AirBuilder,
    /// The row of the region.
    pub at: usize,
    /// From the node numbers of the proposal to the rows of the graph.
    pub nodes: BTreeMap<u32, usize>,
    /// The same for the regions.
    regions: BTreeMap<u32, usize>,
    /// The region that also gives back the nodes that only a signal reads.
    whole: usize,
}
#[derive(Debug)]
pub struct Design {
    root: u32,
    types: Vec<Type>,
    /// By region number: the root and every region of the learning record.
    pub parts: BTreeMap<u32, Part>,
}
impl Design {
    pub(crate) fn root_index(&self) -> u32 {
        self.root
    }
    pub(crate) fn value_type(&self, at: u32) -> Option<&Type> {
        self.types.get(at as usize)
    }
    pub fn root(&self) -> &Part {
        &self.parts[&self.root]
    }
}

fn bad<T>(detail: impl Into<String>) -> Result<T, Refusal> {
    refuse(TABLES, detail)
}
/// One table after reading, with a mark on each entry that was used.
struct Table<T> {
    name: &'static str,
    rows: Vec<(T, usize, bool)>,
}
impl<T> Table<T> {
    fn new(name: &'static str) -> Self {
        Self { name, rows: vec![] }
    }
    fn get(&mut self, at: u32) -> Result<(&T, usize), Refusal> {
        match self.rows.get_mut(at as usize) {
            Some((value, size, used)) => {
                *used = true;
                Ok((value, *size))
            }
            None => bad(format!("{} {at} is not in the table before it", self.name)),
        }
    }
    fn add(&mut self, value: T, size: usize) -> Result<(), Refusal> {
        if size > MAX_SIZE {
            return bad(format!("{} {} is too large", self.name, self.rows.len()));
        }
        self.rows.push((value, size, false));
        Ok(())
    }
    fn all_used(&self) -> Result<(), Refusal> {
        match self.rows.iter().position(|(_, _, used)| !used) {
            Some(at) => bad(format!("{} {at} is never used", self.name)),
            None => Ok(()),
        }
    }
}

fn dtype(e: ElementType) -> Option<DType> {
    use ElementType as E;
    Some(match e {
        E::Unspecified => return None,
        E::Bool => DType::Bool,
        E::U8 => DType::U8,
        E::U16 => DType::U16,
        E::U32 => DType::U32,
        E::U64 => DType::U64,
        E::I8 => DType::I8,
        E::I16 => DType::I16,
        E::I32 => DType::I32,
        E::I64 => DType::I64,
        E::F8e4m3 => DType::F8E4M3,
        E::F8e5m2 => DType::F8E5M2,
        E::F16 => DType::F16,
        E::Bf16 => DType::BF16,
        E::F32 => DType::F32,
        E::F64 => DType::F64,
    })
}
/// The entry must equal a copy that holds only the fields of its kind.
fn exactly<T: PartialEq>(given: &T, clean: T, what: &str) -> Result<(), Refusal> {
    if *given == clean {
        Ok(())
    } else {
        bad(format!("{what} has a field that its kind does not use"))
    }
}
fn need<T>(value: Option<T>, what: &str) -> Result<T, Refusal> {
    value.map_or_else(|| bad(format!("{what} misses a field of its kind")), Ok)
}

/// A dimension, or a range that only a product may read.
enum Size {
    Dim(Dim),
    Range(BoundedDim),
}
fn dimension(d: &Dimension, t: &mut Table<Size>) -> Result<(Size, usize), Refusal> {
    use DimensionKind as K;
    let what = format!("dimension {}", t.rows.len());
    let kind = Dimension {
        kind: d.kind,
        ..Default::default()
    };
    let mut part = |at: Option<u32>| match t.get(need(at, &what)?)? {
        (Size::Dim(d), n) => Ok((d.clone(), n)),
        _ => bad(format!("{what} uses a range outside a product")),
    };
    let (dim, size) = match d.kind() {
        K::Variable => {
            let name = need(d.name.clone(), &what)?;
            exactly(
                d,
                Dimension {
                    name: Some(name.clone()),
                    ..kind
                },
                &what,
            )?;
            (Dim::Var(name), 1)
        }
        K::Literal => {
            let number = need(d.number, &what)?;
            exactly(
                d,
                Dimension {
                    number: d.number,
                    ..kind
                },
                &what,
            )?;
            let Ok(n) = u32::try_from(number) else {
                return bad(format!("{what} is not a length"));
            };
            (Dim::Lit(n), 1)
        }
        K::Add => {
            let ((x, n), (y, m)) = (part(d.left)?, part(d.right)?);
            exactly(
                d,
                Dimension {
                    left: d.left,
                    right: d.right,
                    ..kind
                },
                &what,
            )?;
            (Dim::Add(x.into(), y.into()), n + m + 1)
        }
        K::Scale | K::FloorDiv | K::Modulo => {
            let (x, n) = part(d.left)?;
            let number = need(d.number, &what)?;
            exactly(
                d,
                Dimension {
                    left: d.left,
                    number: d.number,
                    ..kind
                },
                &what,
            )?;
            let dim = match d.kind() {
                K::Scale => Ok(Dim::Scale(number, x.into())),
                K::FloorDiv => x.floor_div(number),
                _ => x.modulo(number),
            };
            (graph(dim, &what)?, n + 1)
        }
        K::Range => {
            let range = BoundedDim {
                name: need(d.name.clone(), &what)?,
                min: need(d.least, &what)?,
                max: need(d.most, &what)?,
            };
            exactly(
                d,
                Dimension {
                    name: d.name.clone(),
                    least: d.least,
                    most: d.most,
                    ..kind
                },
                &what,
            )?;
            return Ok((Size::Range(range), 1));
        }
        K::Product => {
            let mut factor = |at: Option<u32>| match t.get(need(at, &what)?)?.0 {
                Size::Range(r) => Ok(r.clone()),
                _ => bad(format!("{what} needs two ranges")),
            };
            let (x, y) = (factor(d.left)?, factor(d.right)?);
            exactly(
                d,
                Dimension {
                    left: d.left,
                    right: d.right,
                    ..kind
                },
                &what,
            )?;
            (Dim::Product(x, y), 3)
        }
        K::Unspecified => return bad(format!("{what} has no kind")),
    };
    Ok((Size::Dim(dim), size))
}
fn graph<T>(result: Result<T, mf_air::Error>, what: &str) -> Result<T, Refusal> {
    result.or_else(|e| refuse(GRAPH, format!("{what}: {e}")))
}
fn digest(bytes: &Option<Vec<u8>>, what: &str) -> Result<[u8; 32], Refusal> {
    match bytes.as_deref().map(TryInto::try_into) {
        Some(Ok(d)) => Ok(d),
        _ => bad(format!("{what} needs a digest of 32 bytes")),
    }
}
fn small(version: Option<u32>, what: &str) -> Result<u16, Refusal> {
    match version.map(u16::try_from) {
        Some(Ok(v)) => Ok(v),
        _ => bad(format!("{what} needs a version up to 65,535")),
    }
}

fn value_type(
    v: &ValueType,
    t: &mut Table<Type>,
    dims: &mut Table<Size>,
) -> Result<(Type, usize), Refusal> {
    use ValueKind as K;
    let what = format!("type {}", t.rows.len());
    let kind = ValueType {
        kind: v.kind,
        ..Default::default()
    };
    let precision = || -> Result<Precision, Refusal> {
        Ok(Precision {
            requested: need(v.element.and_then(|_| dtype(v.element())), &what)?,
            floor: v.floor.map(|_| need(dtype(v.floor()), &what)).transpose()?,
            unit: v.unit.clone(),
        })
    };
    let numbers = ValueType {
        element: v.element,
        floor: v.floor,
        unit: v.unit.clone(),
        ..kind.clone()
    };
    let named = ValueType {
        name: v.name.clone(),
        ..kind.clone()
    };
    let name = || need(v.name.clone(), &what);
    let mut size = 1;
    let mut parts = vec![];
    for &at in &v.parts {
        let (part, n) = t.get(at)?;
        size += n;
        // Bounded before the next copy, the table refuses it later.
        if size > MAX_SIZE {
            return bad(format!("{what} is too large"));
        }
        parts.push(part.clone());
    }
    let with_parts = ValueType {
        parts: v.parts.clone(),
        ..kind.clone()
    };
    let (ty, clean) = match v.kind() {
        K::Tensor => {
            let mut lengths = vec![];
            for &at in &v.dimensions {
                let (Size::Dim(d), n) = dims.get(at)? else {
                    return bad(format!("{what} uses a range outside a product"));
                };
                size += n;
                lengths.push(d.clone());
            }
            let clean = ValueType {
                dimensions: v.dimensions.clone(),
                ..numbers
            };
            (Type::Tensor(precision()?, lengths), clean)
        }
        K::Scalar => (Type::Scalar(precision()?), numbers),
        K::Key => (
            Type::Key(name()?, small(v.version, &what)?),
            ValueType {
                version: v.version,
                ..named
            },
        ),
        K::Token => (Type::Token(name()?), named),
        K::Term => (Type::Term(name()?), named),
        K::Closed => (
            Type::Opaque(name()?, digest(&v.schema, &what)?),
            ValueType {
                schema: v.schema.clone(),
                ..named
            },
        ),
        K::Tuple => (Type::Tuple(parts), with_parts),
        K::State | K::Set | K::Distribution => {
            let Ok([part]) = <[Type; 1]>::try_from(parts) else {
                return bad(format!("{what} needs exactly one part"));
            };
            let part = Box::new(part);
            let ty = match v.kind() {
                K::State => Type::State(part),
                K::Set => Type::Set(part),
                _ => Type::Dist(part),
            };
            (ty, with_parts)
        }
        K::Unspecified => return bad(format!("{what} has no kind")),
    };
    exactly(v, clean, &what)?;
    Ok((ty, size))
}

fn definition(d: &Definition, at: usize) -> Result<mf_air::Definition, Refusal> {
    use mf_air::Numerics as N;
    let what = format!("definition {at}");
    let name = d.name().to_owned();
    if registry::names().any(|n| n == name) {
        return bad(format!("{what} gives the registered name {name} again"));
    }
    if d.length.is_some() != (d.numerics() == NumericClass::Reduction) {
        return bad(format!("{what}: a length belongs to a reduction only"));
    }
    let (pairs, []) = d.commutative.as_chunks::<2>() else {
        return bad(format!("{what} needs pairs of operand numbers"));
    };
    let mut commutative_operands = vec![];
    for &[a, b] in pairs {
        let (Ok(a), Ok(b)) = (a.try_into(), b.try_into()) else {
            return bad(format!("{what} names an operand above 255"));
        };
        commutative_operands.push((a, b));
    }
    Ok(mf_air::Definition {
        external_outputs: Some(d.outputs() as usize),
        version: small(d.version, &what)?,
        rule: d.rule().into(),
        effect: d.effect().into(),
        respects_nan: d.respects_nan(),
        reference: digest(&d.reference, &what)?,
        numerics: match d.numerics() {
            NumericClass::Elementwise => N::Elementwise,
            NumericClass::Reduction => N::Reduction(d.length()),
            NumericClass::Recurrence => N::Recurrence,
            NumericClass::Softmax => N::Softmax,
            NumericClass::Closed => N::Opaque,
            NumericClass::Unspecified => return bad(format!("{what} has no numerical class")),
        },
        commutative_operands,
        name,
    })
}

fn role(r: &Role, what: &str) -> Result<mf_air::Role, Refusal> {
    use RoleKind as K;
    use mf_air::Role as R;
    let kind = Role {
        kind: r.kind,
        ..Default::default()
    };
    let named = Role {
        name: r.name.clone(),
        ..kind.clone()
    };
    let name = || need(r.name.clone(), what);
    let (role, clean) = match r.kind() {
        K::Value => (R::Value, kind),
        K::Input => (R::Input, kind),
        K::Output => (R::Output, kind),
        K::Parameter => (
            R::Parameter {
                slot: need(r.slot, what)?,
                instance: need(r.instance, what)?,
            },
            Role {
                slot: r.slot,
                instance: r.instance,
                ..kind
            },
        ),
        K::State => (R::State(name()?), named),
        K::Mechanism => (
            R::Mechanism(mf_air::Slot {
                kind: name()?,
                class: match r.class() {
                    FlowClass::Tokenwise => InfoFlow::Tokenwise,
                    FlowClass::CausalMix => InfoFlow::CausalMix,
                    FlowClass::ScanState => InfoFlow::ScanState,
                    FlowClass::Global => InfoFlow::Global,
                    FlowClass::Stochastic => InfoFlow::Stochastic,
                    FlowClass::Opaque => InfoFlow::Opaque,
                    FlowClass::Unspecified => {
                        return bad(format!("{what} is a mechanism slot without a class"));
                    }
                },
                writing: match r.writing {
                    None => None,
                    Some(_) => Some(mf_air::Writing {
                        port: need(r.writing_port, what)? as usize,
                        axis: need(r.writing_axis, what)? as usize,
                        backward: r.writing() == Direction::Backward,
                    }),
                },
            }),
            Role {
                class: r.class,
                writing_port: r.writing_port,
                writing_axis: r.writing_axis,
                writing: r.writing,
                ..named
            },
        ),
        K::Decay => (R::Decay, kind),
        K::RuleState => (R::RuleState, kind),
        K::Buffer => (R::Buffer, kind),
        K::Objective => (R::Objective, kind),
        K::Metric => (R::Metric, kind),
        K::Unspecified => return bad(format!("{what} has a role without a kind")),
    };
    exactly(r, clean, what)?;
    Ok(role)
}

fn flow(f: &Flow, dims: &mut Table<Size>, what: &str) -> Result<(Control, usize), Refusal> {
    use FlowKind as K;
    let kind = Flow {
        kind: f.kind,
        ..Default::default()
    };
    let (control, clean, size) = match f.kind() {
        K::State => (
            Control::State {
                delay: need(f.delay, what)?,
            },
            Flow {
                delay: f.delay,
                ..kind
            },
            1,
        ),
        K::While => (
            Control::While {
                maximum: need(f.maximum, what)?,
                carry: need(f.carry, what)? as usize,
            },
            Flow {
                maximum: f.maximum,
                carry: f.carry,
                ..kind
            },
            1,
        ),
        K::Scan => {
            let (Size::Dim(steps), size) = dims.get(need(f.steps, what)?)? else {
                return bad(format!("{what} uses a range outside a product"));
            };
            (
                Control::Scan {
                    steps: steps.clone(),
                    axis: need(f.axis, what)? as usize,
                    reverse: need(f.reverse, what)?,
                    carry: need(f.carry, what)? as usize,
                },
                Flow {
                    steps: f.steps,
                    axis: f.axis,
                    reverse: f.reverse,
                    carry: f.carry,
                    ..kind
                },
                size,
            )
        }
        K::Cond => (Control::Cond, kind, 1),
        K::Random => (
            Control::Random {
                stream: need(f.stream.clone(), what)?,
            },
            Flow {
                stream: f.stream.clone(),
                ..kind
            },
            1,
        ),
        K::Unspecified => return bad(format!("{what} has a flow without a kind")),
    };
    exactly(f, clean, what)?;
    Ok((control, size))
}

pub(crate) struct Tables {
    dims: Table<Size>,
    types: Table<Type>,
    definitions: Table<mf_air::Definition>,
    closed: Table<Closed>,
    pub(crate) nodes: Vec<bool>,
    regions: Vec<bool>,
    total: usize,
}
impl Tables {
    fn count(&mut self, size: usize) -> Result<(), Refusal> {
        self.total += size;
        if self.total > MAX_TOTAL {
            return bad("the types of this proposal are too large together");
        }
        Ok(())
    }
    fn ty(&mut self, at: u32) -> Result<Type, Refusal> {
        let (ty, size) = self.types.get(at)?;
        let ty = ty.clone();
        self.count(size)?;
        Ok(ty)
    }
    /// Whether this place has a reader so far.
    pub(crate) fn used(&mut self, place: Place) -> Result<bool, Refusal> {
        self.flag(place).map(|used| *used)
    }
    fn mark(&mut self, place: Place) -> Result<(), Refusal> {
        self.flag(place).map(|used| *used = true)
    }
    fn flag(&mut self, place: Place) -> Result<&mut bool, Refusal> {
        let (flags, n) = match place {
            Place::Region(n) => (&mut self.regions, n),
            Place::Node(n) => (&mut self.nodes, n),
        };
        match flags.get_mut(n as usize) {
            Some(used) => Ok(used),
            None => bad(format!("{} {n} is not in its table", place.name())),
        }
    }
    fn row(&mut self, p: &Proposal, place: Place, links: Vec<usize>) -> Result<Row, Refusal> {
        Ok(match place {
            Place::Region(r) => {
                let mut types = vec![];
                for &at in &p.regions[r as usize].parameters {
                    types.push(self.ty(at)?);
                }
                Row {
                    kind: Kind::Region(types),
                    links,
                    regions: 0,
                    derivative: None,
                }
            }
            Place::Node(i) => {
                let (n, what) = (&p.nodes[i as usize], format!("node {i}"));
                Row {
                    kind: Kind::Op(Box::new(self.op(n, &what)?)),
                    links,
                    regions: n.regions.len(),
                    derivative: match &n.derivative {
                        Some(_) => Some(digest(&n.derivative, &what)?),
                        None => None,
                    },
                }
            }
        })
    }
    fn op(&mut self, n: &Node, what: &str) -> Result<Op, Refusal> {
        let ty = self.ty(n.r#type())?;
        let words = [n.setting() as u32, (n.setting() >> 32) as u32];
        let mut op = match (&n.operation, n.version, n.definition, n.closed) {
            (Some(name), Some(version), None, None) => match registry::lookup(name, version) {
                Some(def) => Op::new(def.clone(), ty, words),
                None => {
                    return refuse(
                        UNKNOWN_OPERATION,
                        format!("{what}: no operation {name} version {version}"),
                    );
                }
            },
            (None, None, Some(at), None) => Op::new(self.definitions.get(at)?.0.clone(), ty, words),
            (None, None, None, Some(at)) => {
                let c = self.closed.get(at)?.0.clone();
                let mut inputs = vec![];
                for at in c.inputs {
                    inputs.push(self.ty(at)?);
                }
                let version = small(c.version, what)?;
                let (code, abi) = (digest(&c.implementation, what)?, digest(&c.abi, what)?);
                let mut op = Op::opaque(
                    c.name.as_deref().unwrap_or_default(),
                    version,
                    code,
                    abi,
                    inputs,
                    ty,
                );
                op.words = words;
                op
            }
            _ => {
                return bad(format!(
                    "{what} names one operation with its version, one definition or one closed part"
                ));
            }
        };
        if let Some(r) = &n.role {
            op.role = role(r, what)?;
        }
        if let Some(f) = &n.flow {
            let (control, size) = flow(f, &mut self.dims, what)?;
            self.count(size)?;
            op.control = Some(control);
        }
        Ok(op)
    }
}

/// One place of the walk: a region or a node of the proposal.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Place {
    Region(u32),
    Node(u32),
}
impl Place {
    fn name(self) -> &'static str {
        match self {
            Self::Region(_) => "region",
            Self::Node(_) => "node",
        }
    }
    /// Regions come before operands, as in a row of the graph.
    pub(crate) fn link(self, p: &Proposal, next: usize) -> Option<Self> {
        match self {
            Self::Region(r) => p.regions[r as usize]
                .results
                .get(next)
                .map(|&n| Self::Node(n)),
            Self::Node(n) => {
                let n = &p.nodes[n as usize];
                let region = n.regions.get(next).map(|&r| Self::Region(r));
                region.or_else(|| {
                    n.operands
                        .get(next - n.regions.len().min(next))
                        .filter(|_| next >= n.regions.len())
                        .map(|&o| Self::Node(o))
                })
            }
        }
    }
}

/// The rows of one graph while it grows.
struct Rows {
    graph: AirBuilder,
    /// `None` while the place is open: meeting it again is a cycle.
    done: BTreeMap<Place, Option<usize>>,
}
impl Rows {
    /// Make a row of this place and of everything it reads.
    fn add(&mut self, p: &Proposal, place: Place, t: &mut Tables) -> Result<(), Refusal> {
        let mut stack = vec![(place, 0)];
        while let Some((place, next)) = stack.pop() {
            if next == 0 {
                t.mark(place)?;
                match self.done.get(&place) {
                    Some(Some(_)) => continue,
                    Some(None) => return cycle(place),
                    None => self.done.insert(place, None),
                };
            }
            if let Some(child) = place.link(p, next) {
                stack.push((place, next + 1));
                stack.push((child, 0));
                continue;
            }
            let links = (0..)
                .map_while(|i| place.link(p, i))
                .map(|l| self.done[&l].expect("visited before"))
                .collect();
            let row = t.row(p, place, links)?;
            self.done.insert(place, Some(self.graph.push(row)));
        }
        Ok(())
    }
}

impl Part {
    fn build(p: &Proposal, region: u32, t: &mut Tables) -> Result<Self, Refusal> {
        let mut rows = Rows {
            graph: AirBuilder::new(),
            done: BTreeMap::new(),
        };
        rows.add(p, Place::Region(region), t)?;
        let Rows { graph, done } = rows;
        let at = done[&Place::Region(region)].expect("the walk ended here");
        self::graph(graph.validate(at), &format!("region {region}"))?;
        let (mut nodes, mut regions) = (BTreeMap::new(), BTreeMap::new());
        for (place, row) in done {
            let row = row.expect("the walk ended here");
            match place {
                Place::Node(n) => nodes.insert(n, row),
                Place::Region(r) => regions.insert(r, row),
            };
        }
        Ok(Self {
            graph,
            at,
            nodes,
            regions,
            whole: at,
        })
    }
    /// The graph library judges these unread nodes too. An operand that this
    /// graph does not have comes in as a value of its type. The part stays as it
    /// is, and only the new rows count against the limit.
    fn judge(
        &self,
        p: &Proposal,
        region: u32,
        unread: &[u32],
        t: &mut Tables,
    ) -> Result<(), Refusal> {
        let nodes = self.nodes.iter().map(|(&n, &row)| (Place::Node(n), row));
        let regions = self
            .regions
            .iter()
            .map(|(&r, &row)| (Place::Region(r), row));
        let mut rows = Rows {
            graph: self.graph.clone(),
            done: nodes.chain(regions).map(|(k, v)| (k, Some(v))).collect(),
        };
        let mut outside = BTreeMap::new();
        for &n in unread {
            let node = &p.nodes[n as usize];
            let mut links = vec![];
            for &r in &node.regions {
                rows.add(p, Place::Region(r), t)?;
                links.extend(rows.done[&Place::Region(r)]);
            }
            for &o in &node.operands {
                let row = match (rows.done.get(&Place::Node(o)), outside.get(&o)) {
                    (Some(&Some(row)), _) | (_, Some(&row)) => row,
                    _ => {
                        let ty = t.ty(p.nodes[o as usize].r#type())?;
                        let row = rows.graph.op(Op::builtin("input", ty, 0), &[]);
                        outside.insert(o, row);
                        row
                    }
                };
                links.push(row)
            }
            // A region that came first may hold this node already.
            if let Entry::Vacant(place) = rows.done.entry(Place::Node(n)) {
                let row = t.row(p, Place::Node(n), links)?;
                place.insert(Some(rows.graph.push(row)));
            }
        }
        self::graph(rows.graph.validate(self.whole), &format!("region {region}"))
    }
}

pub(crate) fn cycle<T>(place: Place) -> Result<T, Refusal> {
    let (Place::Region(n) | Place::Node(n)) = place;
    let what = place.name();
    bad(format!("{what} {n} depends on itself, use a state instead"))
}

impl Design {
    pub fn build(p: &Proposal) -> Result<Self, Refusal> {
        let mut t = Tables {
            dims: Table::new("dimension"),
            types: Table::new("type"),
            definitions: Table::new("definition"),
            closed: Table::new("closed part"),
            nodes: vec![false; p.nodes.len()],
            regions: vec![false; p.regions.len()],
            total: 0,
        };
        // Writing out the parts of one entry copies them, so the sum of all
        // entries is bounded as well.
        for d in &p.dimensions {
            let (dim, size) = dimension(d, &mut t.dims)?;
            t.dims.add(dim, size)?;
            t.count(size)?;
        }
        for v in &p.types {
            let (ty, size) = value_type(v, &mut t.types, &mut t.dims)?;
            t.types.add(ty, size)?;
            t.count(size)?;
        }
        for (i, d) in p.definitions.iter().enumerate() {
            t.definitions.add(definition(d, i)?, 1)?;
        }
        for c in &p.closed {
            t.closed.add(c.clone(), 1)?;
        }
        let root = p.root();
        let mut regions = vec![root];
        if let Some(l) = &p.learning {
            regions.extend(l.model);
            regions.extend(l.objective);
            regions.extend(l.updates.iter().filter_map(|u| u.rule));
        }
        let mut parts = BTreeMap::new();
        for r in regions {
            if let Entry::Vacant(place) = parts.entry(r) {
                // Visit signal-only producers after the primal yields. They
                // belong to the same scope, but are not model outputs.
                let before = t.total;
                let mut part = Part::build(p, r, &mut t)?;
                if r == root
                    && let Some(l) = &p.learning
                {
                    let mut extra = Vec::new();
                    let mut seen = std::collections::BTreeSet::new();
                    for signal in &l.signals {
                        let n = need(signal.node, "signal")?;
                        if !part.nodes.contains_key(&n) && seen.insert(n) {
                            extra.push(n);
                        }
                    }
                    if !extra.is_empty() {
                        let mut extended = p.clone();
                        let results = &mut extended.regions[r as usize].results;
                        let count = results.len();
                        results.extend(extra);
                        // This graph takes the place of the first one.
                        drop(part);
                        t.total = before;
                        part = Part::build(&extended, r, &mut t).map_err(|mut e| {
                            e.code = crate::LEARNING;
                            e
                        })?;
                        let row = &part.graph.rows()[part.at];
                        let Kind::Region(params) = &row.kind else {
                            unreachable!()
                        };
                        let (params, yields) = (params.clone(), row.links[..count].to_vec());
                        part.at = part.graph.region(&params, &yields);
                    }
                }
                place.insert(part);
            }
        }
        // The model comes first, so it judges what reads no part.
        let mut judges = vec![(root, &parts[&root])];
        judges.extend(
            parts
                .iter()
                .map(|(&r, part)| (r, part))
                .filter(|j| j.0 != root),
        );
        if t.nodes.iter().any(|used| !used) {
            let graphs: Vec<_> = judges.iter().map(|j| j.1).collect();
            let lists = unread::places(p, &graphs, &mut t)?;
            for ((r, part), list) in judges.into_iter().zip(lists) {
                if !list.is_empty() {
                    part.judge(p, r, &list, &mut t)?
                }
            }
        }
        for c in p.learning.iter().flat_map(|l| &l.contexts) {
            t.types.get(c.r#type())?;
        }
        for s in p.learning.iter().flat_map(|l| &l.signals) {
            t.types.get(s.r#type())?;
        }
        t.dims.all_used()?;
        t.types.all_used()?;
        t.definitions.all_used()?;
        t.closed.all_used()?;
        if let Some(at) = t.regions.iter().position(|used| !used) {
            return bad(format!("region {at} is never used"));
        }
        Ok(Self {
            root,
            parts,
            types: t.types.rows.into_iter().map(|(ty, _, _)| ty).collect(),
        })
    }
}
