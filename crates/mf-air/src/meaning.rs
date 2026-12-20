use crate::{Definition, Numerics, Op, Type};
pub(crate) fn derive(context: &str, parts: &[&[u8]]) -> [u8; 32] {
    let mut h = blake3::Hasher::new_derive_key(context);
    for bytes in parts {
        h.update(&(bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    }
    *h.finalize().as_bytes()
}
impl Op {
    /// Shorthand for the original built-in profile's default definition.
    pub fn builtin(name: &str, ty: Type, attr: u32) -> Self {
        let def = Definition {
            name: name.into(),
            version: 1,
            rule: format!("air-core/1 type rule {name}"),
            effect: if matches!(name, "rng_split" | "bernoulli") {
                "explicit-key"
            } else {
                "pure"
            }
            .into(),
            respects_nan: !matches!(name, "bitcast" | "custom"),
            reference: derive("w1 air-core/1 builtin reference", &[name.as_bytes()]),
            numerics: Numerics::Elementwise,
            commutative_operands: if matches!(name, "add" | "mul") {
                vec![(0, 1)]
            } else {
                vec![]
            },
        };
        Self::new(def, ty, [attr, 0])
    }
}
