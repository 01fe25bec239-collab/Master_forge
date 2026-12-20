//! Trusted Stage-2 keys. Keep raw, typed members separate from their bounded labels.
use super::{C, Evaluation, S};
use num_bigint::BigInt;
use serde::Deserialize;
use serde_json::Value as J;
use std::collections::BTreeSet;

pub const CR: [&str; 4] = [
    "ScheduleConformance",
    "WithinCertifiedBound",
    "EmpiricalScreen",
    "AccuracyTarget",
];
pub const DEPS: [&[usize]; 4] = [&[0, 1], &[1], &[2], &[3]];
const MISS: &str = "MissingRequiredEvidence";
const TORN: &str = "ConflictingReceipts";
pub type Binding = (String, Vec<String>);
pub type Snapshot = (String, Vec<(String, String)>);
pub type Vote = (&'static str, String);
#[derive(Debug, Deserialize, PartialEq, Clone)]
pub struct Key {
    pub pi: J,
    pub s: J,
    pub w: J,
}
#[derive(Debug, Deserialize, Clone)]
pub struct Request {
    #[serde(flatten)]
    pub key: Key,
    pub o: String,
    #[serde(rename = "P")]
    pub check: String,
    #[serde(rename = "A")]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub group: Vec<String>,
    pub committed: Option<Binding>,
}
#[derive(Debug, Deserialize, Clone)]
pub struct Receipt {
    #[serde(flatten)]
    pub key: Key,
    pub o: String,
    #[serde(rename = "P")]
    pub check: String,
    pub current: Option<bool>,
    #[serde(default)]
    pub status: J,
    pub reason: J,
    pub scope: String,
    #[serde(default)]
    pub witness_ref: J,
    pub record: Option<Snapshot>,
    pub binding: Option<Binding>,
}
#[derive(Debug)]
pub struct Decision<'a> {
    pub vote: Vote,
    pub members: Vec<&'a Receipt>,
}
fn bare<'a>(why: &str) -> Decision<'a> {
    Decision {
        vote: ("Unknown", why.into()),
        members: vec![],
    }
}
pub fn label(value: &J) -> String {
    match value {
        J::String(s) => {
            let n = s.chars().count();
            if n <= 1024 {
                s.clone()
            } else {
                format!("<text:{n} chars>")
            }
        }
        J::Null => "<null>".into(),
        J::Bool(b) => format!("<bool:{b}>"),
        J::Number(n) if !n.is_f64() => format!("<int:{n}>"),
        J::Object(m) if m.contains_key("int") => {
            let digits = m["int"].as_str().unwrap_or("");
            if digits.len() <= 35
                && let Some(v) = BigInt::parse_bytes(digits.as_bytes(), 16)
                && v.to_string().len() <= 40
            {
                return format!("<int:{v}>");
            }
            "<int:large>".into()
        }
        J::Object(m) if m.contains_key("float") => format!(
            "<float:{}>",
            m["float"]
                .as_str()
                .unwrap_or("?")
                .chars()
                .take(64)
                .collect::<String>()
        ),
        J::Number(n) => format!("<float:{n}>"),
        _ => format!(
            "<{}>",
            value
                .get("type")
                .and_then(J::as_str)
                .unwrap_or("list")
                .chars()
                .take(64)
                .collect::<String>()
        ),
    }
}
fn labels(rs: &[&Receipt]) -> String {
    let all: BTreeSet<_> = rs.iter().map(|r| label(&r.reason)).collect();
    let n = all.len();
    let mut parts: Vec<_> = all.into_iter().take(32).collect();
    if n > 32 {
        parts.push(format!("<+{} more>", n - 32))
    }
    parts.join(", ")
}
fn mapped(p: &str, s: &str) -> &'static str {
    match (p, s) {
        (S, "Pass") => "Unknown",
        (_, "Pass" | "Proven" | "EmpiricallyValidated") => "Pass",
        (_, "Fail" | "Disproven") => "Fail",
        _ => "Unknown",
    }
}
fn fold<'a>(states: impl Iterator<Item = &'a str>) -> &'static str {
    let mut out = "Pass";
    for s in states {
        if s == "Fail" {
            return "Fail";
        }
        if s != "Pass" {
            out = "Unknown"
        }
    }
    out
}
fn valid(b: &Binding) -> bool {
    b.1.len() == 4
        && std::iter::once(&b.0)
            .chain(&b.1)
            .all(|s| s.len() == 64 && s.as_bytes().iter().all(u8::is_ascii_hexdigit))
}
fn selected(r: &Receipt, q: &Request) -> bool {
    r.current != Some(false) && r.key == q.key && r.o == q.o
}
fn continuous<'a>(q: &Request, qs: &[Request], rs: &[&'a Receipt]) -> Result<bool, Decision<'a>> {
    let Some((root, slots)) = q.committed.as_ref().filter(|b| valid(b)) else {
        return Err(bare(MISS));
    };
    if !q.group.contains(&q.o) {
        return Err(bare(MISS));
    }
    for o in &q.group {
        let mut coverage = false;
        for other in qs.iter().filter(|t| t.o == *o && t.key == q.key) {
            coverage = true;
            let Some(b) = other.committed.as_ref().filter(|b| valid(b)) else {
                return Err(bare(MISS));
            };
            if q.group != other.group || b.0 != *root {
                return Err(bare(TORN));
            }
        }
        if !coverage {
            return Err(bare(MISS));
        }
    }
    let mut disputed = false;
    for r in rs
        .iter()
        .filter(|r| r.current != Some(false) && r.key == q.key && q.group.contains(&r.o))
    {
        let Some(b) = r.binding.as_ref().filter(|b| valid(b)) else {
            return Err(bare(MISS));
        };
        if b.0 != *root {
            return Err(bare(TORN));
        }
        if r.o == q.o
            && let Some(i) = CR.iter().position(|&p| p == q.check)
        {
            disputed |= DEPS[i].iter().any(|&j| slots[j] != b.1[j]);
        }
    }
    Ok(disputed)
}
fn decide<'a>(q: &Request, qs: &[Request], rs: &[&'a Receipt], cont: bool) -> Decision<'a> {
    let same: Vec<_> = rs.iter().copied().filter(|r| selected(r, q)).collect();
    let mut disputed = BTreeSet::new();
    let mut slot = false;
    if cont {
        slot = match continuous(q, qs, rs) {
            Ok(v) => v,
            Err(e) => return e,
        };
    } else {
        let mut root = None;
        let mut known = Vec::<(&str, &str)>::new();
        for r in &same {
            let Some((hash, own)) = &r.record else {
                return bare(MISS);
            };
            if root.replace(hash).is_some_and(|x| x != hash) {
                return bare(TORN);
            }
            for (check, h) in own {
                if known.iter().any(|&(p, v)| p == check && v != h) {
                    disputed.insert(check.as_str());
                }
                known.push((check, h));
            }
        }
        if disputed.contains(q.check.as_str()) {
            return bare(TORN);
        }
    }
    let mut disputed_failure = false;
    let mut hard = Vec::new();
    for &r in &same {
        if r.scope == "structural" && r.status == "Fail" {
            if disputed.contains(r.check.as_str()) {
                disputed_failure = true;
                continue;
            }
            hard.push(r);
        }
    }
    if let Some(first) = hard.first() {
        return Decision {
            vote: ("Fail", label(&first.reason)),
            members: hard,
        };
    }
    if slot || disputed_failure {
        return bare(TORN);
    }
    let matching: Vec<_> = same.into_iter().filter(|r| r.check == q.check).collect();
    if matching.is_empty() {
        return bare(MISS);
    }
    let full: Vec<_> = matching
        .iter()
        .copied()
        .filter(|r| q.scopes.contains(&r.scope))
        .collect();
    if full.is_empty() {
        let why = if q.check == S && matching.iter().any(|r| r.status == "Pass") {
            "NotRejected".into()
        } else {
            format!("ScopeInsufficient({})", labels(&matching))
        };
        return Decision {
            vote: ("Unknown", why),
            members: matching,
        };
    }
    let map = |r: &Receipt| mapped(&q.check, r.status.as_str().unwrap_or(""));
    let status = map(full[0]);
    let vote = if full.iter().all(|r| map(r) == status) {
        (status, labels(&full))
    } else {
        ("Unknown", TORN.into())
    };
    Decision {
        vote,
        members: full,
    }
}
pub fn consume<'a>(
    rs: &[&'a Receipt],
    qs: &[Request],
    outputs: &[(String, String)],
) -> (&'static str, Vec<Decision<'a>>) {
    let invalid = qs.is_empty()
        || qs
            .iter()
            .any(|q| outputs.iter().filter(|(o, _)| o == &q.o).count() != 1)
        || outputs.iter().any(|(o, k)| {
            !qs.iter().any(|q| {
                &q.o == o
                    && match k.as_str() {
                        "continuous" => CR.contains(&q.check.as_str()),
                        "sampled" => q.check == C,
                        "discrete" => matches!(q.check.as_str(), "tokens" | "argmax" | "topk"),
                        _ => false,
                    }
            })
        });
    if invalid {
        return ("Unknown", vec![bare("no calibrated policy for scope")]);
    }
    let results: Vec<_> = qs
        .iter()
        .map(|q| {
            decide(
                q,
                qs,
                rs,
                outputs.iter().any(|(o, k)| o == &q.o && k == "continuous"),
            )
        })
        .collect();
    (fold(results.iter().map(|d| d.vote.0)), results)
}
impl Evaluation<'_> {
    /// The caller binds the Stage-2 key and resolves witness references in check order.
    pub fn receipts(&self, key: &Key, output: &str, witness: impl Fn(&str) -> J) -> Vec<Receipt> {
        let shared = hex::encode(self.shared);
        let own: Vec<_> = self
            .own
            .iter()
            .map(|(p, h)| (p.to_string(), h.clone()))
            .collect();
        self.own
            .iter()
            .zip(&self.outcomes)
            .map(|((p, _), local)| Receipt {
                key: key.clone(),
                o: output.into(),
                check: p.to_string(),
                current: None,
                status: local.status.into(),
                reason: local.reason.clone().into(),
                scope: local.scope.into(),
                witness_ref: if local.status == "Fail" {
                    witness(p)
                } else {
                    J::Null
                },
                record: Some((shared.clone(), own.clone())),
                binding: None,
            })
            .collect()
    }
}
