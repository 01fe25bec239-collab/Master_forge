//! Sole connection to the frozen evaluator. The production API never takes
//! a registry, a decoded candidate, a cached plan or a caller's verdict.
use forge_decision::{Checks, Document, Plan, Registry, gate};

fn discrete(
    spec: &Discrete,
    reference: &[u8],
    candidate: &[u8],
    records: &[&[u8]],
    key: &gate::Key,
    witness: &str,
) -> gate::Receipt {
    let check = Checks::parse(&[&spec.check]).expect("frozen discrete kind");
    let plan = Plan::new(check, records, Registry::Production);
    let r = Document::new(reference);
    let evaluated = plan
        .bind(&Document::new(&spec.declaration), &r)
        .evaluate(&Document::new(candidate));
    evaluated
        .receipts(key, &spec.name, |_| witness.into())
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
            &Discrete {
                name: "y".into(),
                check: "tokens".into(),
                declaration: b"x".to_vec(),
                accepted_scopes: vec!["exact".into()],
            },
            &[],
            b"bad",
            &[b""],
            &key,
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
    Some(exact_dyadic(d.mantissa(), d.exponent()))
}

fn exact_dyadic(mantissa: i128, e: i32) -> V {
    let V::Int(m) = V::Int(mantissa.into()) else {
        unreachable!()
    };
    let one = m.pow(0);
    V::Ratio(((m << e.max(0) as usize), one << (-e).max(0) as usize).into())
}

fn accuracy(norms: &c::Norms, metric: &str, target: f64, replayed: bool) -> Local {
    exact_accuracy(norms, metric, ratio(target), replayed)
}

fn rational(p: &str, q: &str) -> Option<V> {
    let (V::Int(p), V::Int(q)) = (V::Int(p.parse().ok()?), V::Int(q.parse().ok()?)) else {
        unreachable!()
    };
    if q <= 0.into() || p < 0.into() {
        return None;
    }
    Some(V::Ratio((p, q).into()))
}

fn exact_accuracy(norms: &c::Norms, metric: &str, exact: Option<V>, replayed: bool) -> Local {
    let tau = match &exact {
        Some(V::Ratio(q)) => Some(q),
        _ => None,
    };
    norms.accuracy(metric, tau, true, replayed)
}

/// Opaque evidence. Only the evaluator may supply status, scope and provenance.
///
/// ```compile_fail
/// fn replace_status(receipt: &mut mf_check::NumericReceipt) {
///     receipt.0.status = "Pass".into();
/// }
/// ```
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
    pub fn policy(self) -> (&'a str, u64) {
        let pi = &self.0.key.pi;
        (
            pi["id"].as_str().expect("frozen policy"),
            pi["version"].as_u64().expect("frozen version"),
        )
    }
    pub fn subject(self) -> &'a str {
        self.0.key.s.as_str().expect("bound subject")
    }
    pub fn workload(self) -> &'a str {
        self.0.key.w["id"].as_str().expect("bound workload")
    }
    pub fn calibrations(self) -> impl Iterator<Item = &'a str> {
        let records = &self.0.key.pi["oracles"][self.output()];
        records
            .as_array()
            .into_iter()
            .filter(move |_| self.check() == gate::CR[2])
            .flatten()
            .filter_map(|v| v.as_str())
    }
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

