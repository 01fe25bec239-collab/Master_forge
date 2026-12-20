use super::*;
use num_traits::{One, ToPrimitive};

fn block(key: [u32; 2], i: u32) -> [u32; 2] {
    let k = [key[0], key[1], 0x1bd11bda ^ key[0] ^ key[1]];
    let mut a = k[0];
    let mut b = i.wrapping_add(k[1]);
    for n in 0..20 {
        a = a.wrapping_add(b);
        b = b.rotate_left([13, 15, 26, 6, 17, 29, 16, 24][n % 8]) ^ a;
        if n % 4 == 3 {
            let t = n / 4 + 1;
            a = a.wrapping_add(k[t % 3]);
            b = b.wrapping_add(k[(t + 1) % 3]).wrapping_add(t as u32);
        }
    }
    [a, b]
}
fn draw(key: [u32; 2], i: usize) -> Q {
    let [a, b] = block(key, i as u32);
    Q::new(((a ^ b) >> 9).into(), Z::one() << 23)
}
fn replay(v: &V, mode: Registry) -> Option<Option<[u32; 2]>> {
    let m = v.map()?;
    if m.keys().any(|k| !REPLAY.contains(&k.as_str()))
        || m.get("backend").is_some_and(|x| x.text().is_none())
    {
        return None;
    }
    let n = match m.get("rng")?.text()? {
        RNG => 2,
        "rbg@1" | "unsafe_rbg@1" => 4,
        _ => return None,
    };
    let (id, version) = m.get("sampler")?.text()?.rsplit_once('@')?;
    if id.is_empty() || version.is_empty() {
        return None;
    }
    let words = m.get("key")?.list()?;
    let u = |v: &V| v.int()?.to_u32();
    if words.len() != n || words.iter().any(|v| u(v).is_none()) {
        return None;
    }
    let mut k = [u(&words[0])?, u(&words[1])?];
    for step in m.get("path")?.list()? {
        let i = match step.list()? {
            [op, d] if op.text()? == "fold_in" => u(d)?,
            [op, count, i] if op.text()? == "split" => {
                let n = count.int()?.to_u64()?;
                let j = u(i)?;
                if u64::from(j) >= n || n > 1 << 32 {
                    return None;
                }
                j
            }
            _ => return None,
        };
        k = block(k, i)
    }
    Some(registered(m, mode).then_some(k))
}
struct Row {
    cdf: Vec<Q>,
    last: usize,
}
impl Row {
    fn from(p: &[Q]) -> Option<Self> {
        let last = p.iter().rposition(|x| x.is_positive())?;
        let mut sum = Q::zero();
        let mut cdf = Vec::with_capacity(p.len());
        for x in p {
            if x.is_negative() || x > &Q::one() {
                return None;
            }
            sum += x;
            cdf.push(sum.clone());
        }
        Some(Self { cdf, last })
    }
    fn contains(&self, b: &Q) -> bool {
        self.last == 0 || self.cdf[self.last - 1] <= b + Q::one()
    }
    fn token(&self, u: &Q) -> usize {
        self.cdf.partition_point(|x| x <= u).min(self.last)
    }
    fn fits(&self, b: &Q, c: usize, u: &Q) -> bool {
        (c == 0 || self.cdf[c - 1] <= u + b) && (c == self.last || u < &(&self.cdf[c] + b))
    }
}
/// C4 on one validated probability row. Check cross-token order as well as endpoints.
pub fn admissible(p: &[Q], b: &Q, draws: &[(usize, Q)]) -> bool {
    if p.len() > wire::LIMIT || draws.len() > wire::LIMIT || b.is_negative() {
        return false;
    }
    let Some(row) = Row::from(p) else {
        return false;
    };
    row.contains(b)
        && draws.iter().all(|(c, u)| {
            p.get(*c).is_some_and(Signed::is_positive)
                && !u.is_negative()
                && u < &Q::one()
                && row.fits(b, *c, u)
        })
        && monotone(draws.to_vec())
}
fn monotone(mut pairs: Vec<(usize, Q)>) -> bool {
    pairs.sort_unstable();
    pairs
        .windows(2)
        .all(|w| w[0].0 == w[1].0 || w[0].1 < w[1].1)
}
pub(super) struct Table {
    p: Vec<Q>,
    rows: Vec<Row>,
    width: Z,
}
impl Table {
    fn parse(t: &Tensor) -> Option<Self> {
        let (e, m) = wire::format(&t.dtype)?;
        let width = match t.shape.as_slice() {
            [v] | [_, v] => v,
            _ => return None,
        };
        if width.is_zero() {
            return None;
        }
        let p = t.numbers()?;
        let mut rows = vec![];
        if !p.is_empty() {
            let tol = Q::new(Z::one(), Z::one() << (m + 1))
                + Q::new(width.clone(), Z::one() << ((1 << (e - 1)) + m - 1));
            for probs in p.chunks_exact(width.to_usize()?) {
                let row = Row::from(probs)?;
                if (row.cdf.last()? - Q::one()).abs() > tol {
                    return None;
                }
                rows.push(row)
            }
        }
        Some(Self {
            p,
            rows,
            width: width.clone(),
        })
    }
    fn row(&self, i: usize) -> &Row {
        &self.rows[if self.rows.len() == 1 { 0 } else { i }]
    }
    fn tokens(&self, ids: &[Z]) -> Verdict<Vec<usize>> {
        let indices: Vec<usize> = ids
            .iter()
            .map(|x| x.to_usize().filter(|_| x < &self.width))
            .collect::<Option<_>>()
            .ok_or_else(|| structure("IndexDomain", "s2"))?;
        for (i, &c) in indices.iter().enumerate() {
            let r = self.row(i);
            if r.cdf[c].is_zero() || (c > 0 && r.cdf[c - 1] == r.cdf[c]) {
                return Err(structure("SupportViolation", "s3"));
            }
        }
        Ok(indices)
    }
}
struct Shared<'a> {
    r: Vec<Z>,
    table: Option<&'a Table>,
    key: Option<[u32; 2]>,
}
impl Plan {
    fn shared(&self, d: &Declaration, r: &V) -> Verdict<Shared<'_>> {
        let record = self.values.get("ref_replay");
        let key = record
            .map(|v| replay(v, self.mode).ok_or_else(|| invalid("ref_replay")))
            .transpose()?
            .flatten();
        let table = match self.values.get("ref_probs") {
            None if record.is_some() => return Err(missing("ref_probs")),
            None => None,
            Some(v) => {
                let t = v.tensor().ok_or_else(|| invalid("ref_probs"))?;
                if let [n, _] = &t.shape[..]
                    && !n.is_one()
                    && n != &Z::from(wire::elements(&d.shape))
                {
                    return Err(invalid("ref_probs"));
                }
                // The record is immutable. Test each declaration separately from the row payload.
                Some(
                    self.table
                        .get_or_init(|| Table::parse(t))
                        .as_ref()
                        .filter(|p| d.domain.as_ref().is_none_or(|v| v == &p.width))
                        .ok_or_else(|| invalid("ref_probs"))?,
                )
            }
        };
        let r = d.reference(r)?;
        if let Some(t) = &table {
            let indices = t.tokens(&r).map_err(|_| bad_ref("s1"))?;
            if let Some(k) = key
                && indices
                    .iter()
                    .enumerate()
                    .any(|(i, &c)| c != t.row(i).token(&draw(k, i)))
            {
                return Err(bad_ref("c2"));
            }
        } else if r
            .iter()
            .any(|i| i.is_negative() || d.domain.as_ref().is_some_and(|v| i >= v))
        {
            return Err(bad_ref("s1"));
        }
        Ok(Shared { r, table, key })
    }
    pub(super) fn sample(&self, d: &Declaration, r: &V, y: &V) -> Vec<Local> {
        let common = self.shared(d, r);
        self.checks
            .names()
            .iter()
            .map(|&p| {
                if p == S
                    && !self.values.contains_key("ref_probs")
                    && !self.values.contains_key("ref_replay")
                {
                    return missing("ref_probs");
                }
                let z = match &common {
                    Ok(z) => z,
                    Err(e) => return e.clone(),
                };
                if p == C {
                    self.coupled(d, z, y)
                } else {
                    self.screen(d, z, y)
                }
                .unwrap_or_else(|e| e)
            })
            .collect()
    }
    fn coupled(&self, d: &Declaration, z: &Shared, y: &V) -> Verdict<Local> {
        let cert = self.certified()?;
        let rr = self.values.get("ref_replay");
        let cr = self.values.get("replay");
        let equal = rr.is_some() && rr == cr;
        let b = if equal || self.values.contains_key("cdf_allow") {
            Some(self.scalar("cdf_allow")?)
        } else {
            None
        };
        if cr.is_some_and(|v| replay(v, self.mode).is_none()) {
            return Err(invalid("replay"));
        }
        if let (Some(b), Some(t)) = (b, &z.table)
            && t.rows.iter().any(|r| !r.contains(b))
        {
            return Err(invalid("cdf_allow"));
        }
        if rr.is_some() && z.key.is_none() {
            return Err(inc("DrawsNotDerivable", "c1"));
        }
        let (true, Some(k), Some(t), Some(b)) = (equal, z.key, &z.table, b) else {
            return Err(inc("UncoupledSampling", "u0"));
        };
        let y = d.candidate(y, false)?;
        let ids = t.tokens(&y)?;
        if y == z.r {
            return Ok(pass(C, "c3"));
        }
        let mut pairs = vec![];
        for (i, c) in ids.into_iter().enumerate() {
            let u = draw(k, i);
            if !t.row(i).fits(b, c, &u) {
                return Ok(change(false, cert, "c4"));
            }
            if t.rows.len() == 1 {
                pairs.push((c, u))
            }
        }
        Ok(change(monotone(pairs), cert, "c4"))
    }
    fn screen(&self, d: &Declaration, z: &Shared, y: &V) -> Verdict<Local> {
        let t = z.table.as_ref().ok_or_else(|| missing("ref_probs"))?;
        let alpha = self.scalar("alpha")?;
        if alpha.is_zero() || alpha >= &Q::one() {
            return Err(invalid("alpha"));
        }
        let delta = self.scalar("prob_allow")?;
        let own = match self.value("counts_of")?.text() {
            Some("separate") => false,
            Some("output") => true,
            _ => return Err(invalid("counts_of")),
        };
        let counts = self.evidence("counts")?;
        let bins = counts
            .ints()
            .filter(|a| {
                counts.shape.len() == 1
                    && t.rows.len() == 1
                    && a.len() == t.p.len()
                    && a.iter().all(|n| !n.is_negative())
            })
            .ok_or_else(|| invalid("counts"))?;
        let n: Z = bins.iter().sum();
        let y = d.candidate(y, true)?;
        if own {
            let mut hist = vec![0usize; bins.len()];
            for token in &y {
                if let Some(k) = token.to_usize().and_then(|j| hist.get_mut(j)) {
                    *k += 1
                }
            }
            if n != Z::from(y.len()) || hist.into_iter().zip(&bins).any(|(h, k)| Z::from(h) != *k) {
                return Err(inc("CountsInconsistent", "w1"));
            }
        }
        t.tokens(&y)?;
        if n.is_zero() {
            return Err(local("Inconclusive", "NoSamples", S, "w2"));
        }
        if bins
            .iter()
            .zip(&t.p)
            .any(|(c, p)| c.is_positive() && p.is_zero())
        {
            return Err(structure("SupportViolation", "w3"));
        }
        if bins.len() == 1 {
            return Ok(local("Pass", "NotRejected", S, "w4"));
        }
        let l1: Q = bins
            .iter()
            .zip(&t.p)
            .map(|(c, p)| (Q::new(c.clone(), n.clone()) - p).abs())
            .sum();
        Ok(if rejects(&l1, delta, &n, bins.len(), alpha) {
            local("Fail", "Rejected", S, "w5")
        } else {
            local("Pass", "NotRejected", S, "w6")
        })
    }
}

