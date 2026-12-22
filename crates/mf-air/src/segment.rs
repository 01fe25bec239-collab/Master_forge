//! Versioned local arena container. Its metadata never enters an ordered
//! preimage. Opening a segment requires the original operation definitions.
use crate::{
    encoding::{count, type_bytes},
    registry::Entry,
    *,
};
use mf_types::{ObjectId, ObjectType};
use std::collections::HashMap;

const MAGIC: &[u8] = b"MF-AIR\x01";
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub bytes: usize,
    pub nodes: usize,
    pub items: usize,
    pub depth: usize,
}

impl AirBuilder {
    pub fn encode_segment(&self, root: usize) -> Result<Vec<u8>, Error> {
        let b = self.project(root)?;
        let mut out = MAGIC.to_vec();
        out.extend(self.ordered(root)?.as_bytes());
        count(&mut out, b.rows.len())?;
        for r in b.rows {
            match r.kind {
                Kind::Op(op) => {
                    out.push(if op.external { 2 } else { 1 });
                    out.extend(op.def.meaning().as_bytes());
                    let (tag, k) = match op.def.numerics {
                        Numerics::Elementwise => (0, 0),
                        Numerics::Reduction(k) => (1, k),
                        Numerics::Recurrence => (2, 0),
                        Numerics::Softmax => (3, 0),
                        Numerics::Opaque => (4, 0),
                    };
                    out.push(tag);
                    out.extend(k.to_le_bytes());
                    count(&mut out, op.def.commutative_operands.len())?;
                    for (a, b) in op.def.commutative_operands {
                        out.extend([a, b])
                    }
                    out.extend(type_bytes(&op.ty)?);
                    for w in op.words {
                        out.extend(w.to_le_bytes())
                    }
                }
                Kind::Region(params) => {
                    out.push(0);
                    count(&mut out, params.len())?;
                    for ty in params {
                        out.extend(type_bytes(&ty)?)
                    }
                }
            }
            out.push(r.derivative.is_some() as u8);
            if let Some(d) = r.derivative {
                out.extend(d)
            }
            count(&mut out, r.regions)?;
            count(&mut out, r.links.len())?;
            for l in r.links {
                count(&mut out, l)?
            }
        }
        Ok(out)
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
    items: usize,
}
impl Cursor<'_> {
    fn error(&self, reason: &'static str) -> Error {
        Error::Decode {
            offset: self.pos,
            reason,
        }
    }
    fn get<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let end = self.pos.checked_add(N).ok_or(Error::Limit)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(self.error("truncated field"))?;
        self.pos = end;
        Ok(slice.try_into().unwrap())
    }
    fn num(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.get()?))
    }
    fn size(&mut self) -> Result<usize, Error> {
        let n = self.num()? as usize;
        self.items = self.items.checked_sub(n).ok_or(Error::Limit)?;
        if n > self.bytes.len() - self.pos {
            return Err(self.error("bad length"));
        }
        Ok(n)
    }
    fn ty(&mut self) -> Result<Type, Error> {
        if &self.get::<3>()? != b"f32" {
            return Err(self.error("unknown type"));
        }
        let mut dims = vec![];
        for _ in 0..self.size()? {
            dims.push(match self.get()? {
                [1] if self.get::<1>()? == *b"T" => Dim::Var("T".into()),
                [2] => Dim::Lit(self.num()?),
                _ => return Err(self.error("unknown dimension")),
            })
        }
        Ok(Type::f32(dims))
    }
    fn op(
        &mut self,
        lock: &HashMap<MeaningDigest, (&Definition, Option<&Entry>)>,
        external: bool,
    ) -> Result<Op, Error> {
        let m = MeaningDigest::from_bytes(self.get()?);
        let (original, row) = *lock
            .get(&m)
            .ok_or_else(|| Error::UnknownOperation(registry::describe(m)))?;
        if external != original.external_outputs.is_some() {
            return Err(Error::Binding);
        }
        // Only the used projection of the lock counts for reuse.
        if let Some(row) = row {
            row.check_reuse()?;
        }
        let mut def = original.clone();
        def.numerics = match (self.get()?, self.num()?) {
            ([0], 0) => Numerics::Elementwise,
            ([1], k) => Numerics::Reduction(k),
            ([2], 0) => Numerics::Recurrence,
            ([3], 0) => Numerics::Softmax,
            ([4], 0) => Numerics::Opaque,
            _ => return Err(self.error("bad numerical class")),
        };
        def.commutative_operands.clear();
        for _ in 0..self.size()? {
            let [a, b] = self.get()?;
            def.commutative_operands.push((a, b))
        }
        def.check_reuse(Some(original))?;
        let mut op = Op::new(def, self.ty()?, [self.num()?, self.num()?]);
        op.external = external;
        Ok(op)
    }
}

