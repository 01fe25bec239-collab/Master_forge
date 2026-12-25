//! Refuse an unused possible fault before projection (3401, 3405, 3409,
//! 3510). The proposal harness checks agreement across the crate boundary.
use crate::{DType, Dim, Op, Type, registry::Entry};

pub(super) const MANDATORY: &str = "return the terminal dependency of each mandatory effect";

fn number(ty: &Type) -> Option<DType> {
    match ty {
        Type::Scalar(p) | Type::Tensor(p, _) => Some(p.requested),
        _ => None,
    }
}

fn shape(ty: &Type) -> &[Dim] {
    match ty {
        Type::Tensor(_, dims) => dims,
        _ => &[],
    }
}

impl Entry {
    /// Whether the operation may have an error that it names. An axis or an array is not
    /// empty only if `some` says so.
    pub(crate) fn can_fail(
        &self,
        op: &Op,
        source: Option<&Type>,
        some: &dyn Fn(&Dim) -> bool,
    ) -> bool {
        let errors = self.errors;
        let word = op.words[0];
        let target = number(&op.ty);
        let open = |d: &Dim| !some(d);
        let input = source.map_or(&[][..], shape);
        let output = shape(&op.ty);
        let name = self.definition.name.as_str();
        // 3385, 3409. Checked arithmetic has no range proof in this profile.
        if errors.contains("\"IntegerOverflow\"") && target.is_some_and(|d| integer(d).is_some()) {
            return true;
        }
        if errors.contains("\"NotExact\"")
            && let (Some(from), Some(to)) = (source.and_then(number), target)
        {
            return !total_conversion(from, to);
        }
        // 3409. Reshape compares both volumes. EmptyAxis applies only to
        // the selected roll axis or the axes in the reduction mask.
        if errors.contains("\"ElementCount\"") {
            return input.iter().chain(output).any(open);
        }
        errors.contains("\"EmptyAxis\"")
            && if name == "roll" {
                input.get((word & 255) as usize).is_some_and(open)
            } else {
                input
                    .iter()
                    .take(32)
                    .enumerate()
                    .any(|(i, d)| word & (1 << i) != 0 && open(d))
            }
    }
}

// 3366, 3385. Sign and magnitude bits, excluding the sign bit.
fn integer(d: DType) -> Option<(bool, u8)> {
    use DType::*;
    Some(match d {
        I8 | I16 | I32 | I64 => (true, d.bits() - 1),
        U8 | U16 | U32 | U64 => (false, d.bits()),
        _ => return None,
    })
}

// Inventory v1 convert (3366, 3385, 3409). Float to float rounds.
// Integer to float is exact through the destination's significand width.
fn total_conversion(from: DType, to: DType) -> bool {
    use DType::*;
    let Some((signed, bits)) = integer(from) else {
        return integer(to).is_none();
    };
    if let Some((accepts_sign, width)) = integer(to) {
        return (!signed || accepts_sign) && bits <= width;
    }
    bits <= match to {
        F8E4M3 => 4,
        F8E5M2 => 3,
        F16 => 11,
        BF16 => 8,
        F32 => 24,
        F64 => 53,
        _ => return false,
    }
}
