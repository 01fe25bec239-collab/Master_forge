//! Typed boundary commitments for local state specifications and opaque
//! declarations. These are separate from the historical ordered profile.
use crate::*;

fn number(v: &mut Vec<u8>, n: usize) {
    v.extend((n as u64).to_le_bytes())
}
fn text(v: &mut Vec<u8>, s: &str) {
    number(v, s.len());
    v.extend(s.as_bytes())
}

fn dimension(v: &mut Vec<u8>, d: &Dim) {
    match d {
        Dim::Var(s) => {
            v.push(0);
            text(v, s)
        }
        Dim::Lit(n) => {
            v.push(1);
            v.extend(n.to_le_bytes())
        }
        Dim::Add(x, y) => {
            v.push(2);
            dimension(v, x);
            dimension(v, y)
        }
        Dim::Scale(n, x) => {
            v.push(3);
            v.extend(n.to_le_bytes());
            dimension(v, x)
        }
        Dim::FloorDiv(x, k) | Dim::Mod(x, k) => {
            v.push(if matches!(d, Dim::Mod(..)) { 5 } else { 4 });
            dimension(v, x);
            v.extend(k.get().to_le_bytes())
        }
        Dim::Product(x, y) => {
            v.push(6);
            for b in [x, y] {
                text(v, &b.name);
                v.extend(b.min.to_le_bytes());
                v.extend(b.max.to_le_bytes())
            }
        }
    }
}
fn dtype(d: DType) -> u8 {
    use DType::*;
    match d {
        Bool => 1,
        U8 => 2,
        U16 => 3,
        U32 => 4,
        U64 => 5,
        I8 => 6,
        I16 => 7,
        I32 => 8,
        I64 => 9,
        F8E4M3 => 10,
        F8E5M2 => 11,
        F16 => 12,
        BF16 => 13,
        F32 => 14,
        F64 => 15,
    }
}
fn ty(v: &mut Vec<u8>, t: &Type) {
    use Type::*;
    match t {
        Tensor(p, _) | Scalar(p) => {
            v.extend([
                u8::from(matches!(t, Tensor(..))),
                dtype(p.requested),
                p.floor.map_or(0, dtype),
                p.unit.is_some() as u8,
            ]);
            if let Some(u) = &p.unit {
                text(v, u)
            }
            if let Tensor(_, dims) = t {
                number(v, dims.len());
                for d in dims {
                    dimension(v, d)
                }
            }
        }
        Key(name, version) => {
            v.push(2);
            text(v, name);
            v.extend(version.to_le_bytes())
        }
        Token(s) => {
            v.push(3);
            text(v, s)
        }
        State(x) => {
            v.push(4);
            ty(v, x)
        }
        Tuple(ts) => {
            v.push(5);
            number(v, ts.len());
            for x in ts {
                ty(v, x)
            }
        }
        Term(s) => {
            v.push(6);
            text(v, s)
        }
        Set(x) => {
            v.push(7);
            ty(v, x)
        }
        Opaque(s, h) => {
            v.push(8);
            text(v, s);
            v.extend(h)
        }
        Dist(x) => {
            v.push(9);
            ty(v, x)
        }
    }
}
pub(crate) fn signature(inputs: &[Type], result: &Type) -> Result<MeaningDigest, Error> {
    let mut bytes = vec![];
    number(&mut bytes, inputs.len());
    for t in inputs.iter().chain([result]) {
        t.depth_check()?;
        ty(&mut bytes, t)
    }
    Ok(MeaningDigest::from_bytes(blake3::derive_key(
        "mf-air boundary signature 1",
        &bytes,
    )))
}
impl Type {
    /// A state schema identity binds the declared floor even if no conversion is needed.
    pub fn state_spec_digest(&self) -> Result<MeaningDigest, Error> {
        if !matches!(self, Self::State(_)) {
            return Err(Error::Invalid("expected a state type"));
        }
        signature(&[], self)
    }
}
