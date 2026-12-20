//! Sole connection to the frozen evaluator. The production API never takes
//! a registry, a decoded candidate, a cached plan or a caller's verdict.
use forge_decision::{Checks, Document, Plan, Registry, gate};

fn discrete(
    spec: &Discrete,
    reference: &[u8],
    candidate: &[u8],
    records: &[&[u8]],
    key: &gate::Key,
) -> (gate::Receipt, Option<usize>) {
    let check = Checks::parse(&[&spec.check]).expect("frozen discrete kind");
    let plan = Plan::new(check, records, Registry::Production);
    let r = Document::new(reference);
    let bound = plan.bind(&Document::new(&spec.declaration), &r);
    let y = Document::new(candidate);
    let evaluated = bound.evaluate(&y);
    let mut receipt = evaluated
        .receipts(key, &spec.name, |_| Default::default())
        .pop()
        .expect("one discrete check");
    let mut index = None;
    if receipt.status == "Fail" {
        // Replay the native comparison on its own bound documents. Both
        // halves of the snapshot identify the evidence behind the failure.
        assert_eq!(evaluated, bound.evaluate(&y));
        index = position::discrete(
            spec,
            reference,
            candidate,
            records,
            &bound,
            &evaluated.outcomes[0].reason,
        );
        let (shared, own) = receipt.record.as_ref().expect("discrete snapshot");
        receipt.witness_ref = format!("{}:{}:{}", receipt.o, shared, own[0].1).into();
    }
    (receipt, index)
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
        let (r, index) = discrete(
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
        );
        assert_eq!(index, None);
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
pub struct NumericReceipt(gate::Receipt, Details);

#[derive(Clone, Debug, Default)]
struct Details {
    evidence: Dispositions,
    witness: Option<std::sync::Arc<WitnessRecord>>,
    warning: Option<String>,
}

impl NumericReceipt {
    pub fn view(&self) -> ReceiptView<'_> {
        ReceiptView(&self.0, &self.1)
    }
    pub fn warning(&self) -> Option<&str> {
        self.1.warning.as_deref()
    }
}

/// Read-only access to an original member, including its full snapshot.
#[derive(Clone, Copy, Debug)]
pub struct ReceiptView<'a>(&'a gate::Receipt, &'a Details);

impl<'a> ReceiptView<'a> {
    pub fn evidence(self) -> Dispositions {
        self.1.evidence
    }
    pub fn warning(self) -> Option<&'a str> {
        self.1.warning.as_deref()
    }
    pub fn witness_record(self) -> Option<&'a WitnessRecord> {
        self.1.witness.as_deref()
    }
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
        self.selection(required.iter().map(|&pair| (pair, None)))
    }

    /// Select (output, check, accepted scopes) for each consumer requirement.
    /// Scope names match the receipt exactly. An empty set accepts no scope.
    /// The reserved scope "none" cannot be requested, even in a larger set.
    /// The producer's policy, group and evidence commitments stay unchanged.
    pub fn select_with_scopes(
        &self,
        required: &[(&str, &str, &[&str])],
    ) -> Result<Self, Diagnostic> {
        self.selection(
            required
                .iter()
                .map(|&(o, check, scopes)| ((o, check), Some(scopes))),
        )
    }

    fn selection<'a>(
        &self,
        required: impl Iterator<Item = ((&'a str, &'a str), Option<&'a [&'a str]>)>,
    ) -> Result<Self, Diagnostic> {
        let mut pending = BTreeMap::new();
        for (pair, scopes) in required {
            if scopes.is_some_and(|names| names.contains(&"none")) {
                return Err(refusal(
                    18,
                    "Remove the reserved scope 'none' from the requirement.",
                ));
            }
            if pending.insert(pair, scopes).is_some() {
                return Err(refusal(16, "Request each output and check pair only once."));
            }
        }
        let items = self
            .items
            .iter()
            .filter_map(|q| {
                let scopes = pending.remove(&(q.o.as_str(), q.check.as_str()))?;
                let mut item = q.clone();
                if let Some(accepted) = scopes {
                    item.scopes = accepted.iter().map(|s| (*s).to_owned()).collect();
                }
                Some(item)
            })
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
pub struct RequirementDecision<'a>(gate::Vote, Vec<ReceiptView<'a>>);
impl<'a> RequirementDecision<'a> {
    pub fn status(&self) -> &'static str {
        self.0.0
    }
    pub fn reason(&self) -> &str {
        &self.0.1
    }
    pub fn members(&self) -> impl Iterator<Item = ReceiptView<'a>> + '_ {
        self.1.iter().copied()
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
    // The evaluator returns references to the original members. Join by
    // identity so duplicate or conflicting receipts keep their own records.
    let views: BTreeMap<_, _> = receipts
        .iter()
        .map(|r| (std::ptr::from_ref(&r.0), r.view()))
        .collect();
    let requirements = items
        .into_iter()
        .map(|d| {
            let members = d
                .members
                .into_iter()
                .map(|r| views[&std::ptr::from_ref(r)])
                .collect();
            RequirementDecision(d.vote, members)
        })
        .collect();
    Decision {
        status,
        requirements,
    }
}

mod api;
mod binding;
mod evaluate;
mod position;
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
    for (output_ordinal, ((o, r), y)) in grouped().enumerate() {
        let name = o.name();
        let empty = Evidence::new(run.clone(), name);
        let e = evidence.get(name).copied().unwrap_or(&empty);
        let record = |receipt: gate::Receipt,
                      evidence: Dispositions,
                      warning: Option<String>,
                      output_index: Option<usize>| {
            let witness = receipt.witness_ref.as_str().map(|id| {
                std::sync::Arc::new(WitnessRecord {
                    id: id.into(),
                    input: run.input.clone(),
                    output_ordinal,
                    output_index,
                    observed: y.data.clone(),
                    reference: r.data.clone(),
                    criterion: o.clone(),
                    evidence: e.clone(),
                })
            });
            NumericReceipt(
                receipt,
                Details {
                    evidence,
                    witness,
                    warning,
                },
            )
        };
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
                let (receipt, index) = discrete(d, reference, candidate, &records, &key);
                receipts.push(record(receipt, Dispositions::default(), None, index));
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
                };
                let (locals, dispositions, warning, positions) = cmp.locals(
                    next.next().expect("one row per continuous output"),
                    &committed.0,
                );
                let message = warning.then(|| {
                    format!(
                        "{name} replay matches but the bound was exceeded. \
                         Review the bound, hypotheses and replay identity."
                    )
                });
                warnings.extend(message.iter().cloned());
                let obs = c::Observation {
                    context: &context,
                    rows: &rows,
                    output: name,
                    evidence: &slots,
                    key: key.clone(),
                };
                receipts.extend(obs.emit(locals).map_err(invalid)?.into_iter().map(|r| {
                    let warning = if r.check == gate::CR[0] {
                        message.clone()
                    } else {
                        None
                    };
                    let index = positions.index(&r);
                    record(r, dispositions, warning, index)
                }));
            }
        }
    }
    Ok(Group {
        receipts,
        required,
        warnings,
    })
}
