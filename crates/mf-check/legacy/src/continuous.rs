//! Raw continuous observations. A bytes field here is never normalized as a token tensor.
use crate::{
    Q, V, Z,
    gate::{Binding, CR, DEPS},
    wire,
};
use num_traits::{One, Signed, ToPrimitive, Zero};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    ReferenceInvalid,
    DTypeMismatch,
    ShapeMismatch,
    MaskMismatch,
    NonFiniteMismatch,
    NonFiniteCandidate,
    NoObservations,
    InvalidPolicy,
    BoundInapplicable,
    Overflow,
}
use Issue::*;
pub type Checked<T> = Result<T, Issue>;
#[derive(Clone, Copy)]
struct Raw<'a> {
    dtype: &'a str,
    shape: &'a [V],
    data: &'a [u8],
}
fn raw(v: &V) -> Option<Raw<'_>> {
    let [d, s, V::Bytes(b)] = v.list()? else {
        return None;
    };
    Some(Raw {
        dtype: d.text()?,
        shape: s.list()?,
        data: b,
    })
}
fn count(shape: &[V]) -> Option<usize> {
    if shape
        .iter()
        .any(|x| x.int().is_none_or(Signed::is_negative))
    {
        return None;
    }
    if shape.iter().any(|x| x.int().is_some_and(Zero::is_zero)) {
        return Some(0);
    }
    shape
        .iter()
        .try_fold(1usize, |n, x| n.checked_mul(x.int()?.to_usize()?))
}
fn mask<'a>(m: &'a V, sh: &[V], n: usize) -> Option<Option<&'a [u8]>> {
    if *m == V::Null {
        return Some(None);
    }
    let t = raw(m)?;
    (t.dtype == "bool"
        && t.shape == sh
        && t.data.len() == n
        && t.data
            .chunks(wire::LIMIT)
            .all(|chunk| chunk.iter().all(|&b| b <= 1)))
    .then_some(Some(t.data))
}
#[derive(Clone, Copy)]
struct Words<'a> {
    data: &'a [u8],
    width: usize,
    e: usize,
    m: usize,
}
impl<'a> Words<'a> {
    fn new(t: Raw<'a>, shape: &[V], n: usize) -> Option<Self> {
        let (e, m) = wire::format(t.dtype)?;
        let width = (e + m + 1) / 8;
        (shape == t.shape && t.data.len() == n.checked_mul(width)?).then_some(Self {
            data: t.data,
            width,
            e,
            m,
        })
    }
    fn bits(self, i: usize) -> u64 {
        wire::word(&self.data[i * self.width..(i + 1) * self.width])
    }
    fn class(self, i: usize) -> i8 {
        let w = self.bits(i);
        if (w >> self.m) & ((1 << self.e) - 1) != (1 << self.e) - 1 {
            0
        } else if w & ((1 << self.m) - 1) != 0 {
            2
        } else if w >> (self.m + self.e) == 1 {
            -1
        } else {
            1
        }
    }
    fn scaled(self, i: usize) -> Z {
        let w = self.bits(i);
        let e = (w >> self.m) & ((1 << self.e) - 1);
        let mant = (w & ((1 << self.m) - 1)) | if e == 0 { 0 } else { 1 << self.m };
        let units = 1075 + e.max(1) as usize - (1 << (self.e - 1)) - self.m;
        let n = Z::from(mant) << units;
        if w >> (self.m + self.e) == 0 { n } else { -n }
    }
}
pub struct Active<'a> {
    n: usize,
    mask: Option<&'a [u8]>,
    reference: Words<'a>,
    candidate: Words<'a>,
    native: Raw<'a>,
}
pub fn validate(row: &V) -> Checked<Active<'_>> {
    let [
        V::Text(_),
        V::Text(rd),
        V::Text(cd),
        V::List(shape),
        V::Bool(expect),
        r,
        y,
        rm,
        cm,
    ] = row.list().ok_or(ReferenceInvalid)?
    else {
        return Err(ReferenceInvalid);
    };
    if wire::format(rd).is_none() || wire::format(cd).is_none() {
        return Err(ReferenceInvalid);
    }
    let n = count(shape).ok_or(ReferenceInvalid)?;
    let reference = raw(r)
        .filter(|t| t.dtype == rd)
        .and_then(|t| Words::new(t, shape, n))
        .ok_or(ReferenceInvalid)?;
    let active = mask(rm, shape, n).ok_or(ReferenceInvalid)?;
    let enabled = |i: usize| active.is_none_or(|m| m[i] == 1);
    if !expect && (0..n).any(|i| enabled(i) && reference.class(i) != 0) {
        return Err(ReferenceInvalid);
    }
    let native = raw(y).filter(|t| t.dtype == cd).ok_or(DTypeMismatch)?;
    let candidate = Words::new(native, shape, n).ok_or(ShapeMismatch)?;
    if let Some(m) = mask(cm, shape, n).ok_or(MaskMismatch)?
        && (0..n).any(|i| enabled(i) != (m[i] == 1))
    {
        return Err(MaskMismatch);
    }
    let mut observed = false;
    let mut extra = false;
    for i in (0..n).filter(|&i| enabled(i)) {
        observed = true;
        let a = reference.class(i);
        let b = candidate.class(i);
        if a != 0 && a != b {
            return Err(NonFiniteMismatch);
        }
        extra |= a == 0 && b != 0;
    }
    if extra {
        return Err(NonFiniteCandidate);
    }
    if !observed {
        return Err(NoObservations);
    }
    Ok(Active {
        n,
        mask: active,
        reference,
        candidate,
        native,
    })
}
#[derive(Debug, PartialEq, Eq)]
pub struct Norms {
    pub n: usize,
    pub error: Z,
    pub reference: Z,
}
impl Active<'_> {
    fn active(&self, i: usize) -> bool {
        self.mask.is_none_or(|m| m[i] != 0)
    }
    pub fn exact(&self, replay: &V) -> bool {
        let Some(t) = raw(replay) else { return false };
        if t.dtype != self.native.dtype
            || t.shape != self.native.shape
            || t.data.len() != self.native.data.len()
        {
            return false;
        }
        let width = self.candidate.width;
        t.data
            .chunks_exact(width)
            .zip(self.native.data.chunks_exact(width))
            .enumerate()
            .all(|(i, (a, b))| !self.active(i) || a == b)
    }
    pub fn norms(&self) -> Norms {
        let mut out = Norms {
            n: 0,
            error: Z::zero(),
            reference: Z::zero(),
        };
        for i in 0..self.n {
            if !self.active(i) || self.reference.class(i) != 0 {
                continue;
            }
            let r = self.reference.scaled(i);
            let diff = self.candidate.scaled(i) - &r;
            out.n += 1;
            out.error += &diff * &diff;
            out.reference += &r * &r;
        }
        out
    }
}
impl Norms {
    pub fn target(&self, metric: &str, tau: Option<&Q>, replayed: bool) -> &'static str {
        self.target_if_run(metric, tau, true, replayed)
    }
    pub(crate) fn target_if_run(
        &self,
        metric: &str,
        tau: Option<&Q>,
        evaluated: bool,
        replayed: bool,
    ) -> &'static str {
        let denom = match metric {
            "RelativeL2" if !self.reference.is_zero() => self.reference.clone(),
            "AbsoluteL2" if self.n > 0 => Z::one() << 2148,
            "RelativeL2" | "AbsoluteL2" => return "TargetUndefined",
            _ => return "InvalidPolicy",
        };
        let Some(t) = tau.filter(|x| !x.is_negative()) else {
            return "InvalidPolicy";
        };
        if !evaluated {
            return "MissingRequiredEvidence";
        }
        if &self.error * t.denom() * t.denom() <= denom * t.numer() * t.numer() {
            "Pass"
        } else if replayed {
            "Fail"
        } else {
            "WitnessNotReplayed"
        }
    }
}
fn typed(x: &V) -> bool {
    match x {
        V::List(a) => a.iter().all(typed),
        V::Map(_) | V::X | V::Tensor(_) => false,
        _ => true,
    }
}
fn digest(v: V) -> String {
    hex::encode(Sha256::digest(v.encode()))
}
pub fn seal(context: &V, rows: &V, output: &str, evidence: &V) -> Checked<Binding> {
    let slots = evidence
        .list()
        .filter(|v| v.len() == 4)
        .ok_or(InvalidPolicy)?;
    if ![context, rows, evidence].into_iter().all(typed) {
        return Err(InvalidPolicy);
    }
    let root = digest(V::List(vec![
        V::Text("co-observation@2".into()),
        context.clone(),
        rows.clone(),
    ]));
    let hashes = CR
        .iter()
        .enumerate()
        .map(|(i, &check)| {
            let deps = V::List(DEPS[i].iter().map(|&j| V::Int(j.into())).collect());
            digest(V::List(vec![
                V::Text("continuous@2".into()),
                V::Text(root.clone()),
                V::Text(output.into()),
                V::Text(check.into()),
                deps,
                slots[i].clone(),
            ]))
        })
        .collect();
    Ok((root, hashes))
}

