use crate::{Error, MeaningDigest, RootId, Type};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Numerics {
    Elementwise,
    Reduction(u32),
    Recurrence,
    Softmax,
    Opaque,
}

/// An immutable definition supplied by the caller's profile. The name includes
/// any dialect qualification. No function pointers or executable code.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Definition {
    pub name: String,
    pub version: u16,
    pub rule: String,
    pub effect: String,
    pub respects_nan: bool,
    pub reference: [u8; 32],
    pub numerics: Numerics,
    pub commutative_operands: Vec<(u8, u8)>,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Value,
    Input,
    Output,
    Parameter { slot: u32, instance: u32 },
    State(String),
    Decay,
    RuleState,
    Mechanism(String),
    Buffer,
    Objective,
    Metric,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Op {
    pub def: Definition,
    pub ty: Type,
    pub words: [u32; 2],
    pub role: Role,
    pub interaction: crate::Interaction,
    pub control: Option<crate::Control>,
    pub opaque: Option<crate::Opaque>,
    /// External operations use their meaning in place of a local slot.
    pub external: bool,
}
impl Op {
    pub fn new(def: Definition, ty: Type, words: [u32; 2]) -> Self {
        Self {
            def,
            ty,
            words,
            role: Role::Value,
            interaction: crate::Interaction::FirstOrder,
            control: None,
            opaque: None,
            external: false,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Op(Op),
    Region(Vec<Type>),
}

/// Links name positions in the builder, including separate occurrences of
/// structurally equal expressions. Child regions precede ordinary operands.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Row {
    pub kind: Kind,
    pub links: Vec<usize>,
    pub regions: usize,
    pub derivative: Option<[u8; 32]>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AirBuilder {
    pub(crate) rows: Vec<Row>,
}
impl AirBuilder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, row: Row) -> usize {
        let i = self.rows.len();
        self.rows.push(row);
        i
    }
    pub fn op(&mut self, op: Op, args: &[usize]) -> usize {
        self.apply(op, &[], args)
    }
    pub fn apply(&mut self, op: Op, regions: &[usize], args: &[usize]) -> usize {
        self.push(Row {
            kind: Kind::Op(op),
            links: [regions, args].concat(),
            regions: regions.len(),
            derivative: None,
        })
    }
    pub fn region(&mut self, params: &[Type], yields: &[usize]) -> usize {
        self.push(Row {
            kind: Kind::Region(params.to_vec()),
            links: yields.to_vec(),
            regions: 0,
            derivative: None,
        })
    }
    pub fn bind(&mut self, at: usize, rule: [u8; 32]) -> Result<(), Error> {
        let row = self
            .rows
            .get_mut(at)
            .ok_or(Error::Invalid("select an existing occurrence"))?;
        if !matches!(row.kind, Kind::Op(_)) || row.derivative.is_some() {
            return Err(Error::Invalid("bind an unassigned operation occurrence"));
        }
        row.derivative = Some(rule);
        Ok(())
    }
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    // Iterative postorder. Never use allocation order as semantic order.
    pub(crate) fn project(&self, root: usize) -> Result<Self, Error> {
        if self.rows.iter().any(|row|matches!(&row.kind,Kind::Op(op) if op.interaction!=crate::Interaction::FirstOrder)) { return Err(Error::UnsupportedInteraction) }
        let mut state = vec![None; self.rows.len()];
        let mut stack = vec![(root, 0)];
        let mut out = Self::new();
        while let Some((i, next)) = stack.pop() {
            let row = self
                .rows
                .get(i)
                .ok_or(Error::Invalid("replace a dangling link"))?;
            if next == 0 {
                match state[i] {
                    Some(usize::MAX) => {
                        return Err(Error::Invalid(
                            "use explicit carry and delay instead of a cycle",
                        ));
                    }
                    Some(_) => continue,
                    None => state[i] = Some(usize::MAX),
                }
                if row.regions > row.links.len() {
                    return Err(Error::Invalid("supply all child regions"));
                }
            }
            if let Some(&child) = row.links.get(next) {
                stack.push((i, next + 1));
                stack.push((child, 0));
            } else {
                let mut copy = row.clone();
                for v in &mut copy.links {
                    *v = state[*v].expect("visited child")
                }
                state[i] = Some(out.push(copy));
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Key {
    kind: Kind,
    regions: usize,
    classes: Vec<u32>,
    // Non-shareable occurrences have an owner and position.
    distinct: Option<(RootId, usize)>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Site {
    class: u32,
    body: Arc<Key>,
    links: Vec<usize>,
    derivative: Option<[u8; 32]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reader(Arc<[Site]>);
impl Reader {
    pub fn class(&self, at: usize) -> Option<u32> {
        self.0.get(at).map(|s| s.class)
    }
    pub fn derivative(&self, at: usize) -> Option<[u8; 32]> {
        self.0.get(at)?.derivative
    }
    pub fn unique_site(&self, class: u32) -> Result<usize, Error> {
        let mut sites = self.0.iter().enumerate().filter(|(_, s)| s.class == class);
        let (i, _) = sites.next().ok_or(Error::Invalid("unknown local class"))?;
        if sites.next().is_some() {
            return Err(Error::Invalid(
                "select an occurrence, this class has multiple sites",
            ));
        }
        Ok(i)
    }
    pub fn graph(&self) -> AirBuilder {
        AirBuilder {
            rows: self
                .0
                .iter()
                .map(|s| Row {
                    kind: s.body.kind.clone(),
                    regions: s.body.regions,
                    links: s.links.clone(),
                    derivative: s.derivative,
                })
                .collect(),
        }
    }
}

pub type EditError = Error;
#[derive(Default)]
pub struct Arena {
    classes: HashMap<Arc<Key>, u32>,
    pub(crate) roots: Vec<Reader>,
}
impl Arena {
    pub fn node_count(&self) -> usize {
        self.classes.len()
    }
    pub fn read(&self, id: RootId) -> Result<Reader, Error> {
        self.roots
            .get(id.raw() as usize)
            .cloned()
            .ok_or(Error::Invalid("select an existing root"))
    }
    pub fn intern(&mut self, b: &AirBuilder, root: usize) -> Result<RootId, Error> {
        let projected = b.project(root)?;
        projected.check_graph()?;
        let id = RootId::from_raw(self.roots.len().try_into().map_err(|_| Error::Limit)?);
        if self.classes.len().saturating_add(projected.rows.len()) > u32::MAX as usize {
            return Err(Error::Limit);
        }
        let mut sites: Vec<Site> = Vec::new();
        for (i, row) in projected.rows.into_iter().enumerate() {
            let distinct = matches!(&row.kind,Kind::Op(op) if op.def.effect!="pure");
            let key = Key {
                kind: row.kind,
                regions: row.regions,
                classes: row.links.iter().map(|&l| sites[l].class).collect(),
                distinct: distinct.then_some((id, i)),
            };
            let (body, class) = match self.classes.get_key_value(&key) {
                Some((body, &c)) => (body.clone(), c),
                None => {
                    let class = self.classes.len() as u32;
                    let body = Arc::new(key);
                    self.classes.insert(body.clone(), class);
                    (body, class)
                }
            };
            sites.push(Site {
                class,
                body,
                links: row.links,
                derivative: row.derivative,
            });
        }
        self.roots.push(Reader(sites.into()));
        Ok(id)
    }

    /// Copy the selected path only. A second use of a shared node keeps its
    /// old links, and the original reader is immutable throughout the edit.
    pub fn replace(
        &mut self,
        root: RootId,
        path: &[usize],
        new: (&AirBuilder, usize),
    ) -> Result<RootId, EditError> {
        let mut graph = self.read(root)?.graph();
        let mut at = graph.rows.len() - 1;
        let mut parents = Vec::new();
        for &edge in path {
            parents.push((at, edge));
            at = *graph.rows[at]
                .links
                .get(edge)
                .ok_or(Error::Invalid("edit path runs past a port"))?;
        }
        let insert = new.0.project(new.1)?;
        match (&graph.rows[at].kind, &insert.rows.last().unwrap().kind) {
            (Kind::Op(a), Kind::Op(b)) if a.ty == b.ty && a.role == b.role => (),
            (Kind::Region(a), Kind::Region(b)) if a == b => (),
            _ => return Err(Error::Invalid("match the replacement port type and role")),
        }
        let offset = graph.rows.len();
        for mut r in insert.rows {
            for l in &mut r.links {
                *l += offset
            }
            at = graph.push(r)
        }
        for (p, e) in parents.into_iter().rev() {
            let mut r = graph.rows[p].clone();
            r.links[e] = at;
            at = graph.push(r);
        }
        self.intern(&graph, at)
    }
}

/// Borrowed occurrence view. Links index the same immutable snapshot.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub kind: &'a Kind,
    pub children: &'a [usize],
    pub operands: &'a [usize],
    pub derivative: Option<MeaningDigest>,
}
impl Reader {
    pub fn views(&self) -> impl ExactSizeIterator<Item = View<'_>> {
        self.0.iter().map(|s| {
            let (children, operands) = s.links.split_at(s.body.regions);
            View {
                kind: &s.body.kind,
                children,
                operands,
                derivative: s.derivative.map(MeaningDigest::from_bytes),
            }
        })
    }

    /// Deterministic diagnostic text. Numbering follows reachable ordered
    /// occurrences, independent of local class numbers and insertion order.
    /// Never hash this human-readable form as a graph identity.
    pub fn text(&self) -> String {
        use std::fmt::Write;
        let mut text = String::from("air text 1\n");
        for (i, site) in self.views().enumerate() {
            write!(text, "%{i} = ").unwrap();
            match site.kind {
                Kind::Region(params) => write!(text, "region {params:?} yield").unwrap(),
                Kind::Op(op) => {
                    let d = &op.def;
                    write!(
                        text,
                        "{:?}@{} meaning={} {:?} {:?} 0x{:08x} 0x{:08x} {:?} {:?}",
                        d.name,
                        d.version,
                        d.meaning(),
                        op.ty,
                        op.role,
                        op.words[0],
                        op.words[1],
                        d.numerics,
                        d.commutative_operands
                    )
                    .unwrap();
                    if op.external {
                        text.push_str(" external")
                    }
                    if let Some(c) = &op.control {
                        write!(text, " {c:?}").unwrap()
                    }
                    if let Some(o) = &op.opaque {
                        write!(text, " opaque {:?}", o.inputs).unwrap()
                    }
                    if !site.children.is_empty() {
                        write!(text, " regions={:?}", site.children).unwrap()
                    }
                }
            }
            write!(text, " (").unwrap();
            for (port, n) in site.operands.iter().enumerate() {
                if port != 0 {
                    text.push_str(", ")
                }
                write!(text, "%{n}").unwrap();
            }
            text.push(')');
            if let Some(rule) = site.derivative {
                write!(text, " derivative={rule}").unwrap()
            }
            text.push('\n')
        }
        text
    }
}
