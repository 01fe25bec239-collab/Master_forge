//! Localize a discrete failure only after the original comparison and replay.
//! No probe supplies a receipt, a decision or a commitment.
use super::*;
use forge_decision::{Bound as FrozenBound, wire};
use std::collections::BTreeSet;

pub(super) fn discrete(
    spec: &Discrete,
    reference: &[u8],
    candidate: &[u8],
    records: &[&[u8]],
    bound: &FrozenBound<'_>,
    reason: &str,
) -> Option<usize> {
    if reason == "Structural(DTypeShapeMismatch)" {
        return None;
    }
    // At this point both documents have the declared layout. Canonical
    // tensors end in the raw native words, including full-width integer IDs.
    let V::Map(decl) = wire::decode(&spec.declaration).ok()? else {
        return None;
    };
    let (V::Text(dtype), V::List(shape)) = (decl.get("dtype")?, decl.get("shape")?) else {
        return None;
    };
    let width = match dtype.as_str() {
        "uint8" | "int8" => 1,
        "uint16" | "int16" => 2,
        "uint32" | "int32" => 4,
        "uint64" | "int64" => 8,
        _ => return None,
    };
    let extent = |dim: &V| match dim {
        V::Int(n) => usize::try_from(n).ok(),
        _ => None,
    };
    let count = shape
        .iter()
        .try_fold(1usize, |n, d| n.checked_mul(extent(d)?))?;
    let start = candidate.len().checked_sub(count.checked_mul(width)?)?;
    let a = &reference[start..];
    let b = &candidate[start..];
    if reason == "exact" {
        return a
            .chunks_exact(width)
            .zip(b.chunks_exact(width))
            .position(|(r, y)| r != y);
    }

    // A token can differ inside its margin. A changed selection can also be
    // feasible. Find the first failing prefix using the same frozen predicate
    // and a valid reference suffix. Each step includes whole independent
    // rows, except for index-domain errors which precede duplicates in a row.
    let k = if spec.check == "topk" && reason != "Structural(IndexDomain)" {
        extent(shape.last()?)?
    } else {
        1
    };
    let mut lo = 0;
    let mut hi = count / k;
    let mut probe = reference.to_vec();
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        let end = start + mid * k * width;
        probe[start..end].copy_from_slice(&candidate[start..end]);
        probe[end..].copy_from_slice(&reference[end..]);
        if bound.evaluate(&Document::new(&probe)).outcomes[0].reason == reason {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let first = lo * k;
    if k == 1 {
        return Some(first);
    }
    let range = first * width..(first + k) * width;
    let mut row = b[range.clone()].chunks_exact(width);
    let offset = if reason == "Structural(DuplicateIndex)" {
        let mut seen = BTreeSet::new();
        row.position(|word| !seen.insert(word))
    } else {
        // For a rejected top-k row, locate its first changed selection.
        // Permutations within an unordered reference set are immaterial.
        let ordered = records.iter().any(|raw| {
            matches!(wire::decode(raw), Ok(V::Map(m)) if m.get("ordered") == Some(&V::Bool(true)))
        });
        let expected = a[range].chunks_exact(width);
        if ordered {
            row.zip(expected).position(|(y, r)| y != r)
        } else {
            let ids: BTreeSet<_> = expected.collect();
            row.position(|word| !ids.contains(word))
        }
    };
    offset.map(|i| first + i)
}
