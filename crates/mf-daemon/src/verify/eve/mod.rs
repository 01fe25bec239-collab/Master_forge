//! Public observation groups only. JOIN The service supplies typed captures
//! from finished jobs and independent publisher commitments. Restricted
//! comparisons stay in the separately granted evaluator.

use mf_check::{
    Calibration, Check, Context, Continuous, Group, Observation, Output, Policy, Workload,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub case: u64,
    pub repeat: u32,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    Metadata,
    Terminal(Side, End),
    InvalidPlan,
    ForgedGroup,
    ForeignMember,
    NoCalibratedPolicyForScope,
    RepeatedMember,
    MissingOutput(String),
    Checker,
}
pub struct Case {
    pub key: Key,
    pub context: Context,
    pub work: Workload,
}

pub struct Plan {
    policy: Policy,
    names: Vec<String>,
    cases: BTreeMap<Key, Case>,
    version: u32,
    seed: u64,
}
impl Plan {
    pub fn new(
        id: &str,
        revision: u64,
        outputs: Vec<Continuous>,
        cases: Vec<Case>,
        version: Option<u32>,
        seed: Option<u64>,
        count: Option<usize>,
    ) -> Result<Self, Fault> {
        // JOIN Only the reviewed calibration store may supply this list.
        Self::with_reviewed(id, revision, outputs, cases, (version, seed, count), &[])
    }

    fn with_reviewed(
        id: &str,
        revision: u64,
        outputs: Vec<Continuous>,
        cases: Vec<Case>,
        (version, seed, count): (Option<u32>, Option<u64>, Option<usize>),
        reviewed: &[Calibration],
    ) -> Result<Self, Fault> {
        let (Some(version), Some(seed), Some(count)) = (version, seed, count) else {
            return Err(Fault::Metadata);
        };
        if version == 0 || count == 0 || count != cases.len() {
            return Err(Fault::Metadata);
        }
        let mut requested = BTreeMap::new();
        for case in cases {
            let run = &case.context.run;
            if run.subject.is_empty()
                || run.reference.is_empty()
                || run.input.is_empty()
                || run.workload.is_empty()
                || run.workload != case.work.id
                || run.seeds != [seed]
            {
                return Err(Fault::InvalidPlan);
            }
            for output in &outputs {
                for check in &output.checks {
                    let Check::EmpiricalScreen { calibration, .. } = check else {
                        continue;
                    };
                    if case.work.op != "linrec"
                        || output.candidate_dtype != case.work.dtype
                        || mf_check::tier_p_threshold(calibration, &case.work).is_err()
                        || !reviewed.iter().any(|record| {
                            record.id == calibration.id
                                && record.workload == case.work
                                && record.threshold.to_bits() == calibration.threshold.to_bits()
                        })
                    {
                        return Err(Fault::NoCalibratedPolicyForScope);
                    }
                }
            }
            if requested.insert(case.key, case).is_some() {
                return Err(Fault::RepeatedMember);
            }
        }
        let names = outputs.iter().map(|o| o.name.clone()).collect();
        let policy = Policy::new(
            id,
            revision,
            outputs.into_iter().map(Output::Continuous).collect(),
        )
        .map_err(|_| Fault::InvalidPlan)?;
        Ok(Self {
            policy,
            names,
            cases: requested,
            version,
            seed,
        })
    }
    pub fn requests(&self) -> impl Iterator<Item = &Case> {
        self.cases.values()
    }
}

