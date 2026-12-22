use super::{Error::*, *};
use mf_air::inspection::{self, Kind};
use mf_types::ObjectId;
use std::collections::BTreeSet;

/// The inspection reader owns graph validity and identity. The only sealed
/// shape profile is f32 with literal dimensions or T. A tuple holds such
/// tensors. Sealed loops have no binding here and are refused by name.
pub struct Design {
    reader: inspection::Reader,
    /// None at a tuple, whose projections carry their own shapes.
    shapes: Vec<Option<Vec<Option<usize>>>>,
    words: Vec<u32>,
}

impl Design {
    pub fn decode(bytes: &[u8], id: ObjectId) -> Result<Self> {
        let limits = inspection::Limits {
            bytes: mf_wire::MAX_BYTES,
            nodes: mf_wire::MAX_NODES,
            items: bytes.len(),
            // The registry has no limit of its own on a chain of rows. It is never
            // longer than the number of nodes. MAX_DEPTH counts nested messages.
            depth: mf_wire::MAX_NODES,
        };
        let reader =
            inspection::decode(bytes, id, &inspection::lock(), limits).map_err(|e| match e {
                inspection::Error::RegionDepth => Unsupported(e.to_string()),
                _ => InvalidArtifact,
            })?;
        inspection::validate(&reader).map_err(|_| InvalidArtifact)?;
        // JOIN Use the same checks for new operations once their definitions are locked.
        let mut shapes = vec![];
        let mut words = vec![];
        for (index, view) in reader.views().enumerate() {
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
                    let word = setting_word(name, op.words)?;
                    Node::new(name, word).setting()?;
                    words.push(word);
                    shapes.push(
                        if name == "tuple" && inspection::aggregate(&reader, index) {
                            None
                        } else {
                            let dims = inspection::dimensions(&reader, index);
                            Some(dims.map_err(|_| Unsupported(name.clone()))?)
                        },
                    );
                }
                Kind::Region(_) => {
                    words.push(0);
                    shapes.push(None);
                }
            }
        }
        Ok(Self {
            reader,
            shapes,
            words,
        })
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
                let key = format!("{kind}.{}", self.words[i]);
                let value = inputs.get(&key).ok_or(SettingInvalid)?;
                let (e, d) = value.ty.array()?;
                let shape = self.shapes[i].as_ref().ok_or(InvalidArtifact)?;
                if e != Element::F32 || d.len() != shape.len() {
                    return Err(ShapeMismatch);
                }
                for (&size, dim) in d.iter().zip(shape) {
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
                let mut n = Node::new(&op.def.name, self.words[i]);
                if let Some(&index) = ports.get(&i)
                    && (id == root || n.op != "param")
                {
                    n.word = index;
                    if n.op == "param" {
                        n.op = "input".into()
                    }
                }
                n.types.push(match &self.shapes[i] {
                    None => Type::Tuple,
                    Some(shape) => Type::Array(
                        Element::F32,
                        shape
                            .iter()
                            .map(|v| v.or(t).ok_or(ShapeMismatch))
                            .collect::<Result<_>>()?,
                    ),
                });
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

fn setting_word(name: &str, words: [u32; 2]) -> Result<u32> {
    match (name, words) {
        ("call" | "scan", [0, instance]) => Ok(instance),
        ("call" | "scan", _) => Err(SettingInvalid),
        (_, [setting, 0]) => Ok(setting),
        _ => Err(SettingInvalid),
    }
}

#[test]
fn reserved_setting_words() {
    for op in ["call", "scan"] {
        assert_eq!(setting_word(op, [0, 17]), Ok(17));
        assert_eq!(setting_word(op, [1, 0]), Err(SettingInvalid));
    }
    assert_eq!(setting_word("input", [0, 1]), Err(SettingInvalid));
}
