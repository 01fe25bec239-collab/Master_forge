use super::{Error::*, *};
use mf_air::inspection::{self, Kind};
use mf_types::ObjectId;
use std::collections::BTreeSet;

/// The inspection reader owns graph validity and identity. The only sealed
/// shape profile is f32 with literal dimensions or T.
pub struct Design {
    reader: inspection::Reader,
    shapes: Vec<Vec<Option<usize>>>,
}

impl Design {
    pub fn decode(bytes: &[u8], id: ObjectId) -> Result<Self> {
        let limits = inspection::Limits {
            bytes: mf_wire::MAX_BYTES,
            nodes: mf_wire::MAX_NODES,
            items: bytes.len(),
            depth: mf_wire::MAX_DEPTH,
        };
        let reader = inspection::decode(bytes, id, &inspection::lock(), limits)
            .map_err(|_| InvalidArtifact)?;
        inspection::validate(&reader).map_err(|_| InvalidArtifact)?;
        // JOIN Use the same checks for new operations once their definitions are locked.
        let mut shapes = vec![];
        // Type and Dim aren't on the inspection surface. Project only dimensions
        // from the already canonical bytes, skipping by the validated view counts.
        let mut cursor = bytes.get(7 + 32 + 4..).ok_or(InvalidArtifact)?;
        for view in reader.views() {
            skip(&mut cursor, 1)?;
            match view.kind {
                Kind::Op(op) => {
                    let def = &op.def;
                    let name = &def.name;
                    if !inventory().get(name.as_str()).is_some_and(|v| {
                        v.version == def.version && v.rule == def.rule && v.effect == def.effect
                    }) || op.external
                    {
                        return Err(Unsupported(name.clone()));
                    }
                    if op.words[1] != 0 {
                        return Err(SettingInvalid);
                    }
                    Node::new(name, op.words[0]).setting()?;
                    skip(&mut cursor, 32 + 5 + 4 + 2 * def.commutative_operands.len())?;
                    shapes.push(shape(&mut cursor)?);
                    skip(&mut cursor, 8)?;
                }
                Kind::Region(params) => {
                    skip(&mut cursor, 4)?;
                    for _ in params {
                        shape(&mut cursor)?;
                    }
                    shapes.push(vec![]);
                }
            }
            skip(
                &mut cursor,
                1 + 32 * usize::from(view.derivative.is_some())
                    + 8
                    + 4 * (view.children.len() + view.operands.len()),
            )?;
        }
        if !cursor.is_empty() {
            return Err(InvalidArtifact);
        }
        Ok(Self { reader, shapes })
    }

    pub fn program(&self, inputs: &BTreeMap<String, Tensor>) -> Result<(Program, Vec<Tensor>)> {
        let views = self.reader.views().collect::<Vec<_>>();
        let root = views.len() - 1;
        let mut top = BTreeSet::new();
        let mut todo = vec![root];
        while let Some(i) = todo.pop() {
            if top.insert(i) {
                todo.extend(views[i].operands)
            }
        }
        let mut t = None;
        let mut names = BTreeMap::new();
        let mut slots = vec![];
        let mut ports = BTreeMap::new();
        let mut regions = vec![];
        for (i, v) in views.iter().enumerate() {
            let Kind::Op(op) = v.kind else {
                regions.push(i);
                continue;
            };
            let kind = op.def.name.as_str();
            if matches!(kind, "input" | "weight") || kind == "param" && top.contains(&i) {
                let key = format!("{kind}.{}", op.words[0]);
                let value = inputs.get(&key).ok_or(SettingInvalid)?;
                let (e, d) = value.ty.array()?;
                if e != Element::F32 || d.len() != self.shapes[i].len() {
                    return Err(ShapeMismatch);
                }
                for (&size, dim) in d.iter().zip(&self.shapes[i]) {
                    if size != dim.unwrap_or_else(|| *t.get_or_insert(size)) {
                        return Err(ShapeMismatch);
                    }
                }
                let index = names.entry(key).or_insert_with(|| {
                    slots.push(value.clone());
                    (slots.len() - 1) as u32
                });
                ports.insert(i, *index);
            }
        }
        if names.len() != inputs.len() {
            return Err(SettingInvalid);
        }
        if !regions.contains(&root) {
            regions.push(root)
        }
        let mut program = Program::default();
        let mut budget = mf_wire::MAX_NODES;
        for id in regions {
            let results = match views[id].kind {
                Kind::Region(_) => views[id].operands,
                Kind::Op(_) => std::slice::from_ref(&id),
            };
            let mut pending = results.to_vec();
            let mut reachable = BTreeSet::new();
            while let Some(i) = pending.pop() {
                if reachable.insert(i) {
                    budget = budget.checked_sub(1).ok_or(Budget)?;
                    pending.extend(views[i].operands);
                }
            }
            let mut region = Region::default();
            for i in reachable {
                let view = &views[i];
                let Kind::Op(op) = view.kind else {
                    return Err(InvalidArtifact);
                };
                let mut n = Node::new(&op.def.name, op.words[0]);
                if let Some(&index) = ports.get(&i)
                    && (id == root || n.op != "param")
                {
                    n.word = index;
                    if n.op == "param" {
                        n.op = "input".into()
                    }
                }
                n.types.push(Type::Array(
                    Element::F32,
                    self.shapes[i]
                        .iter()
                        .map(|v| v.or(t).ok_or(ShapeMismatch))
                        .collect::<Result<_>>()?,
                ));
                n.results.push(i.to_string());
                n.args = view.operands.iter().map(usize::to_string).collect();
                n.regions = view.children.iter().map(usize::to_string).collect();
                region.nodes.push(n)
            }
            region.returns = results.iter().map(usize::to_string).collect();
            program.regions.insert(
                if id == root {
                    "main".into()
                } else {
                    id.to_string()
                },
                region,
            );
        }
        Ok((program, slots))
    }
}

fn skip(cursor: &mut &[u8], n: usize) -> Result<()> {
    *cursor = cursor.get(n..).ok_or(InvalidArtifact)?;
    Ok(())
}
fn shape(cursor: &mut &[u8]) -> Result<Vec<Option<usize>>> {
    let u32le = |c: &mut &[u8]| {
        let (w, rest) = c.split_first_chunk::<4>().ok_or(InvalidArtifact)?;
        *c = rest;
        Ok::<_, Error>(u32::from_le_bytes(*w) as usize)
    };
    skip(cursor, 3)?;
    let mut dims = vec![];
    for _ in 0..u32le(cursor)? {
        dims.push(match cursor.split_off_first() {
            Some(1) => {
                skip(cursor, 1)?;
                None
            }
            Some(2) => Some(u32le(cursor)?),
            _ => return Err(InvalidArtifact),
        })
    }
    Ok(dims)
}
