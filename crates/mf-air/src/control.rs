use crate::*;

/// Source bounds are independent of external execution budgets.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum Control {
    State {
        delay: u32,
    },
    While {
        maximum: u64,
        carry: usize,
    },
    Scan {
        steps: Dim,
        axis: usize,
        reverse: bool,
        carry: usize,
    },
    Cond,
    Random {
        stream: String,
    },
}
impl Type {
    pub fn boolean() -> Self {
        Self::Scalar(Precision {
            requested: DType::Bool,
            floor: None,
            unit: None,
        })
    }
    pub(crate) fn linear(&self) -> bool {
        match self {
            Self::Token(_) | Self::Key(..) => true,
            Self::Tuple(ts) => ts.iter().any(Type::linear),
            Self::State(t) | Self::Dist(t) | Self::Set(t) => t.linear(),
            _ => false,
        }
    }
}
pub(crate) fn outputs(ty: &Type) -> &[Type] {
    match ty {
        Type::Tuple(ts) => ts,
        _ => std::slice::from_ref(ty),
    }
}
impl AirBuilder {
    pub(crate) fn value_type(&self, i: usize) -> Result<&Type, Error> {
        match &self.rows[i].kind {
            Kind::Op(op) => Ok(&op.ty),
            _ => Err(Error::Invalid("use a value at the operand port")),
        }
    }
    pub(crate) fn signature(&self, i: usize) -> Result<(&[Type], Vec<&Type>), Error> {
        let Kind::Region(params) = &self.rows[i].kind else {
            return Err(Error::Invalid("supply a closed region"));
        };
        Ok((
            params,
            self.rows[i]
                .links
                .iter()
                .map(|&l| self.value_type(l))
                .collect::<Result<_, _>>()?,
        ))
    }

    pub(crate) fn check_control(&self) -> Result<(), Error> {
        for row in &self.rows {
            let Kind::Op(op) = &row.kind else { continue };
            let Some(control) = &op.control else { continue };
            let (children, inputs) = row.links.split_at(row.regions);
            let args = inputs
                .iter()
                .map(|&i| self.value_type(i))
                .collect::<Result<Vec<_>, _>>()?;
            let results = outputs(&op.ty);
            let valid = match (control, children) {
                (Control::State { delay }, []) => {
                    let Type::State(inner) = &op.ty else {
                        return Err(Error::Invalid("declare a state port"));
                    };
                    if *delay == 0 {
                        return Err(Error::Invalid("feedback requires positive delay"));
                    }
                    if args.first() != Some(&&op.ty) {
                        return Err(Error::Invalid("supply the prior state carry"));
                    }
                    if args.get(1) != Some(&inner.as_ref()) {
                        return Err(Error::Invalid("match the reset shape to the state"));
                    }
                    if let Kind::Op(prev) = &self.rows[inputs[0]].kind
                        && prev.def.name != "scan"
                        && prev.role != op.role
                    {
                        return Err(Error::Invalid("state ports must share their state role"));
                    }
                    args.len() == 2 && matches!(&op.role,Role::State(s) if !s.is_empty())
                }
                (Control::While { carry, .. }, [cond, body]) => {
                    let (params, yields) = self.signature(*body)?;
                    let (test, decision) = self.signature(*cond)?;
                    if *carry == 0 || *carry > args.len() {
                        return Err(Error::Invalid("supply all loop carries"));
                    }
                    test == params
                        && params.iter().eq(args.iter().copied())
                        && decision == [&Type::boolean()]
                        && yields.iter().copied().eq(results)
                        && &params[..*carry] == results
                        && !params[*carry..].iter().any(Type::linear)
                }
                (
                    Control::Scan {
                        steps, axis, carry, ..
                    },
                    [body],
                ) => {
                    let (params, yields) = self.signature(*body)?;
                    if *carry == 0
                        || *carry >= args.len()
                        || params.len() != args.len()
                        || yields.len() < *carry
                        || results.len() != yields.len()
                    {
                        return Err(Error::Invalid(
                            "supply scan carry, sequence and matching yields",
                        ));
                    }
                    for t in &params[..*carry] {
                        t.check(true)?
                    }
                    let slice = |tensor: &Type, item: &Type| {
                        if let (Type::Tensor(p, d), Type::Tensor(q, s)) = (tensor, item) {
                            p == q
                                && d.get(*axis) == Some(steps)
                                && d.iter()
                                    .enumerate()
                                    .filter_map(|(i, v)| (i != *axis).then_some(v))
                                    .eq(s)
                        } else {
                            false
                        }
                    };
                    params[..*carry].iter().eq(args[..*carry].iter().copied())
                        && params[..*carry].iter().eq(yields[..*carry].iter().copied())
                        && params[..*carry] == results[..*carry]
                        && slice(args[*carry], &params[*carry])
                        && params[*carry + 1..]
                            .iter()
                            .eq(args[*carry + 1..].iter().copied())
                        && !params[*carry + 1..].iter().any(Type::linear)
                        && !params[*carry + 1..].iter().any(Type::contains_state)
                        && results[*carry..]
                            .iter()
                            .zip(&yields[*carry..])
                            .all(|(out, item)| slice(out, item))
                }
                (Control::Cond, [a, b]) => {
                    let (pa, ya) = self.signature(*a)?;
                    let (pb, yb) = self.signature(*b)?;
                    args.first() == Some(&&Type::boolean())
                        && pa == pb
                        && pa.iter().eq(args[1..].iter().copied())
                        && ya == yb
                        && ya.iter().copied().eq(results)
                }
                (Control::Random { stream }, []) => {
                    matches!(op.def.name.as_str(), "bernoulli" | "rng_bits" | "sample")
                        && !stream.is_empty()
                        && matches!(args.first(), Some(Type::Key(..)))
                        && op.def.effect == "explicit-key"
                }
                _ => false,
            };
            if !valid {
                return Err(Error::Invalid(
                    "check control regions, carried types and explicit stream inputs",
                ));
            }
        }
        Ok(())
    }
}

/// Observations required of the source, independent of a proposed batch
/// implementation. Only the first-order interface has a representation.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Interaction {
    FirstOrder,
    Live,
    Fairness,
    UnboundedWait,
}
