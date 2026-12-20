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
    let width = integer_width(dtype)?;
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
        let ids = row
            .map(|b| usize::try_from(unsigned(b)).ok())
            .collect::<Option<Vec<_>>>()?;
        topk_index(records, lo, &ids)
    };
    offset.map(|i| first + i)
}

fn extent(dim: &V) -> Option<usize> {
    match dim {
        V::Int(n) => usize::try_from(n).ok(),
        _ => None,
    }
}

fn integer_width(dtype: &str) -> Option<usize> {
    match dtype {
        "uint8" | "int8" => Some(1),
        "uint16" | "int16" => Some(2),
        "uint32" | "int32" => Some(4),
        "uint64" | "int64" => Some(8),
        _ => None,
    }
}

fn unsigned(bytes: &[u8]) -> u64 {
    let mut word = [0; 8];
    word[..bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(word)
}

// The frozen tensor's fields are private. Its canonical payload is precisely
// the three frames [dtype, shape, bytes]. Read those with the same decoder,
// changing only the envelope on a fresh encoding after validation.
fn tensor(value: &V) -> Option<Tensor> {
    let V::Tensor(_) = value else { return None };
    let mut encoded = value.encode();
    encoded[0] = b'l';
    let V::List(fields) = wire::decode(&encoded).ok()? else {
        return None;
    };
    let [V::Text(dtype), V::List(dims), V::Bytes(bytes)] = fields.as_slice() else {
        return None;
    };
    Some(Tensor::new(
        dtype,
        dims.iter().map(extent).collect::<Option<_>>()?,
        bytes.clone(),
    ))
}

fn number(t: &Tensor, i: usize) -> Option<V> {
    let Some(width) = integer_width(&t.dtype) else {
        return evaluate::word(t, i);
    };
    let bytes = t.bytes.get(i * width..(i + 1) * width)?;
    let mut n = i128::from(unsigned(bytes));
    if t.dtype.starts_with("int") && bytes[width - 1] & 0x80 != 0 {
        n -= 1_i128 << (width * 8);
    }
    Some(exact_dyadic(n, 0))
}

// Reproduce the interval constraints for just the rejected row. Only the
// frozen verdict decides the failure. The extra pass locates its witness.
fn topk_index(records: &[&[u8]], row: usize, ids: &[usize]) -> Option<usize> {
    let mut fields = wire::Map::new();
    for raw in records {
        let V::Map(record) = wire::decode(raw).ok()? else {
            return None;
        };
        fields.extend(record.into_iter().filter(|(_, v)| *v != V::Null));
    }
    let ordered = fields.get("ordered") == Some(&V::Bool(true));
    let logits = tensor(fields.get("ref_logits")?)?;
    let &[_, v] = logits.shape.as_slice() else {
        return None;
    };
    let allow = fields.remove("allow")?;
    let radii = tensor(&allow);
    let interval = |id: usize| {
        let V::Ratio(score) = number(&logits, row * v + id)? else {
            return None;
        };
        let radius = match &allow {
            V::Int(n) => (n.clone(), 1.into()).into(),
            V::Ratio(q) => q.clone(),
            _ => {
                let t = radii.as_ref()?;
                // Broadcast the trailing vocabulary and batch axes independently.
                let col = if t.shape.last().is_none_or(|&n| n == 1) {
                    0
                } else {
                    id
                };
                let base = match t.shape.as_slice() {
                    [b, w] if *b != 1 => row * w,
                    _ => 0,
                };
                let V::Ratio(q) = number(t, base + col)? else {
                    return None;
                };
                q
            }
        };
        Some((&score - &radius, score + radius))
    };

    let mut selected = vec![false; v];
    for &id in ids {
        selected[id] = true;
    }
    // Visit outsiders in ID order so the lower ID retains an exact tie.
    let mut floor = None;
    for (id, &inside) in selected.iter().enumerate() {
        if !inside {
            let (lower, _) = interval(id)?;
            if floor.as_ref().is_none_or(|(x, _, _)| lower > *x) {
                floor = Some((lower, id, false));
            }
        }
    }
    // Unordered selections face the same outsider independently, in
    // output order. An ordered chain must be established from last to
    // first. A failed rank cannot supply a floor to the preceding rank.
    for step in 0..ids.len() {
        let rank = if ordered { ids.len() - 1 - step } else { step };
        let id = ids[rank];
        let (lower, upper) = interval(id)?;
        if let Some((x, j, open)) = &floor {
            if upper < *x || (upper == *x && (*open || id > *j)) {
                return Some(rank);
            }
            if ordered {
                floor = Some(if lower > *x {
                    (lower, id, false)
                } else {
                    (x.clone(), id, *open || id > *j)
                });
            }
        } else if ordered {
            floor = Some((lower, id, false));
        }
    }
    None
}

#[cfg(test)]
#[path = "../../tests/topk/mod.rs"]
mod topk_tests;
