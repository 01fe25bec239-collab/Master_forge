//! Sole connection to the frozen evaluator. The production API never takes
//! a registry, a decoded candidate, a cached plan or a caller's verdict.
use forge_decision::{Checks, Document, Plan, Registry, gate};

pub(super) fn discrete(
    check: Checks,
    declaration: &[u8],
    reference: &[u8],
    candidate: &[u8],
    records: &[&[u8]],
    key: &gate::Key,
    output: &str,
    witness: &str,
) -> gate::Receipt {
    let plan = Plan::new(check, records, Registry::Production);
    let r = Document::new(reference);
    let evaluated = plan
        .bind(&Document::new(declaration), &r)
        .evaluate(&Document::new(candidate));
    evaluated
        .receipts(key, output, |_| witness.into())
        .pop()
        .expect("one discrete check")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_bytes_keep_the_original_precedence() {
        let key = gate::Key {
            pi: "v1".into(),
            s: "m".into(),
            w: "w".into(),
        };
        let r = discrete(
            Checks::Tokens,
            b"x",
            &[],
            b"bad",
            &[b""],
            &key,
            "y",
            "input",
        );
        assert_eq!(r.status, "Inconclusive");
        assert_eq!(r.reason, "InvalidPolicy(declaration)");
        assert_eq!(r.scope, "none");
        assert_eq!(r.record.unwrap().1.len(), 1);
    }
}

#[cfg(test)]
mod comparisons;

use forge_decision::{Local, continuous as c, wire::Value as V};
use mf_types::Dyadic;

// Lift exactly once from stored bits. Keep numerator and denominator unbounded
// even at the binary64 subnormal endpoint.
fn ratio(number: f64) -> Option<V> {
    let d = Dyadic::from_f64(number).ok()?;
    let V::Int(m) = V::Int(d.mantissa().into()) else {
        unreachable!()
    };
    let one = m.pow(0);
    let e = d.exponent();
    Some(V::Ratio(
        ((m << e.max(0) as usize), one << (-e).max(0) as usize).into(),
    ))
}

fn accuracy(norms: &c::Norms, metric: &str, target: f64, replayed: bool) -> Local {
    let exact = ratio(target);
    let tau = match &exact {
        Some(V::Ratio(q)) => Some(q),
        _ => None,
    };
    norms.accuracy(metric, tau, true, replayed)
}

/// Opaque evidence. Only the evaluator may supply status, scope and provenance.
#[derive(Clone, Debug)]
pub struct NumericReceipt(gate::Receipt);

impl NumericReceipt {
    pub fn view(&self) -> ReceiptView<'_> {
        ReceiptView(&self.0)
    }
}

/// Read-only access to an original member, including its full snapshot.
#[derive(Clone, Copy, Debug)]
pub struct ReceiptView<'a>(&'a gate::Receipt);

impl<'a> ReceiptView<'a> {
    pub fn output(self) -> &'a str {
        &self.0.o
    }
    pub fn check(self) -> &'a str {
        &self.0.check
    }
    pub fn status(self) -> &'a str {
        self.0.status.as_str().expect("checker status")
    }
    pub fn reason(self) -> &'a str {
        self.0.reason.as_str().expect("checker reason")
    }
    pub fn scope(self) -> &'a str {
        &self.0.scope
    }
    pub fn witness(self) -> Option<&'a str> {
        self.0.witness_ref.as_str()
    }
    pub fn continuous_binding(self) -> Option<(&'a str, &'a [String])> {
        self.0
            .binding
            .as_ref()
            .map(|(root, slots)| (root.as_str(), slots.as_slice()))
    }
    pub fn discrete_snapshot(self) -> Option<(&'a str, &'a [(String, String)])> {
        self.0
            .record
            .as_ref()
            .map(|(shared, own)| (shared.as_str(), own.as_slice()))
    }
}

/// Requirement keys and commitments captured before any receipt is delivered.
#[derive(Clone, Debug)]
pub struct Requirements {
    items: Vec<gate::Request>,
    outputs: Vec<(String, String)>,
}

/// Individual requirement result, in policy order. Members retain duplicates.
#[derive(Debug)]
pub struct RequirementDecision<'a>(gate::Decision<'a>);
impl<'a> RequirementDecision<'a> {
    pub fn status(&self) -> &'static str {
        self.0.vote.0
    }
    pub fn reason(&self) -> &str {
        &self.0.vote.1
    }
    pub fn members(&self) -> impl Iterator<Item = ReceiptView<'a>> + '_ {
        self.0.members.iter().copied().map(ReceiptView)
    }
}

/// The numerical fold alone. This conveys no authority to use an engine.
#[derive(Debug)]
pub struct Decision<'a> {
    status: &'static str,
    requirements: Vec<RequirementDecision<'a>>,
}

impl<'a> Decision<'a> {
    pub fn status(&self) -> &'static str {
        self.status
    }
    pub fn requirements(&self) -> &[RequirementDecision<'a>] {
        &self.requirements
    }
}

pub fn consume<'a>(receipts: &'a [NumericReceipt], required: &Requirements) -> Decision<'a> {
    let delivered: Vec<_> = receipts.iter().map(|r| &r.0).collect();
    let (status, items) = gate::consume(&delivered, &required.items, &required.outputs);
    Decision {
        status,
        requirements: items.into_iter().map(RequirementDecision).collect(),
    }
}