// ln(x) = 2 atanh((x-1)/(x+1)). On [1,2] the omitted tail is at most 3 times the next power.
fn log_range(x: Q, terms: usize) -> (Q, Q) {
    let z = (&x - Q::one()) / (x + Q::one());
    let step = &z * &z;
    let mut power = z;
    let mut sum = Q::zero();
    for i in 0..terms {
        sum += &power / Z::from(2 * i + 1);
        power *= &step
    }
    sum *= Z::from(2);
    let upper = &sum + power * Z::from(3);
    (sum, upper)
}
fn rejects(l1: &Q, delta: &Q, n: &Z, v: usize, alpha: &Q) -> bool {
    if l1 <= delta {
        return false;
    }
    let d = l1 - delta;
    let lhs = &d * &d * n / Z::from(2);
    let a = ((Z::one() << v) - 2u8) * alpha.denom();
    let mut exponent = (a.bits() - alpha.numer().bits()) as usize;
    if a < alpha.numer() << exponent {
        exponent -= 1
    }
    let scale = Z::from(exponent);
    if lhs <= Q::new(scale.clone(), 2.into()) {
        return false;
    }
    if lhs >= Q::from_integer(&scale + 1) {
        return true;
    }
    let mut terms = 4;
    loop {
        let (lo, hi) = log_range(Q::from_integer(2.into()), terms);
        let unit = Z::one() << (terms * 4);
        let base = (&a * &unit) / (alpha.numer() << exponent);
        let (low, _) = log_range(Q::new(base.clone(), unit.clone()), terms);
        let (_, high) = log_range(Q::new(base + 1, unit), terms);
        if lhs <= lo * &scale + low {
            return false;
        }
        if lhs > hi * &scale + high {
            return true;
        }
        terms *= 2;
    }
}
pub fn cut_index(p: &[Q], bits: usize) -> Option<Vec<Z>> {
    if !matches!(bits, 23 | 64) || p.len() > wire::LIMIT {
        return None;
    }
    // The standalone arithmetic probe also accepts unnormalised nonnegative masses.
    if p.iter().any(Signed::is_negative) {
        return None;
    }
    let last = p.iter().rposition(Signed::is_positive)?;
    let m = Z::one() << bits;
    let mut sum = Q::zero();
    Some(
        p.iter()
            .enumerate()
            .map(|(i, x)| {
                sum += x;
                if i >= last || sum >= Q::one() {
                    m.clone()
                } else {
                    (&sum * &m).ceil().to_integer()
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn p3_derived() {
        assert_eq!(draw([0, 42], 0), Q::new(4099593.into(), 8388608.into()))
    }
    #[test]
    fn p5_joint() {
        let h = Q::new(1.into(), 2.into());
        assert!(!admissible(
            &[h.clone(), h.clone()],
            &Q::one(),
            &[(0, h.clone()), (1, h)]
        ))
    }
    #[test]
    fn p1_cutoff() {
        let q = |n, d| Q::new(Z::from(n), Z::from(d));
        assert!(!rejects(
            &q(9, 25),
            &Q::from_float(0.0883796968518761).unwrap(),
            &100.into(),
            2,
            &Q::from_float(0.05).unwrap()
        ))
    }
}
