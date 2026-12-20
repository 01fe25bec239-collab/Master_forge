use super::*;
use num_traits::{One, ToPrimitive};

impl Plan {
    pub(super) fn tokens(&self, d: &Declaration, r: &V, y: &V) -> Verdict<Local> {
        let margin = if self.values.contains_key("margin") || self.values.contains_key("input_tol")
        {
            let tol = self.scalar("input_tol")?;
            let t = self.evidence("margin")?;
            let a = t
                .numbers()
                .filter(|v| v.iter().all(|x| !x.is_negative()) && t.shape == d.shape)
                .ok_or_else(|| invalid("margin"))?;
            Some((a, tol + tol))
        } else {
            None
        };
        let outside = |ids: &[Z]| {
            d.domain
                .as_ref()
                .is_some_and(|n| ids.iter().any(|x| x.is_negative() || x >= n))
        };
        let r = d.reference(r)?;
        if outside(&r) {
            return Err(bad_ref("T1"));
        }
        let y = d.candidate(y, false)?;
        if outside(&y) {
            return Err(structure("IndexDomain", "T2"));
        }
        if r == y {
            return Ok(pass("exact", "T3"));
        }
        match margin {
            None => Ok(local("Fail", "exact", "exact", "T4")),
            Some((a, b)) => Ok(change(
                r.iter().zip(y).zip(a).all(|((i, j), m)| *i == j || m <= b),
                false,
                "T5",
            )),
        }
    }
    pub(super) fn select(&self, d: &Declaration, r: &V, y: &V) -> Verdict<Local> {
        let top = self.checks == Checks::TopK;
        let (k, ordered) = if top {
            let k = self
                .value("k")?
                .int()
                .filter(|k| k.is_positive())
                .ok_or_else(|| invalid("k"))?;
            let V::Bool(ordered) = self.value("ordered")? else {
                return Err(invalid("ordered"));
            };
            (k.clone(), *ordered)
        } else {
            (Z::one(), true)
        };
        let cert = self.certified()?;
        let (allow, shape) = match self.value("allow")? {
            V::Tensor(t) => (
                self.radii
                    .get_or_init(|| t.numbers().filter(|a| a.iter().all(|x| !x.is_negative())))
                    .as_deref()
                    .ok_or_else(|| invalid("allow"))?,
                t.shape.as_slice(),
            ),
            _ => (std::slice::from_ref(self.scalar("allow")?), &[][..]),
        };
        let logits = self.evidence("ref_logits")?;
        let [b, v] = &logits.shape[..] else {
            return Err(invalid("ref_logits"));
        };
        let scores = self
            .scores
            .get_or_init(|| logits.numbers())
            .as_deref()
            .filter(|_| v.is_positive())
            .ok_or_else(|| invalid("ref_logits"))?;
        if &k > v {
            return Err(invalid("k"));
        }
        if shape.len() > 2
            || shape
                .iter()
                .rev()
                .zip(logits.shape.iter().rev())
                .any(|(a, n)| !a.is_one() && a != n)
        {
            return Err(invalid("allow"));
        }
        if d.domain.as_ref().is_some_and(|x| x != v) {
            return Err(invalid("ref_logits"));
        }
        if !matches!(&d.shape[..],[x] if !top&&x==b) && !matches!(&d.shape[..],[x,z] if x==b&&z==&k)
        {
            return Err(invalid("shape"));
        }
        let refs = d.reference(r)?;
        if b.is_zero() {
            d.candidate(y, false)?;
            return Err(inc("NoObservations", "e0"));
        }
        let k = k.to_usize().ok_or_else(|| invalid("k"))?;
        let width = v.to_usize().ok_or_else(|| invalid("ref_logits"))?;
        let ranked = self
            .order
            .get_or_init(|| scores.chunks_exact(width).flat_map(rank).collect());
        let mut seen = vec![false; width];
        for (ids, rr) in ranked.chunks_exact(width).zip(refs.chunks_exact(k)) {
            let selected = indices(rr, &mut seen).map_err(|_| bad_ref("A1"))?;
            if (ordered && ids[..k] != selected) || ids[..k].iter().any(|&i| !seen[i]) {
                return Err(bad_ref("A1"));
            }
        }
        let ys = d.candidate(y, false)?;
        let mut unchanged = true;
        let mut feasible = true;
        for (n, ((row, rr), cy)) in scores
            .chunks_exact(width)
            .zip(refs.chunks_exact(k))
            .zip(ys.chunks_exact(k))
            .enumerate()
        {
            let selected = indices(cy, &mut seen)?;
            if if ordered {
                cy == rr
            } else {
                rr.iter().all(|i| i.to_usize().is_some_and(|i| seen[i]))
            } {
                continue;
            }
            unchanged = false;
            if !feasible {
                continue;
            }
            let radius = |i: usize| {
                let col = if shape.last().is_none_or(One::is_one) {
                    0
                } else {
                    i
                };
                let base = if shape.len() == 2 && !shape[0].is_one() {
                    n * if shape[1].is_one() { 1 } else { width }
                } else {
                    0
                };
                &allow[base + col]
            };
            feasible = chain(
                &selected,
                &seen,
                ordered,
                |i| &row[i] - radius(i),
                |i| &row[i] + radius(i),
            );
        }
        Ok(if unchanged {
            pass("exact", "A3")
        } else {
            change(feasible, cert, "A4")
        })
    }
}
fn indices(ids: &[Z], seen: &mut [bool]) -> Verdict<Vec<usize>> {
    seen.fill(false);
    let mut out = Vec::with_capacity(ids.len());
    let mut duplicate = false;
    for n in ids {
        let i = n
            .to_usize()
            .filter(|&i| i < seen.len())
            .ok_or_else(|| structure("IndexDomain", "A2"))?;
        duplicate |= seen[i];
        seen[i] = true;
        out.push(i);
    }
    if duplicate {
        Err(structure("DuplicateIndex", "A2"))
    } else {
        Ok(out)
    }
}
fn chain(
    ids: &[usize],
    seen: &[bool],
    ordered: bool,
    lo: impl Fn(usize) -> Q,
    hi: impl Fn(usize) -> Q,
) -> bool {
    let mut floor = seen
        .iter()
        .enumerate()
        .filter(|&(_, x)| !*x)
        .map(|(i, _)| (lo(i), i, false))
        .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    for &i in ids.iter().rev() {
        if let Some((x, j, open)) = &floor {
            let upper = hi(i);
            if upper < *x || (upper == *x && (*open || i > *j)) {
                return false;
            }
            if !ordered {
                continue;
            }
            let lower = lo(i);
            floor = Some(if lower > *x {
                (lower, i, false)
            } else {
                (x.clone(), i, *open || i > *j)
            });
        } else if ordered {
            floor = Some((lo(i), i, false))
        }
    }
    true
}
/// Exact box predicate on already validated logits and elementwise allowances.
pub fn feasible(ids: &[usize], scores: &[Q], radii: &[Q], ordered: bool) -> bool {
    if ids.is_empty()
        || scores.len() != radii.len()
        || scores.len() > wire::LIMIT
        || radii.iter().any(Signed::is_negative)
    {
        return false;
    }
    let mut seen = vec![false; scores.len()];
    for &i in ids {
        if i >= scores.len() || seen[i] {
            return false;
        }
        seen[i] = true
    }
    chain(
        ids,
        &seen,
        ordered,
        |i| &scores[i] - &radii[i],
        |i| &scores[i] + &radii[i],
    )
}

fn rank(scores: &[Q]) -> Vec<usize> {
    let mut all: Vec<_> = (0..scores.len()).collect();
    all.sort_unstable_by(|&i, &j| scores[j].cmp(&scores[i]).then(i.cmp(&j)));
    all
}
pub fn first_k(scores: &[Q], ids: &[usize], k: usize, ordered: bool) -> bool {
    if k == 0 || k > scores.len() || k != ids.len() || scores.len() > wire::LIMIT {
        return false;
    }
    let mut all = rank(scores);
    all.truncate(k);
    if ordered {
        return all == ids;
    }
    let mut got = ids.to_vec();
    all.sort_unstable();
    got.sort_unstable();
    all == got
}
