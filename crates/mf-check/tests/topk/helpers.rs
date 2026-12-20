pub(super) fn frame(tag: u8, bytes: &[u8]) -> Vec<u8> {
    [&[tag][..], &(bytes.len() as u64).to_be_bytes(), bytes].concat()
}

pub(super) fn field(name: &str, value: Vec<u8>) -> Vec<u8> {
    [frame(b's', name.as_bytes()), value].concat()
}

pub(super) fn wire_shape(dims: &[u8]) -> Vec<u8> {
    frame(
        b'l',
        &dims
            .iter()
            .flat_map(|d| frame(b'i', &[*d]))
            .collect::<Vec<_>>(),
    )
}

pub(super) fn wire_tensor(dtype: &str, dims: &[u8], bytes: &[u8]) -> Vec<u8> {
    frame(
        b't',
        &[
            frame(b's', dtype.as_bytes()),
            wire_shape(dims),
            frame(b'y', bytes),
        ]
        .concat(),
    )
}

// Check all pairs on the required paths instead of propagating a floor.
// A single descending ID on a path forbids a tie between its endpoints.
pub(super) fn first_infeasible(
    ids: &[u8],
    ordered: bool,
    scores: &[u8],
    radii: &[u8],
) -> Option<usize> {
    let lower = |id: u8| i16::from(scores[id as usize]) - i16::from(radii[id as usize]);
    let mut failed = vec![false; ids.len()];
    for (rank, &id) in ids.iter().enumerate() {
        let upper = i16::from(scores[id as usize]) + i16::from(radii[id as usize]);
        let mut strict = false;
        let mut last = id;
        if ordered {
            for &next in &ids[rank + 1..] {
                strict |= last > next;
                if upper < lower(next) || (strict && upper == lower(next)) {
                    failed[rank] = true;
                    break;
                }
                last = next;
            }
        }
        for outside in 0..scores.len() as u8 {
            if !ids.contains(&outside)
                && (upper < lower(outside)
                    || (upper == lower(outside) && (strict || last > outside)))
            {
                failed[rank] = true;
                break;
            }
        }
    }
    if ordered {
        failed.iter().rposition(|&bad| bad)
    } else {
        failed.iter().position(|&bad| bad)
    }
}
