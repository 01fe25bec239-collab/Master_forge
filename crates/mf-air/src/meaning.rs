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
            external_outputs: None,
            name: name.into(),
            version: 1,
            rule: format!("air-core/1 type rule {name}"),
            effect: if matches!(
                name,
                "rng_split" | "fold_in" | "bernoulli" | "rng_bits" | "sample"
            ) {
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

use crate::{Error, MeaningDigest};
impl Definition {
    pub fn meaning(&self) -> MeaningDigest {
        MeaningDigest::from_bytes(derive(
            "w1 air-se/2 op meaning",
            &[
                self.name.as_bytes(),
                &self.version.to_le_bytes(),
                self.rule.as_bytes(),
                self.effect.as_bytes(),
                &[self.respects_nan as u8],
                &self.reference,
            ],
        ))
    }

    pub fn derivative_meaning(&self, rule: [u8; 32]) -> MeaningDigest {
        MeaningDigest::from_bytes(derive(
            "w1 air-se/2 op derivative meaning",
            &[self.meaning().as_bytes(), &rule],
        ))
    }
    /// Compare against the original lock after resolving defaults under its
    /// schema. Never include these two policy fields in the meaning preimage.
    pub fn check_registration(&self, candidate: &Self) -> Result<(), Error> {
        if self.external_outputs != candidate.external_outputs
            || self.meaning() != candidate.meaning()
            || self.numerics != candidate.numerics
            || self.commutative_operands != candidate.commutative_operands
        {
            return Err(Error::Binding);
        }
        Ok(())
    }
    pub fn check_reuse(&self, locked: Option<&Self>) -> Result<(), Error> {
        locked
            .ok_or(Error::Unsupported("missing definition, inspect only"))?
            .check_registration(self)
    }
}