/// Binary32 round-to-nearest, ties to even, with gradual underflow.
pub fn rn32(x: &Q) -> Checked<Q> {
    if x.is_zero() {
        return Ok(Q::zero());
    }
    let n = x.numer().abs();
    let d = x.denom();
    let mut e = i128::from(n.bits()) - i128::from(d.bits());
    if e > 128 {
        return Err(Overflow);
    }
    if e < -150 {
        return Ok(Q::zero());
    }
    if if e >= 0 {
        n < d << e as usize
    } else {
        (&n << (-e) as usize) < *d
    } {
        e -= 1
    }
    let shift = e.max(-126) - 23;
    let unit = if shift >= 0 {
        Q::from_integer(Z::one() << shift as usize)
    } else {
        Q::new(Z::one(), Z::one() << (-shift) as usize)
    };
    let steps = x.abs() / &unit;
    let floor = steps.to_integer();
    let rem = (steps.numer() % steps.denom()) << 1usize;
    let up = rem > *steps.denom() || (rem == *steps.denom() && floor.bit(0));
    let rounded = unit * (floor + u8::from(up));
    if rounded >= Q::from_integer(Z::one() << 128) {
        return Err(Overflow);
    }
    Ok(if x.is_negative() { -rounded } else { rounded })
}
pub type Interval = (Q, Q);
pub fn ordered(leaves: &[(Q, Q, Q)]) -> Checked<Interval> {
    let n = leaves.len();
    if !(1..=64).contains(&n) {
        return Err(BoundInapplicable);
    }
    let mut h = vec![vec![(Q::zero(), Q::zero()); n + 1]; n];
    for (i, (a, b, w)) in leaves.iter().enumerate() {
        if a > b {
            return Err(BoundInapplicable);
        }
        let (l, r) = if w.is_negative() { (b, a) } else { (a, b) };
        h[i][i + 1] = (rn32(&(l * w))?, rn32(&(r * w))?);
    }
    for len in 2..=n {
        for i in 0..=n - len {
            let j = i + len;
            for k in i + 1..j {
                let a = rn32(&(&h[i][k].0 + &h[k][j].0))?;
                let b = rn32(&(&h[i][k].1 + &h[k][j].1))?;
                if k == i + 1 || a < h[i][j].0 {
                    h[i][j].0 = a
                }
                if k == i + 1 || b > h[i][j].1 {
                    h[i][j].1 = b
                }
            }
        }
    }
    Ok(h[0][n].clone())
}
pub struct Step {
    pub a: Q,
    pub b: Q,
    pub fused: bool,
    pub separate: bool,
}
pub fn affine(initial: &Q, trace: &[Step]) -> Checked<Vec<Interval>> {
    if !(1..=wire::LIMIT).contains(&trace.len()) {
        return Err(BoundInapplicable);
    }
    let mut out = Vec::with_capacity(trace.len());
    let mut pair = (initial.clone(), initial.clone());
    for s in trace {
        let mut values = Vec::with_capacity(4);
        for x in [&pair.0, &pair.1] {
            let p = &s.a * x;
            if s.fused {
                values.push(rn32(&(&p + &s.b))?)
            }
            if s.separate {
                values.push(rn32(&(rn32(&p)? + &s.b))?)
            }
        }
        let min = values.iter().min().ok_or(BoundInapplicable)?;
        let max = values.iter().max().ok_or(BoundInapplicable)?;
        pair = (min.clone(), max.clone());
        out.push(pair.clone());
    }
    Ok(out)
}
pub fn named_bound(
    policy: &str,
    id: &str,
    verified: bool,
    hulls: Checked<Vec<Interval>>,
    positions: &[(bool, Q, Q)],
    witness: Option<(usize, Q, Q)>,
    replay: Option<bool>,
) -> (&'static str, &'static str) {
    let local = (|| {
        if policy.is_empty() || policy != id {
            return "BoundNotIdentified";
        }
        let Ok(h) = hulls else {
            return "BoundInapplicable";
        };
        if !verified
            || !matches!(id, "OrderedTreeHull@1" | "AffineHull@1")
            || h.len() != positions.len()
            || h.is_empty()
        {
            return "BoundInapplicable";
        }
        let mut active = false;
        let mut exceeded = false;
        for (i, ((on, r, y), (lo, hi))) in positions.iter().zip(h).enumerate() {
            if !on {
                continue;
            }
            active = true;
            let error = (y - r).abs();
            let rad = (lo - r).abs().max((hi - r).abs());
            if error > rad {
                exceeded = true;
                if witness
                    .as_ref()
                    .is_some_and(|(j, a, b)| *j == i && *a == error && *b == rad)
                {
                    return "Disproven";
                }
            }
        }
        if !active {
            "NoObservations"
        } else if exceeded {
            "WitnessMissing"
        } else {
            "Proven"
        }
    })();
    (
        local,
        match replay {
            Some(true) => "Proven",
            Some(false) => "ReplayDiffers",
            None if local == "Disproven" => "Disproven",
            None => "ScheduleNotIdentified",
        },
    )
}

