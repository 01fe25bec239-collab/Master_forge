//! Ordered hash inputs, separate from the container used to seal local data.
use crate::{meaning::derive, *};
use std::collections::BTreeSet;

const NODE: &str = "w1 air-se/2 node ordered";
const REGION: &str = "w1 air-se/2 region ordered";
const NODE_VIEW: &str = "w1 air-se/2 node nan-canonical view";
const REGION_VIEW: &str = "w1 air-se/2 region nan-canonical view";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preimage {
    pub bytes: Vec<u8>,
    pub region: bool,
}
impl Preimage {
    pub fn digest(&self) -> SemDigest {
        SemDigest::from_bytes(blake3::derive_key(
            if self.region { REGION } else { NODE },
            &self.bytes,
        ))
    }
}

pub(crate) fn count(v: &mut Vec<u8>, n: usize) -> Result<(), Error> {
    v.extend(u32::try_from(n).map_err(|_| Error::Limit)?.to_le_bytes());
    Ok(())
}
fn field(v: &mut Vec<u8>, b: &[u8]) {
    v.extend((b.len() as u64).to_le_bytes());
    v.extend(b);
}
pub(crate) fn type_bytes(ty: &Type) -> Result<Vec<u8>, Error> {
    let Type::Tensor(
        Precision {
            requested: DType::F32,
            floor: None,
            unit: None,
        },
        dims,
    ) = ty
    else {
        return Err(Error::Unsupported(
            "no original encoding for this type, unit or floor",
        ));
    };
    let mut v = b"f32".to_vec();
    count(&mut v, dims.len())?;
    for d in dims {
        match d {
            Dim::Var(s) if s == "T" => v.extend([1, b'T']),
            Dim::Lit(i) => {
                v.push(2);
                v.extend(i.to_le_bytes());
            }
            _ => return Err(Error::Unsupported("dimension has no original encoding")),
        }
    }
    Ok(v)
}

struct Computed {
    record: Preimage,
    ordered: [u8; 32],
    view: [u8; 32],
    respects: bool,
}

fn compute<'a>(
    row: &Row,
    prior: impl Fn(usize) -> &'a Computed,
    want_view: bool,
) -> Result<Computed, Error> {
    let (children, args) = row.links.split_at(row.regions);
    if children.iter().any(|&i| !prior(i).record.region)
        || args.iter().any(|&i| prior(i).record.region)
    {
        return Err(Error::Invalid("separate child regions from value ports"));
    }
    let mut head = vec![];
    let mut view = vec![];
    let (region, respects, sort) = match &row.kind {
        Kind::Region(types) => {
            if !children.is_empty() {
                return Err(Error::Invalid("regions yield values only"));
            }
            let mut sig = vec![];
            count(&mut sig, types.len())?;
            for ty in types {
                field(&mut sig, &type_bytes(ty)?)
            }
            head.extend(blake3::hash(&sig).as_bytes());
            if want_view {
                view.clone_from(&head)
            }
            (true, true, false)
        }
        Kind::Op(op) => {
            if op.role != Role::Value || op.control.is_some() || op.opaque.is_some() {
                return Err(Error::Unsupported("role has no original encoding"));
            }
            let name = op.def.name.as_str();
            let [a, b] = op.words;
            let respect = if children.is_empty() {
                op.def.respects_nan
            } else {
                children.iter().all(|&i| prior(i).respects)
            };
            head.extend(op.def.meaning().as_bytes());
            field(&mut head, &type_bytes(&op.ty)?);
            if want_view {
                view.clone_from(&head)
            }
            let attrs = |v: &mut Vec<u8>, is_view: bool| -> Result<(), Error> {
                // A later iteration may expose an earlier NaN payload.
                let use_view = is_view && (respect || !matches!(name, "scan" | "while"));
                let child = |i: usize| {
                    if use_view {
                        prior(i).view
                    } else {
                        prior(i).ordered
                    }
                };
                match (name, children) {
                    ("call" | "scan", [r]) if a == 0 => {
                        v.extend(b"R1");
                        v.extend(child(*r));
                        v.push(if name == "call" { b'I' } else { b'A' });
                        v.extend(b.to_le_bytes());
                    }
                    ("while", [c, r]) if [a, b] == [0, 0] => {
                        v.extend(b"R2");
                        v.extend(child(*c));
                        v.extend(child(*r));
                    }
                    ("call" | "scan" | "while", _) => {
                        return Err(Error::Unsupported(
                            "check region arity and unbound control attributes",
                        ));
                    }
                    (_, []) if op.external && a == 0 => {
                        v.extend(b"A1");
                        v.extend(b.to_le_bytes());
                    }
                    (_, []) if !op.external && b == 0 => {
                        v.extend(b"A2");
                        v.extend(a.to_le_bytes());
                        v.extend(b.to_le_bytes());
                    }
                    _ => return Err(Error::Unsupported("unbound region or attribute")),
                }
                Ok(())
            };
            attrs(&mut head, false)?;
            if want_view {
                attrs(&mut view, true)?;
                view.push(respect as u8)
            }
            (
                false,
                respect,
                respect && matches!(name, "add" | "mul") && op.def.commutative_operands == [(0, 1)],
            )
        }
    };
    count(&mut head, args.len())?;
    for &arg in args {
        head.extend(prior(arg).ordered)
    }
    let record = Preimage {
        region,
        bytes: head,
    };
    let ordered = *record.digest().as_bytes();
    let view = if want_view {
        count(&mut view, args.len())?;
        let mut words: Vec<_> = args
            .iter()
            .map(|&i| {
                if respects {
                    prior(i).view
                } else {
                    prior(i).ordered
                }
            })
            .collect();
        if sort {
            words.sort_unstable()
        }
        for word in words {
            view.extend(word)
        }
        blake3::derive_key(if region { REGION_VIEW } else { NODE_VIEW }, &view)
    } else {
        [0; 32]
    };
    Ok(Computed {
        record,
        ordered,
        view,
        respects: respects && args.iter().all(|&i| prior(i).respects),
    })
}

