#![forbid(unsafe_code)]
//! §54.5 evaluator. Public discrete inputs are independent canonical documents.
mod sampled;
mod select;
pub mod wire;
use num_bigint::BigInt as Z;
use num_rational::BigRational as Q;
use num_traits::{Signed, Zero};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::OnceLock};
use wire::{Map, Tensor, Value as V, atom, decode, header, integer};

pub const C: &str = "coupled-replay";
pub const S: &str = "rejection-screen";
const SOURCE: &str = "allowance_source";
const RNG: &str = "threefry2x32@1";
const SAMPLER: &str = "air.categorical_inverse_cdf@1";
const SHARED: &[&str] = &["ref_probs", "ref_replay"];
const DECL: &[&str] = &["dtype", "shape", "domain"];
const REPLAY: &[&str] = &["key", "path", "rng", "sampler", "backend"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checks {
    Tokens,
    Argmax,
    TopK,
    Coupled,
    Screen,
    Both,
}
impl Checks {
    pub fn names(self) -> &'static [&'static str] {
        match self {
            Self::Tokens => &["tokens"],
            Self::Argmax => &["argmax"],
            Self::TopK => &["topk"],
            Self::Coupled => &[C],
            Self::Screen => &[S],
            Self::Both => &[C, S],
        }
    }
    pub fn parse(names: &[&str]) -> Option<Self> {
        [
            Self::Tokens,
            Self::Argmax,
            Self::TopK,
            Self::Coupled,
            Self::Screen,
            Self::Both,
        ]
        .into_iter()
        .find(|c| c.names() == names || (*c == Self::Both && names == [S, C]))
    }
}
fn fields(p: &str) -> &'static [&'static str] {
    match p {
        "tokens" => &["input_tol", "margin"],
        "argmax" => &[SOURCE, "allow", "ref_logits"],
        "topk" => &["k", "ordered", SOURCE, "allow", "ref_logits"],
        C => &[SOURCE, "cdf_allow", "replay"],
        S => &["alpha", "prob_allow", "counts_of", "counts"],
        _ => &[],
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registry {
    Production,
    Research23,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    pub status: &'static str,
    pub reason: String,
    pub scope: &'static str,
    pub branch: &'static str,
}
type Verdict<T> = Result<T, Local>;
fn local(
    status: &'static str,
    reason: impl Into<String>,
    scope: &'static str,
    branch: &'static str,
) -> Local {
    Local {
        status,
        reason: reason.into(),
        scope,
        branch,
    }
}
fn inc(reason: impl Into<String>, branch: &'static str) -> Local {
    local("Inconclusive", reason, "none", branch)
}
fn invalid(name: &str) -> Local {
    inc(format!("InvalidPolicy({name})"), "q")
}
fn missing(name: &str) -> Local {
    inc(format!("MissingRequiredEvidence({name})"), "q")
}
fn bad_ref(branch: &'static str) -> Local {
    inc("ReferenceInvalid", branch)
}
fn structure(kind: &str, branch: &'static str) -> Local {
    local("Fail", format!("Structural({kind})"), "structural", branch)
}
fn pass(scope: &'static str, branch: &'static str) -> Local {
    local("Pass", scope, scope, branch)
}
fn change(ok: bool, certified: bool, branch: &'static str) -> Local {
    let scope = if certified {
        "certified-uncertainty"
    } else {
        "empirical-uncertainty"
    };
    match (ok, certified) {
        (false, _) => local("Fail", "Discrete", scope, branch),
        (true, true) => pass(scope, branch),
        _ => local("Inconclusive", "DecisionWithinUncertainty", scope, branch),
    }
}

fn registered(m: &Map, mode: Registry) -> bool {
    mode == Registry::Research23
        && m.get("rng").and_then(V::text) == Some(RNG)
        && m.get("sampler").and_then(V::text) == Some(SAMPLER)
}
fn read(name: &str, v: V, mode: Registry) -> V {
    match name {
        "allow" | "input_tol" | "cdf_allow" | "alpha" | "prob_allow" => match v {
            V::Int(n) => V::Ratio(Q::from_integer(n)),
            V::Tensor(ref t) if t.shape.is_empty() && t.dtype != "bool" => {
                t.numbers().and_then(|mut a| a.pop()).map_or(V::X, V::Ratio)
            }
            _ => v,
        },
        "ref_replay" | "replay" => {
            if let V::Map(mut m) = v {
                m.retain(|k, v| *v != V::Null || !REPLAY.contains(&k.as_str()));
                if registered(&m, mode) && m.get("backend").and_then(V::text).is_some() {
                    m.remove("backend");
                }
                if let Some(t) = m.get("key").and_then(V::tensor)
                    && t.dtype == "uint32"
                    && t.shape.len() == 1
                    && let Some(words) = t.ints()
                {
                    m.insert(
                        "key".into(),
                        V::List(words.into_iter().map(V::Int).collect()),
                    );
                }
                V::Map(m)
            } else {
                v
            }
        }
        _ => v,
    }
}
fn copies(mut values: Vec<V>) -> V {
    if values.len() > 1 {
        values.sort_by_cached_key(V::encode);
        values.dedup();
    }
    V::List(values)
}

/// Decoded once, with no access to a supplying host object.
pub struct Document(V);
impl Document {
    pub fn new(raw: &[u8]) -> Self {
        Self(decode(raw).unwrap_or(V::X))
    }
}
pub struct Plan {
    checks: Checks,
    mode: Registry,
    values: Map,
    table: OnceLock<Option<sampled::Table>>,
    scores: OnceLock<Option<Vec<Q>>>,
    radii: OnceLock<Option<Vec<Q>>>,
    order: OnceLock<Vec<usize>>,
    names: Option<Local>,
    shared: Map,
    own: Vec<(&'static str, String)>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation<'a> {
    pub shared: [u8; 32],
    pub own: &'a [(&'static str, String)],
    pub outcomes: Vec<Local>,
}
impl Plan {
    pub fn new(checks: Checks, records: &[&[u8]], mode: Registry) -> Self {
        let mut all = BTreeMap::<String, Vec<V>>::new();
        let mut extras = BTreeMap::<String, Vec<V>>::new();
        let mut bad = vec![];
        let sampled = matches!(checks, Checks::Coupled | Checks::Screen | Checks::Both);
        let common = if sampled { SHARED } else { &[] };
        for r in records {
            match decode(r).unwrap_or(V::X) {
                V::Map(m) => {
                    for (k, v) in m {
                        if common.contains(&k.as_str())
                            || checks
                                .names()
                                .iter()
                                .any(|p| fields(p).contains(&k.as_str()))
                        {
                            if v != V::Null {
                                let w = read(&k, v, mode);
                                all.entry(k).or_default().push(w)
                            }
                        } else {
                            extras.entry(k).or_default().push(v)
                        }
                    }
                }
                x => bad.push(x),
            }
        }
        let names = if !bad.is_empty() {
            Some(invalid("record"))
        } else {
            extras.keys().next().map(|k| invalid(k))
        };
        let mut shared = Map::from([
            (
                "unlisted".into(),
                V::Map(extras.into_iter().map(|(k, v)| (k, copies(v))).collect()),
            ),
            ("not_a_map".into(), copies(bad)),
        ]);
        let mut values = Map::new();
        let mut collect = |m: &mut Map, keys: &[&str]| {
            for &name in keys {
                let mut group = all.remove(name).unwrap_or_default();
                if group.is_empty() {
                    match name {
                        SOURCE => group.push(V::Text("empirical".into())),
                        "ordered" => group.push(V::Bool(false)),
                        "prob_allow" => group.push(V::Ratio(Q::zero())),
                        _ => (),
                    }
                }
                let v = copies(group);
                if let V::List(a) = &v
                    && !a.is_empty()
                {
                    values.insert(name.into(), if a.len() == 1 { a[0].clone() } else { V::X });
                }
                m.insert(name.into(), v);
            }
        };
        collect(&mut shared, common);
        let mut own = vec![];
        for &p in checks.names() {
            let mut m = Map::from([("check".into(), V::Text(p.into()))]);
            collect(&mut m, fields(p));
            own.push((p, hex::encode(Sha256::digest(V::Map(m).encode()))))
        }
        Self {
            checks,
            mode,
            values,
            names,
            shared,
            own,
            table: OnceLock::new(),
            scores: OnceLock::new(),
            radii: OnceLock::new(),
            order: OnceLock::new(),
        }
    }
    pub fn checks(&self) -> Checks {
        self.checks
    }
    pub fn bind<'a>(&'a self, declaration: &Document, reference: &'a Document) -> Bound<'a> {
        let mut d = declaration.0.clone();
        if let V::Map(m) = &mut d {
            m.retain(|k, v| *v != V::Null || !DECL.contains(&k.as_str()))
        }
        let mut suffix = vec![];
        let mut common = self.shared.clone();
        common.insert("declaration".into(), d.clone());
        common.insert("reference".into(), reference.0.clone());
        for (k, v) in common {
            atom(&mut suffix, b's', k.as_bytes());
            v.write(&mut suffix)
        }
        let decl = Declaration::parse(&d).and_then(|d| match &self.names {
            Some(err) => Err(err.clone()),
            None => Ok(d),
        });
        Bound {
            plan: self,
            decl,
            reference: &reference.0,
            suffix,
        }
    }
    fn value(&self, k: &str) -> Verdict<&V> {
        self.values.get(k).ok_or_else(|| invalid(k))
    }
    fn scalar(&self, k: &str) -> Verdict<&Q> {
        match self.value(k)? {
            V::Ratio(q) if !q.is_negative() => Ok(q),
            _ => Err(invalid(k)),
        }
    }
    fn certified(&self) -> Verdict<bool> {
        match self.value(SOURCE)?.text() {
            Some("certified") => Ok(true),
            Some("empirical") => Ok(false),
            _ => Err(invalid(SOURCE)),
        }
    }
    fn evidence(&self, k: &str) -> Verdict<&Tensor> {
        self.values
            .get(k)
            .ok_or_else(|| missing(k))?
            .tensor()
            .ok_or_else(|| invalid(k))
    }
}
struct Declaration {
    dtype: String,
    shape: Vec<Z>,
    domain: Option<Z>,
}
impl Declaration {
    fn parse(d: &V) -> Verdict<Self> {
        let err = |k: &str| inc(format!("InvalidPolicy({k})"), "d");
        let m = d.map().ok_or_else(|| err("declaration"))?;
        if let Some(k) = m.keys().find(|k| !DECL.contains(&k.as_str())) {
            return Err(err(k));
        }
        let dtype = m
            .get("dtype")
            .and_then(V::text)
            .filter(|s| integer(s))
            .ok_or_else(|| err("dtype"))?
            .to_owned();
        let shape = m
            .get("shape")
            .and_then(V::list)
            .and_then(|a| {
                a.iter()
                    .map(|v| v.int().filter(|n| !n.is_negative()).cloned())
                    .collect::<Option<Vec<_>>>()
            })
            .ok_or_else(|| err("shape"))?;
        let domain = m
            .get("domain")
            .map(|v| {
                v.int()
                    .filter(|n| n.is_positive())
                    .cloned()
                    .ok_or_else(|| err("domain"))
            })
            .transpose()?;
        Ok(Self {
            dtype,
            shape,
            domain,
        })
    }
    fn ids(&self, v: &V) -> Option<Vec<Z>> {
        v.tensor()
            .filter(|t| t.dtype == self.dtype && t.shape == self.shape)?
            .ints()
    }
    fn reference(&self, v: &V) -> Verdict<Vec<Z>> {
        self.ids(v).ok_or_else(|| bad_ref("r0"))
    }
    fn candidate(&self, v: &V, screen: bool) -> Verdict<Vec<Z>> {
        let y = self
            .ids(v)
            .ok_or_else(|| structure("DTypeShapeMismatch", "n"))?;
        if !screen && y.is_empty() {
            return Err(inc("NoObservations", "e0"));
        }
        Ok(y)
    }
}
pub struct Bound<'a> {
    plan: &'a Plan,
    decl: Verdict<Declaration>,
    reference: &'a V,
    suffix: Vec<u8>,
}
impl<'a> Bound<'a> {
    pub fn evaluate(&self, candidate: &Document) -> Evaluation<'a> {
        let y = &candidate.0;
        let bytes = y.encode();
        let mut h = Sha256::new();
        h.update(header(b'm', 18 + bytes.len() + self.suffix.len()));
        h.update(header(b's', 9));
        h.update(b"candidate");
        h.update(bytes);
        h.update(&self.suffix);
        let p = self.plan;
        let outcomes = match &self.decl {
            Err(e) => vec![e.clone(); p.checks.names().len()],
            Ok(d) => match p.checks {
                Checks::Tokens => vec![p.tokens(d, self.reference, y).unwrap_or_else(|e| e)],
                Checks::Argmax | Checks::TopK => {
                    vec![p.select(d, self.reference, y).unwrap_or_else(|e| e)]
                }
                _ => p.sample(d, self.reference, y),
            },
        };
        Evaluation {
            shared: h.finalize().into(),
            own: &p.own,
            outcomes,
        }
    }
}
pub use sampled::admissible;
pub use select::feasible;
pub mod continuous;
pub mod gate;
pub use sampled::cut_index;
pub use select::first_k;
pub mod policy;

