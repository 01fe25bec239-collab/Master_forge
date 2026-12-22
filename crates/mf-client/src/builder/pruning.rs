//! Refuse an unused possible fault before projection (3401, 3405, 3409,
//! 3510). The proposal harness checks agreement across the crate boundary.
use super::*;

pub(super) const MANDATORY: &str = "return the terminal dependency of each mandatory effect";

// Evaluate closed expressions in declaration order. Keep signed intermediate
// values. A variable or an invalid draft reference leaves the length open.
pub(super) fn closed_lengths(dims: &[Dimension]) -> Vec<Option<i128>> {
    use DimensionKind as K;
    let mut values: Vec<Option<i128>> = Vec::with_capacity(dims.len());
    for d in dims {
        let get = |id: Option<u32>| values.get(id? as usize).copied().flatten();
        let value = || match d.kind() {
            K::Literal => Some(i128::from(d.number?)),
            K::Add => get(d.left)?.checked_add(get(d.right)?),
            K::Scale => get(d.left)?.checked_mul(i128::from(d.number?)),
            K::FloorDiv => get(d.left)?.checked_div_euclid(i128::from(d.number?)),
            K::Modulo => get(d.left)?.checked_rem_euclid(i128::from(d.number?)),
            _ => None,
        };
        values.push(value());
    }
    values
}

pub(super) fn can_fail(p: &Proposal, node: &Node, open: impl Fn(&u32) -> bool + Copy) -> bool {
    use std::{collections::BTreeMap, sync::LazyLock};
    static ERRORS: LazyLock<BTreeMap<(&str, u32), &str>> = LazyLock::new(|| {
        include_str!("../../../../schemas/inventory/v1.toml")
            .split("\n[[op]]\n")
            .skip(1)
            .filter_map(|part| {
                let field = |prefix: &str| part.lines().find_map(|line| line.strip_prefix(prefix));
                let name = field("name = ")?.trim_matches('"');
                let version = field("version = ").map_or(1, |s| {
                    s.trim_matches('"').parse().expect("inventory version")
                });
                Some(((name, version), field("errors = ")?))
            })
            .collect()
    });
    let Some(errors) = ERRORS.get(&(node.operation(), node.version())) else {
        return false;
    };
    let ty = |n: &Node| n.r#type.and_then(|id| p.types.get(id as usize));
    let source = node
        .operands
        .first()
        .and_then(|&i| p.nodes.get(i as usize))
        .and_then(ty);
    let target = ty(node);
    let word = node.setting() as u32;
    let input = source.map_or(&[][..], |t| t.dimensions.as_slice());
    let output = target.map_or(&[][..], |t| t.dimensions.as_slice());
    let name = node.operation();
    let target = target.map(ValueType::element);
    // 3385, 3409. Checked arithmetic has no range proof in this profile.
    if errors.contains("\"IntegerOverflow\"") && target.is_some_and(|d| integer(d).is_some()) {
        return true;
    }
    if errors.contains("\"NotExact\"")
        && let (Some(from), Some(to)) = (source.map(ValueType::element), target)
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

// 3366, 3385. Sign and magnitude bits, excluding the sign bit.
fn integer(d: ElementType) -> Option<(bool, u8)> {
    use ElementType::*;
    Some(match d {
        I8 => (true, 7),
        I16 => (true, 15),
        I32 => (true, 31),
        I64 => (true, 63),
        U8 => (false, 8),
        U16 => (false, 16),
        U32 => (false, 32),
        U64 => (false, 64),
        _ => return None,
    })
}

// Inventory v1 convert (3366, 3385, 3409). Float to float rounds.
// Integer to float is exact through the destination's significand width.
fn total_conversion(from: ElementType, to: ElementType) -> bool {
    use ElementType::*;
    let Some((signed, bits)) = integer(from) else {
        return integer(to).is_none();
    };
    if let Some((accepts_sign, width)) = integer(to) {
        return (!signed || accepts_sign) && bits <= width;
    }
    bits <= match to {
        F8e4m3 => 4,
        F8e5m2 => 3,
        F16 => 11,
        Bf16 => 8,
        F32 => 24,
        F64 => 53,
        _ => return false,
    }
}