#[derive(Clone)]
pub struct Capture {
    pub key: Key,
    pub values: Vec<Observation>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Complete,
    Crash,
    Timeout,
    NoFinal,
    Stopped,
    Refused(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Reference,
    Candidate,
}
pub struct Finished {
    pub end: End,
    pub program: String,
    pub captures: Vec<Capture>,
}

/// Keep all dependencies, including for a single output. Never take the
/// commitment or a "complete" flag from the worker.
#[derive(Debug, PartialEq, Eq)]
pub struct Published {
    pub key: Key,
    pub bindings: BTreeMap<(String, String), (String, Vec<String>)>,
}
impl Published {
    pub fn from_checked(key: Key, group: &Group) -> Self {
        let bindings = group
            .receipts()
            .iter()
            .filter_map(|receipt| {
                let view = receipt.view();
                let (root, slots) = view.continuous_binding()?;
                Some((
                    (view.output().into(), view.check().into()),
                    (root.into(), slots.to_vec()),
                ))
            })
            .collect();
        Self { key, bindings }
    }
}

#[derive(Debug)]
pub struct Report {
    pub version: u32,
    pub seed: u64,
    pub count: usize,
    pub cases: BTreeMap<Key, Group>,
    pub missing: Vec<Key>,
    pub first_difference: Option<(Key, String)>,
}

fn index(
    side: Finished,
    plan: &Plan,
    role: Side,
    declared: &BTreeSet<&str>,
) -> Result<BTreeMap<Key, Vec<Observation>>, Fault> {
    if side.end != End::Complete {
        return Err(Fault::Terminal(role, side.end));
    }
    let mut data = BTreeMap::new();
    for c in side.captures {
        let case = plan.cases.get(&c.key).ok_or(Fault::ForeignMember)?;
        let run = &case.context.run;
        if side.program
            != if role == Side::Candidate {
                &run.subject
            } else {
                &run.reference
            }
            .as_str()
        {
            return Err(Fault::ForgedGroup);
        }
        let mut by_name = BTreeMap::new();
        for value in c.values {
            if !declared.contains(value.output.as_str()) {
                return Err(Fault::ForeignMember);
            }
            if &value.run != run {
                return Err(Fault::ForgedGroup);
            }
            if by_name.insert(value.output.clone(), value).is_some() {
                return Err(Fault::RepeatedMember);
            }
        }
        let mut values = vec![];
        for name in &plan.names {
            values.push(
                by_name
                    .remove(name)
                    .ok_or_else(|| Fault::MissingOutput(name.clone()))?,
            );
        }
        if data.insert(c.key, values).is_some() {
            return Err(Fault::RepeatedMember);
        }
    }
    Ok(data)
}

pub fn probe(
    candidate: Finished,
    reference: Finished,
    plan: &Plan,
    commits: &[Published],
) -> Result<Report, Fault> {
    let mut published = BTreeMap::new();
    for commit in commits {
        if !plan.cases.contains_key(&commit.key) {
            return Err(Fault::ForeignMember);
        }
        if published.insert(commit.key, commit).is_some() {
            return Err(Fault::RepeatedMember);
        }
    }
    // Membership is unordered. The checker receives both sides in policy order.
    let declared = plan.names.iter().map(String::as_str).collect();
    let candidates = index(candidate, plan, Side::Candidate, &declared)?;
    let references = index(reference, plan, Side::Reference, &declared)?;
    let mut report = Report {
        seed: plan.seed,
        version: plan.version,
        count: plan.cases.len(),
        cases: BTreeMap::new(),
        missing: vec![],
        first_difference: None,
    };
    for (&key, case) in &plan.cases {
        let (Some(c), Some(r)) = (candidates.get(&key), references.get(&key)) else {
            report.missing.push(key);
            continue;
        };
        let commit = published.get(&key).ok_or(Fault::ForgedGroup)?;
        // The pinned evaluator does native-word checks in bounded chunks.
        let group = mf_check::check(r, c, &plan.policy, &case.work, &case.context)
            .map_err(|_| Fault::Checker)?;
        if commit.bindings.is_empty() || **commit != Published::from_checked(key, &group) {
            return Err(Fault::ForgedGroup);
        }
        for receipt in group.receipts() {
            let view = receipt.view();
            if matches!(view.status(), "Fail" | "Disproven")
                || view.reason() == "WitnessNotReplayed"
            {
                report
                    .first_difference
                    .get_or_insert_with(|| (key, view.output().into()));
            }
        }
        report.cases.insert(key, group);
    }
    Ok(report)
}

#[cfg(test)]
mod tests;