impl AirBuilder {
    // Validated learning graph, dependencies first. An unsupported sibling
    // must not hide an encodable tap-only node (§53.7, line 3726).
    pub(crate) fn ordered_sites(
        &self,
        order: &[usize],
    ) -> Result<std::collections::BTreeMap<usize, SemDigest>, Error> {
        let mut prior = std::collections::BTreeMap::new();
        for &i in order {
            let row = &self.rows[i];
            if prior.contains_key(&i) || row.links.iter().any(|j| !prior.contains_key(j)) {
                continue;
            }
            match compute(row, |j| &prior[&j], false) {
                Ok(value) => {
                    prior.insert(i, value);
                }
                Err(Error::Unsupported(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(prior
            .into_iter()
            .map(|(i, v)| (i, SemDigest::from_bytes(v.ordered)))
            .collect())
    }

    fn compute_all(&self, root: usize, view: bool) -> Result<Vec<Computed>, Error> {
        let p = self.project(root)?;
        p.check_graph()?;
        let mut result = Vec::new();
        for row in &p.rows {
            result.push(compute(row, |i| &result[i], view)?);
        }
        Ok(result)
    }
    /// Full hash inputs in dependency order. The last entry is the requested subject.
    pub fn encode(&self, root: usize) -> Result<Vec<Preimage>, Error> {
        Ok(self
            .compute_all(root, false)?
            .into_iter()
            .map(|v| v.record)
            .collect())
    }
    pub fn ordered(&self, root: usize) -> Result<SemDigest, Error> {
        Ok(SemDigest::from_bytes(
            self.compute_all(root, false)?.last().unwrap().ordered,
        ))
    }
    /// Candidate matching only. Never use this value as a stored identity.
    pub fn candidate(&self, root: usize) -> Result<SemDigest, Error> {
        Ok(SemDigest::from_bytes(
            self.compute_all(root, true)?.last().unwrap().view,
        ))
    }
    pub fn respects_nan(&self, root: usize) -> Result<bool, Error> {
        Ok(self.compute_all(root, true)?.last().unwrap().respects)
    }
}
impl Arena {
    pub fn se_root(&self, id: RootId) -> Result<SemDigest, Error> {
        if let Some(d) = self.lookup(id) {
            return Ok(d);
        }
        let reader = self.read(id)?;
        let _work = self.reserve(memory::scratch(reader.bytes()))?;
        let b = reader.graph();
        let d = b.ordered(b.rows.len() - 1)?;
        self.remember(id, d);
        Ok(d)
    }
    pub fn nc_view(&self, id: RootId) -> Result<SemDigest, Error> {
        let reader = self.read(id)?;
        let _work = self.reserve(memory::scratch(reader.bytes()))?;
        let b = reader.graph();
        b.candidate(b.rows.len() - 1)
    }
    /// The first matching primal. No occurrence or derivative permission follows.
    pub fn root(&self, digest: SemDigest) -> Result<Option<RootId>, Error> {
        for &id in self.roots.keys() {
            match self.se_root(id) {
                Ok(d) if d == digest => return Ok(Some(id)),
                Ok(_) | Err(Error::Unsupported(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }
    pub fn meanings(&self, id: RootId, deriv: bool) -> Result<Vec<MeaningDigest>, Error> {
        let mut set = BTreeSet::new();
        let reader = self.read(id)?;
        let _work = self.reserve(memory::scratch(reader.bytes()))?;
        for row in reader.graph().rows {
            if let Kind::Op(op) = row.kind {
                set.insert(if deriv {
                    let rule = match row.derivative {
                        Some(rule) => rule,
                        None if !op.external => derive(
                            "w1 air-core/1 builtin derivative",
                            &[op.def.name.as_bytes()],
                        ),
                        None => {
                            return Err(Error::Invalid("supply the external derivative binding"));
                        }
                    };
                    op.def.derivative_meaning(rule)
                } else {
                    op.def.meaning()
                });
            }
        }
        Ok(set.into_iter().collect())
    }
}

impl Definition {
    /// For a definition backed by a closed reference region, verify the
    /// reference digest and any assertion of payload independence together.
    pub fn check_reference(&self, body: &AirBuilder, root: usize) -> Result<(), Error> {
        let computed = body.compute_all(root, true)?;
        let reference = computed.last().unwrap();
        if !reference.record.region
            || self.reference != reference.ordered
            || self.respects_nan && !reference.respects
        {
            return Err(Error::Binding);
        }
        Ok(())
    }
}

#[cfg(test)]
mod rebuilt;