use crate::gate::{Key, Receipt};
use serde_json::Value as J;
pub struct Observation<'a> {
    pub context: &'a V,
    pub rows: &'a V,
    pub output: &'a str,
    pub evidence: &'a V,
    pub key: Key,
}
pub struct Outcome {
    pub check: String,
    pub status: J,
    pub reason: J,
    pub scope: String,
    pub witness: J,
}
impl Observation<'_> {
    /// Materialize already evaluated, trusted local propositions, with mandatory structure precedence.
    pub fn emit(&self, locals: Vec<Outcome>) -> Checked<Vec<Receipt>> {
        let rows = self.rows.list().ok_or(InvalidPolicy)?;
        let mut matching = rows
            .iter()
            .filter(|r| r.list().and_then(|r| r.first()).and_then(V::text) == Some(self.output));
        let row = matching.next().ok_or(InvalidPolicy)?;
        if matching.next().is_some() {
            return Err(InvalidPolicy);
        }
        let binding = seal(self.context, self.rows, self.output, self.evidence)?;
        let error = validate(row).err();
        let mut seen = std::collections::BTreeSet::new();
        locals
            .into_iter()
            .map(|v| {
                if !CR.contains(&v.check.as_str()) || !seen.insert(v.check.clone()) {
                    return Err(InvalidPolicy);
                }
                let (status, reason, scope) = match error {
                    None => (v.status, v.reason, v.scope),
                    Some(e @ (ReferenceInvalid | NoObservations)) => (
                        "Inconclusive".into(),
                        format!("{e:?}").into(),
                        "none".into(),
                    ),
                    Some(e) => (
                        "Fail".into(),
                        format!("Structural({e:?})").into(),
                        "structural".into(),
                    ),
                };
                Ok(Receipt {
                    key: self.key.clone(),
                    o: self.output.into(),
                    check: v.check,
                    status,
                    reason,
                    scope,
                    current: None,
                    witness_ref: v.witness,
                    record: None,
                    binding: Some(binding.clone()),
                })
            })
            .collect()
    }
}