#[cfg(test)]
mod tests {
    use super::*;
    use num_traits::One;
    fn tensor(dtype: &str, shape: &[usize], bytes: &[u8]) -> V {
        let mut data = Vec::new();
        wire::wrap(&mut data, b't', |o| {
            atom(o, b's', dtype.as_bytes());
            V::List(shape.iter().map(|&n| V::Int(n.into())).collect()).write(o);
            atom(o, b'y', bytes);
        });
        decode(&data).unwrap()
    }
    #[test]
    fn p1_subnormals_and_tie_endpoints() {
        assert_eq!(
            wire::float(1, (11, 52)),
            Some(Q::new(Z::one(), Z::one() << 1074))
        );
        let x = Q::from_integer(Z::one() << 53);
        let xs = [x.clone(), &x + Z::one()];
        let a = [Q::new(1.into(), 2.into()), Q::new(1.into(), 2.into())];
        assert!(feasible(&[0], &xs, &a, true));
        assert!(!feasible(&[1], &[xs[1].clone(), x], &a, true));
    }
    #[test]
    fn p2_document_limits_and_precedence() {
        let mut nested = V::Null;
        for _ in 0..4 {
            nested = V::List(vec![nested]);
        }
        assert_eq!(decode(&nested.encode()), Ok(nested.clone()));
        assert_eq!(
            decode(&V::List(vec![nested]).encode()),
            Err(wire::WireError::Depth)
        );
        let mut bad = vec![];
        atom(&mut bad, b'i', &[0, 1]);
        assert_eq!(decode(&bad), Err(wire::WireError::Canonical));
        let mut trailing = V::Int(1.into()).encode();
        trailing.push(0);
        assert!(decode(&trailing).is_err());
        assert_eq!(wire::elements(&[Z::one() << 8192, Z::zero()]), 0);
        let d = Document::new(&bad);
        let plan = Plan::new(Checks::Both, &[&bad], Registry::Production);
        let eval = plan.bind(&d, &d).evaluate(&d);
        assert_eq!(
            eval.outcomes,
            vec![inc("InvalidPolicy(declaration)", "d"); 2]
        );
    }
    #[test]
    fn p2_canonical_ratios_words_and_outer_entries() {
        let mut bad = vec![];
        wire::wrap(&mut bad, b'q', |b| {
            for k in [2, 4] {
                V::Int(k.into()).write(b)
            }
        });
        assert_eq!(decode(&bad), Err(wire::WireError::Canonical));
        for bits in [0x8000u16, 0x7e01, 0xfe00] {
            let mut bad = vec![];
            wire::wrap(&mut bad, b't', |b| {
                atom(b, b's', b"float16");
                atom(b, b'l', &[]);
                atom(b, b'y', &bits.to_le_bytes());
            });
            assert_eq!(decode(&bad), Err(wire::WireError::Canonical));
        }
        let mut m = vec![];
        wire::wrap(&mut m, b'm', |out| {
            atom(out, b's', b"a");
            wire::wrap(out, b'l', |b| {
                for _ in 1..wire::LIMIT {
                    atom(b, b'n', &[])
                }
            });
            atom(out, b's', b"b");
            atom(out, b'n', &[]);
        });
        assert!(decode(&m).is_ok());
        let mut over = vec![];
        wire::wrap(&mut over, b'l', |b| {
            for _ in 0..wire::LIMIT {
                atom(b, b'n', &[])
            }
        });
        assert_eq!(decode(&over), Err(wire::WireError::Budget));
    }
    #[test]
    fn p2_oversized_tensor_preserves_identity_without_expansion() {
        let n = wire::LIMIT + 1;
        let t = tensor("uint8", &[n], &vec![1; n]);
        assert!(t.tensor().unwrap().ints().is_none());
        let plan = Plan::new(Checks::Tokens, &[], Registry::Production);
        let d = Document(V::Map(Map::from([
            ("dtype".into(), V::Text("uint8".into())),
            ("shape".into(), V::List(vec![V::Int(n.into())])),
        ])));
        let r = Document(t);
        let bound = plan.bind(&d, &r);
        let a = bound.evaluate(&r);
        let b = bound.evaluate(&Document(V::X));
        assert_eq!(a.outcomes, vec![bad_ref("r0")]);
        assert_ne!(a.shared, b.shared);
    }
    #[test]
    fn p3_production_has_no_standin() {
        let replay = V::Map(Map::from([
            ("rng".into(), V::Text(RNG.into())),
            ("sampler".into(), V::Text(SAMPLER.into())),
            (
                "key".into(),
                V::List(vec![V::Int(0.into()), V::Int(42.into())]),
            ),
            ("path".into(), V::List(vec![])),
        ]));
        let record = V::Map(Map::from([
            ("ref_replay".into(), replay.clone()),
            ("replay".into(), replay),
            (
                "ref_probs".into(),
                tensor("float32", &[1], &1f32.to_le_bytes()),
            ),
            ("cdf_allow".into(), V::Int(0.into())),
        ]))
        .encode();
        let d = Document(V::Map(Map::from([
            ("dtype".into(), V::Text("uint8".into())),
            ("shape".into(), V::List(vec![])),
        ])));
        let r = Document(tensor("uint8", &[], &[0]));
        for (reg, step) in [(Registry::Production, "c1"), (Registry::Research23, "c3")] {
            let plan = Plan::new(Checks::Coupled, &[&record], reg);
            assert_eq!(plan.bind(&d, &r).evaluate(&r).outcomes[0].branch, step);
        }
    }
    #[test]
    fn p4_unsigned_totals_and_own_histogram() {
        let d = Document(V::Map(Map::from([
            ("dtype".into(), V::Text("int8".into())),
            ("shape".into(), V::List(vec![])),
        ])));
        let r = Document(tensor("int8", &[], &[0]));
        let invalid = Document(tensor("int8", &[], &[255]));
        let mut fields = Map::from([
            (
                "ref_probs".into(),
                tensor("float32", &[2], &0.5f32.to_le_bytes().repeat(2)),
            ),
            ("alpha".into(), V::Ratio(Q::new(1.into(), 20.into()))),
            (
                "counts".into(),
                tensor(
                    "uint64",
                    &[2],
                    &[u64::MAX.to_le_bytes(), 1u64.to_le_bytes()].concat(),
                ),
            ),
        ]);
        for (kind, y, branch) in [
            ("output", &invalid, "w1"),
            ("separate", &invalid, "s2"),
            ("separate", &r, "w5"),
        ] {
            fields.insert("counts_of".into(), V::Text(kind.into()));
            let plan = Plan::new(
                Checks::Screen,
                &[&V::Map(fields.clone()).encode()],
                Registry::Production,
            );
            assert_eq!(plan.bind(&d, &r).evaluate(y).outcomes[0].branch, branch);
        }
    }
}