impl Requirements {
    /// Select the pathway's required (output, check) pairs before delivery.
    /// Preserve policy order, accepted scopes, commitments and all declared
    /// outputs. The fold still returns Unknown for missing output coverage.
    pub fn select(&self, required: &[(&str, &str)]) -> Result<Self, Diagnostic> {
        let mut pending = std::collections::BTreeSet::new();
        for &pair in required {
            if !pending.insert(pair) {
                return Err(refusal(16, "Request each output and check pair only once."));
            }
        }
        let items = self
            .items
            .iter()
            .filter(|q| pending.remove(&(q.o.as_str(), q.check.as_str())))
            .cloned()
            .collect();
        if !pending.is_empty() {
            return Err(refusal(
                17,
                "Select only checks declared for the named output.",
            ));
        }
        Ok(Self {
            items,
            outputs: self.outputs.clone(),
        })
    }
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
///
/// ```compile_fail
/// let forged = mf_check::Decision { status: "Pass", requirements: vec![] };
/// ```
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

mod api;
mod binding;
mod evaluate;
mod scope;
pub use api::*;
use mf_types::Diagnostic;
pub use scope::*;
use std::collections::BTreeMap;

/// Check every requested proposition on a whole, ordered group. The returned
/// requirements bind independently of which receipts are later delivered.
/// JOIN The trusted capture publisher supplies run identity, attestations and
/// current commitments. Admission and permission to use a result are external.
pub fn check(
    reference: &[Observation],
    candidate: &[Observation],
    policy: &Policy,
    work: &Workload,
    ctx: &Context,
) -> Result<Group, Diagnostic> {
    let run = &ctx.run;
    if run.workload != work.id
        || [
            &run.subject,
            &run.workload,
            &run.reference,
            &run.provenance,
            &run.evaluator,
            &run.input,
            &run.carry,
        ]
        .into_iter()
        .any(|x| x.is_empty())
    {
        return Err(refusal(
            7,
            "Supply a fully identified run for this workload.",
        ));
    }
    let mut members = vec![];
    let mut rows = vec![];
    for side in [reference, candidate] {
        if side.len() != policy.outputs.len() {
            return Err(refusal(
                8,
                "Provide the entire declared group on both sides.",
            ));
        }
        for (o, x) in policy.outputs.iter().zip(side) {
            if x.run != *run || x.output != o.name() {
                return Err(refusal(
                    9,
                    "Supply each observation from the same run in declared order.",
                ));
            }
        }
    }
    let mut evidence = BTreeMap::new();
    for e in &ctx.evidence {
        if e.run != *run
            || !policy.outputs.iter().any(|o| o.name() == e.output)
            || evidence.insert(e.output.as_str(), e).is_some()
        {
            return Err(refusal(
                10,
                "Supply at most one evidence record per declared output from this run.",
            ));
        }
    }
    let grouped = || policy.outputs.iter().zip(reference).zip(candidate);
    for ((o, r), y) in grouped() {
        if let Output::Continuous(spec) = o {
            members.push(spec.name.clone());
            rows.push(binding::row(spec, &r.data, &y.data));
        }
    }
    let (key, context) = binding::key(policy, work, run);
    let rows = V::List(rows);
    let V::List(all) = &rows else { unreachable!() };
    let mut next = all.iter();
    let mut required = Requirements {
        items: vec![],
        outputs: vec![],
    };
    let mut receipts = vec![];
    let mut warnings = vec![];
    for ((o, r), y) in grouped() {
        let name = o.name();
        let empty = Evidence::new(run.clone(), name);
        let e = evidence.get(name).copied().unwrap_or(&empty);
        match o {
            Output::Discrete(d) => {
                let (Data::Document(reference), Data::Document(candidate)) = (&r.data, &y.data)
                else {
                    return Err(refusal(
                        11,
                        "Supply discrete observations as independent wire documents.",
                    ));
                };
                let records: Vec<_> = e.records.iter().map(Vec::as_slice).collect();
                required.outputs.push((name.into(), "discrete".into()));
                required.items.push(gate::Request {
                    key: key.clone(),
                    o: name.into(),
                    check: d.check.clone(),
                    scopes: d.accepted_scopes.clone(),
                    group: vec![],
                    committed: None,
                });
                receipts.push(NumericReceipt(discrete(
                    d, reference, candidate, &records, &key, &run.input,
                )));
            }
            Output::Continuous(spec) => {
                let slots = binding::slots(spec, e);
                let invalid = |_| {
                    refusal(
                        12,
                        "The group could not be sealed. Check its typed evidence and output names.",
                    )
                };
                let committed = c::seal(&context, &rows, name, &slots).map_err(invalid)?;
                required.outputs.push((name.into(), "continuous".into()));
                for check in &spec.checks {
                    required.items.push(gate::Request {
                        key: key.clone(),
                        o: name.into(),
                        check: gate::CR[check.index()].into(),
                        scopes: check.scopes(),
                        group: members.clone(),
                        committed: Some(committed.clone()),
                    });
                }
                let cmp = evaluate::Comparison {
                    spec,
                    reference: &r.data,
                    candidate: &y.data,
                    evidence: e,
                    work,
                    run,
                };
                let (locals, warning) =
                    cmp.locals(next.next().expect("one row per continuous output"));
                if warning {
                    warnings.push(format!("{name} replay matches but the bound was exceeded. Review the bound, hypotheses and replay identity."));
                }
                let obs = c::Observation {
                    context: &context,
                    rows: &rows,
                    output: name,
                    evidence: &slots,
                    key: key.clone(),
                };
                receipts.extend(
                    obs.emit(locals)
                        .map_err(invalid)?
                        .into_iter()
                        .map(NumericReceipt),
                );
            }
        }
    }
    Ok(Group {
        receipts,
        required,
        warnings,
    })
}
