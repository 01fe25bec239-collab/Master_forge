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