/// Inspect the unmodified storage bytes even when the profile is unavailable.
/// This checks storage integrity alone and issues no root.
pub fn inspect(bytes: &[u8], id: ObjectId, limit: usize) -> Result<&[u8], Error> {
    if bytes.len() > limit {
        return Err(Error::Limit);
    }
    if ObjectType::AIR_SEGMENT.id_of(bytes) != id {
        return Err(Error::Decode {
            offset: 0,
            reason: "segment ID mismatch",
        });
    }
    Ok(bytes)
}

/// Open a segment for reuse with the lock of its producer. Each used row must
/// equal the row of this build. Other rows of the lock do not matter.
pub fn decode(
    bytes: &[u8],
    id: ObjectId,
    lock: &[Entry],
    limit: Limits,
) -> Result<AirBuilder, Error> {
    read(
        bytes,
        id,
        lock.iter().map(|e| (&e.definition, Some(e))),
        limit,
    )
}

/// A row without its entry supports inspection only.
pub(crate) fn read<'a>(
    bytes: &[u8],
    id: ObjectId,
    rows: impl Iterator<Item = (&'a Definition, Option<&'a Entry>)>,
    limit: Limits,
) -> Result<AirBuilder, Error> {
    inspect(bytes, id, limit.bytes)?;
    let mut input = Cursor {
        bytes,
        pos: 0,
        items: limit.items,
    };
    if input.get::<7>()? != MAGIC {
        return Err(input.error("unknown segment version"));
    }
    let expected = SemDigest::from_bytes(input.get()?);
    let n = input.num()? as usize;
    if n == 0 || n > limit.nodes {
        return Err(Error::Limit);
    }
    let mut lock = HashMap::new();
    let mut bindings = HashMap::new();
    for (d, row) in rows {
        if lock.insert(d.meaning(), (d, row)).is_some()
            || bindings.insert((&d.name, d.version), d).is_some()
        {
            return Err(input.error("duplicate operation binding"));
        }
    }
    let mut b = AirBuilder::new();
    let mut depths = Vec::new();
    for _ in 0..n {
        let kind = match input.get()? {
            [0] => {
                let mut params = vec![];
                for _ in 0..input.size()? {
                    params.push(input.ty()?)
                }
                Kind::Region(params)
            }
            [tag @ (1 | 2)] => Kind::Op(Box::new(input.op(&lock, tag == 2)?)),
            _ => return Err(input.error("unknown row kind")),
        };
        let derivative = match input.get()? {
            [0] => None,
            [1] if matches!(kind, Kind::Op(_)) => Some(input.get()?),
            _ => return Err(input.error("bad derivative tag")),
        };
        let regions = input.num()? as usize;
        let mut links = vec![];
        let mut depth = 1usize;
        for _ in 0..input.size()? {
            let i = input.num()? as usize;
            let d = depths
                .get(i)
                .ok_or(input.error("cyclic or dangling link"))?;
            depth = depth.max(1 + d);
            links.push(i);
        }
        if depth > limit.depth {
            return Err(Error::Limit);
        }
        depths.push(depth);
        b.push(Row {
            kind,
            regions,
            links,
            derivative,
        });
    }
    if input.pos != bytes.len() {
        return Err(input.error("trailing bytes"));
    }
    // Recompute through check_graph, including the same signature table as validate.
    if b.ordered(n - 1)? != expected {
        return Err(input.error("ordered identity mismatch"));
    }
    if b.encode_segment(n - 1)? != bytes {
        return Err(input.error("noncanonical or surplus record"));
    }
    Ok(b)
}
impl Arena {
    pub fn load(
        &mut self,
        bytes: &[u8],
        id: ObjectId,
        lock: &[Entry],
        limits: Limits,
    ) -> Result<RootId, Error> {
        if bytes.len() > limits.bytes {
            return Err(Error::Limit);
        }
        let _work = self.reserve(memory::decode_work(
            bytes.len(),
            lock.iter().map(|e| &e.definition),
            limits,
        ))?;
        let b = decode(bytes, id, lock, limits)?;
        self.intern(&b, b.rows.len() - 1)
    }
}
