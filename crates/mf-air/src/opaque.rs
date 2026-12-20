use crate::*;

/// An unverified leaf carries a boundary, never executable code or grants.
/// No legacy write is available for this expanded boundary.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Opaque {
    pub implementation: [u8; 32],
    pub abi: [u8; 32],
    pub inputs: Vec<Type>,
}
impl Op {
    pub fn opaque(
        name: &str,
        version: u16,
        implementation: [u8; 32],
        abi: [u8; 32],
        inputs: Vec<Type>,
        output: Type,
    ) -> Self {
        let boundary = signature::signature(&inputs, &output);
        let mut op = Op::new(
            Definition {
                external_outputs: Some(control::outputs(&output).len()),
                name: name.to_owned(),
                version,
                rule: boundary
                    .map(|digest| {
                        format!(
                            "opaque ABI {} signature {digest}",
                            MeaningDigest::from_bytes(abi)
                        )
                    })
                    .unwrap_or_default(),
                effect: "visible(foreign),nondeterministic,replay=none".into(),
                respects_nan: false,
                reference: implementation,
                numerics: Numerics::Opaque,
                commutative_operands: vec![],
            },
            output,
            [0, 0],
        );
        op.external = true;
        op.opaque = Some(Opaque {
            implementation,
            abi,
            inputs,
        });
        op
    }
}
impl AirBuilder {
    pub(crate) fn check_opaque(&self) -> Result<(), Error> {
        for row in &self.rows {
            let Kind::Op(op) = &row.kind else { continue };
            let Some(boundary) = &op.opaque else { continue };
            let expected = Op::opaque(
                &op.def.name,
                op.def.version,
                boundary.implementation,
                boundary.abi,
                boundary.inputs.clone(),
                op.ty.clone(),
            );
            let channel = Type::Token("foreign".into());
            if **op != expected
                || row.regions != 0
                || row.derivative.is_some()
                || !boundary.inputs.contains(&channel)
                || !crate::control::outputs(&op.ty).contains(&channel)
                || !crate::ports::same(
                    row.links
                        .iter()
                        .map(|&i| self.value_type(i))
                        .collect::<Result<Vec<_>, _>>()?,
                    &boundary.inputs,
                )
            {
                return Err(Error::Invalid(
                    "keep opaque calls as leaves with their declared ports and foreign token",
                ));
            }
        }
        Ok(())
    }
}
