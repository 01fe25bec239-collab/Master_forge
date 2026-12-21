//! Generate every local check before applying policy.
mod air;
mod receipt;
mod schedule;
mod state;
pub use receipt::{Binding, Evidence, Receipt, Scope};
pub use schedule::{Attempt, Schedule, verify};
pub use state::{Assessment, Condition, Reason, State, conjunction};
mod keys;
pub use air::from_air;
#[cfg(test)]
mod tests;

use super::contracts::{Clause, Contract, Contracts, Subject};
use super::policy::Preset;
use mf_types::{ObjectId, ObjectType, SemDigest};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Token,
    Width { factor: u32 },
    Reverse,
    Compose,
    Cond,
    Region,
    Residual,
    Scan { steps: u32, width: u32, start: u32 },
    Call { partial: bool },
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rewrite {
    Insert,
    Elide,
}

/// AIR-derived structure cannot be edited while keeping its identity.
///
/// ```compile_fail
/// use mf_daemon::mf_verify::obligations::{Node,Kind};
/// fn replace(n:&mut Node){ n.kind=Kind::Token; n.children.clear(); }
/// ```
pub struct Node {
    id: String,
    kind: Kind,
    input: u32,
    output: u32,
    children: Vec<Node>,
    rewrites: Vec<Rewrite>,
    air: Option<SemDigest>,
    synthetic: bool,
    derivative: Option<mf_types::MeaningDigest>,
}
// These operations are available even before the nesting check runs.
impl Clone for Node {
    fn clone(&self) -> Self {
        fn shallow(n: &Node) -> Node {
            Node {
                id: n.id.clone(),
                children: Vec::new(),
                rewrites: n.rewrites.clone(),
                ..*n
            }
        }
        let mut copy = shallow(self);
        let mut pending = vec![(self, &mut copy)];
        while let Some((source, target)) = pending.pop() {
            target.children = source.children.iter().map(shallow).collect();
            pending.extend(source.children.iter().zip(&mut target.children));
        }
        copy
    }
}
impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Node")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("input", &self.input)
            .field("output", &self.output)
            .field("child_count", &self.children.len())
            .field("rewrites", &self.rewrites)
            .field("air", &self.air)
            .field("synthetic", &self.synthetic)
            .field("derivative", &self.derivative)
            .finish_non_exhaustive()
    }
}
impl Drop for Node {
    fn drop(&mut self) {
        // Even a rejected tree may be much deeper than the verification limit.
        let mut pending = std::mem::take(&mut self.children);
        while let Some(mut n) = pending.pop() {
            pending.append(&mut n.children);
        }
    }
}
impl Node {
    pub fn new(id: &str, kind: Kind, input: u32, output: u32, children: Vec<Node>) -> Self {
        Self {
            id: id.into(),
            kind,
            input,
            output,
            children,
            rewrites: vec![],
            air: None,
            synthetic: false,
            derivative: None,
        }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn input(&self) -> u32 {
        self.input
    }
    pub fn output(&self) -> u32 {
        self.output
    }
    pub fn children(&self) -> &[Node] {
        &self.children
    }
    pub fn rewrites(&self) -> &[Rewrite] {
        &self.rewrites
    }
    /// Only manually specified nodes can supply an explicit rewrite history.
    pub fn with_rewrites(mut self, rewrites: Vec<Rewrite>) -> Result<Self, &'static str> {
        if self.air.is_some() {
            return Err("Read the edited AIR design again");
        }
        self.rewrites = rewrites;
        Ok(self)
    }
    // Concrete premises of the fixed templates. A false premise can
    // exclude positive use, but cannot itself create a checker result.
    fn signature_holds(&self, c: &Contract) -> bool {
        let (x, y) = (self.input, self.output);
        if !(c.domain.0..=c.domain.1).contains(&x)
            || !(c.guarantee.0..=c.guarantee.1).contains(&y)
            || (c.preserve && x != y)
        {
            return false;
        }
        match (self.kind, self.children.as_slice()) {
            (Kind::Token | Kind::Reverse, []) => x == y,
            (Kind::Width { factor }, []) => factor > 0,
            (Kind::Compose, [a, b]) => x == a.input && a.output == b.input && y == b.output,
            (Kind::Cond, [a, b]) => [a, b].iter().all(|n| n.input == x && n.output == y),
            // The AIR validator checked the parameter declaration independently
            // of use. A constant yield need not read that parameter.
            (Kind::Region, [body]) if self.air.is_some() => y == body.output,
            (Kind::Region | Kind::Call { .. }, [body]) => x == body.input && y == body.output,
            (Kind::Residual, [body]) => x == y && x == body.input && y == body.output,
            (
                Kind::Scan {
                    steps,
                    width,
                    start,
                },
                [body],
            ) => {
                steps > 0
                    && x == y
                    && x == width
                    && x == body.input
                    && y == body.output
                    && start == 0
            }
            _ => false,
        }
    }
    pub fn subject(&self) -> Subject {
        self.air
            .filter(|_| !self.synthetic)
            .map_or_else(|| Subject::Local(self.id.clone()), Subject::Air)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Finite,
    Kernel,
    Solver,
    Numbers,
    Person,
    Unresolved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Structural,
    Causality,
    Equivalence,
    Numerical,
    SignOff,
    Gradient,
    Cost,
}

// Dispatch history belongs to the exact binding, independently of evidence strength.
#[derive(Debug, Clone, Copy)]
enum AttemptStatus {
    Never,
    Interrupted(Reason, receipt::Source),
    Completed,
}

/// A detached copy cannot be relabelled as another class.
///
/// ```compile_fail
/// use mf_daemon::mf_verify::obligations::{Obligation,Class};
/// fn relabel(mut o:Obligation){o.class=Class::Structural;}
/// ```
#[derive(Debug, Clone)]
pub struct Obligation {
    class: Class,
    route: Route,
    deps: Vec<String>,
    edge: Option<(u32, u32)>,
    /// None denotes the local template.
    baseline: Option<&'static str>,
    diagnostic: Option<&'static str>,
    selectors: Vec<String>,
    failed_rule: bool,
    premises: bool,
    state: State,
    attempt: AttemptStatus,
    receipts: Vec<Receipt>,
}
impl Obligation {
    pub fn state(&self) -> &State {
        // Keep stronger evidence visible while a retry is outstanding.
        if matches!(self.state, State::Unverified | State::Inconclusive(_)) {
            match self.attempt {
                AttemptStatus::Interrupted(Reason::Budget, _) => {
                    return &State::Inconclusive(Reason::Budget);
                }
                AttemptStatus::Interrupted(Reason::EngineError, _) => {
                    return &State::Inconclusive(Reason::EngineError);
                }
                // A finished review has no mathematical floor.
                AttemptStatus::Completed if self.state == State::Unverified => {
                    return &State::Inconclusive(Reason::InsufficientEvidence);
                }
                _ => {}
            }
        }
        &self.state
    }
    pub(super) fn interruption(&self) -> Option<Reason> {
        match self.attempt {
            // A delivered mathematical label cannot stand in for a consent dispatch.
            AttemptStatus::Interrupted(_, receipt::Source::Delivery)
                if self.class == Class::SignOff =>
            {
                None
            }
            AttemptStatus::Interrupted(reason, _) => Some(reason),
            _ => None,
        }
    }
    pub(super) fn attempted(&self) -> bool {
        !matches!(self.attempt, AttemptStatus::Never)
    }
    pub fn class(&self) -> Class {
        self.class
    }
    pub fn route(&self) -> Route {
        self.route
    }
    pub fn deps(&self) -> &[String] {
        &self.deps
    }
    pub fn edge(&self) -> Option<(u32, u32)> {
        self.edge
    }
    pub fn baseline(&self) -> Option<&'static str> {
        self.baseline
    }
    pub fn diagnostic(&self) -> Option<&'static str> {
        self.diagnostic
    }
    pub fn selectors(&self) -> &[String] {
        &self.selectors
    }
    pub fn failed_rule(&self) -> bool {
        self.failed_rule
    }
    fn new(class: Class, route: Route, deps: &[String]) -> Self {
        Self {
            class,
            route,
            deps: deps.to_vec(),
            edge: None,
            baseline: None,
            diagnostic: None,
            selectors: vec![],
            failed_rule: false,
            premises: true,
            state: State::Unverified,
            attempt: AttemptStatus::Never,
            receipts: vec![],
        }
    }
}
#[derive(Debug)]
pub struct ObligationGraph {
    root: String,
    checks: BTreeMap<String, Obligation>,
    order: Vec<String>,
    keys: BTreeMap<String, ObjectId>,
    subjects: BTreeMap<String, ObjectId>,
    scope: Scope,
    contracts: Contracts,
    preset: Preset,
}
struct Summary {
    gradient: ObjectId,
    subject: ObjectId,
    shape: String,
    flow: Option<String>,
    sufficient: bool,
}
impl ObligationGraph {
    pub fn checks(&self) -> &BTreeMap<String, Obligation> {
        &self.checks
    }
    /// Whether the design's own output, state or sign-off has a check of this
    /// class. A check of one part makes no claim about the whole design.
    pub(super) fn covers(&self, class: Class) -> bool {
        self.checks.iter().any(|(id, o)| {
            o.class == class
                && id
                    .strip_prefix(&self.root)
                    .is_some_and(|rest| rest.starts_with(['.', '/']))
        })
    }
    pub(super) fn root(&self) -> &str {
        &self.root
    }
    pub fn key(&self, id: &str) -> Option<ObjectId> {
        self.keys.get(id).copied()
    }
    fn add(
        &mut self,
        subject: ObjectId,
        id: String,
        mut o: Obligation,
    ) -> Result<String, &'static str> {
        o.premises &= o
            .deps
            .iter()
            .all(|d| self.checks[d].premises && self.checks[d].route != Route::Unresolved);
        self.order.push(id.clone());
        self.subjects.insert(id.clone(), subject);
        self.keys
            .insert(id.clone(), keys::claim(subject, &id, &o, &self.keys));
        if self.checks.insert(id.clone(), o).is_some() {
            return Err("Give each obligation a unique name");
        }
        Ok(id)
    }
    fn visit(
        &mut self,
        n: &Node,
        db: &Contracts,
        children: Vec<Summary>,
        context: ObjectId,
    ) -> Result<Summary, &'static str> {
        let subject = keys::subject(n, context, db.applicability(&n.subject()), &children);
        let gradient = keys::gradient(n, subject, &children);
        let scan = matches!(n.kind, Kind::Scan { .. });
        let (shape, edge) = match (n.kind, n.children.as_slice()) {
            (Kind::Compose, [a, b]) => ("edge_width", Some((a.output, b.input))),
            (Kind::Cond, [_, _]) => ("branch_widths", None),
            (Kind::Residual, [_]) => ("residual_width", None),
            (Kind::Scan { .. } | Kind::Region | Kind::Call { .. }, [_])
            | (Kind::Token | Kind::Width { .. } | Kind::Reverse, []) => ("shape", None),
            (Kind::Unknown, _) => ("ContractMissing", None),
            _ => return Err("Check the number of children"),
        };
        let contract = db
            .applicability(&n.subject())
            .and_then(|key| db.get(key).ok());
        let clauses = contract.map(|c| &c.clauses);
        let missing =
            n.kind == Kind::Unknown || clauses.is_none_or(|cs| !cs.contains(&Clause::Shape));
        let route = if missing {
            Route::Unresolved
        } else if self.preset == Preset::Strict {
            Route::Kernel
        } else {
            Route::Finite
        };
        let mut signature = Obligation::new(Class::Structural, route, &[]);
        signature.edge = edge;
        signature.premises = contract.is_some_and(|c| n.signature_holds(c));
        signature.deps = children.iter().map(|c| c.shape.clone()).collect();
        let shape = self.add(
            subject,
            format!(
                "{}/{}",
                n.id,
                if missing { "ContractMissing" } else { shape }
            ),
            signature,
        )?;
        if n.kind == Kind::Unknown {
            return Ok(Summary {
                subject,
                gradient,
                flow: Some(shape.clone()),
                shape,
                sufficient: false,
            });
        }
        let mut local = vec![shape.clone()];
        let extra = match n.kind {
            Kind::Scan { .. } => Some(("termination_step", Route::Kernel)),
            Kind::Call { partial: true } => Some(("termination_call", Route::Kernel)),
            Kind::Cond => Some(("termination_test", Route::Kernel)),
            Kind::Width { factor } if factor > 1 => Some(("tile_divisibility", Route::Solver)),
            _ => None,
        };
        if let Some((name, route)) = extra {
            let mut extra = Obligation::new(Class::Structural, route, &local);
            if let Kind::Width { factor } = n.kind {
                extra.premises = n.output.is_multiple_of(factor);
            }
            local.push(self.add(subject, format!("{}/{name}", n.id), extra)?);
        }
        let sufficient = !missing
            && n.kind != Kind::Reverse
            && children.iter().all(|c| c.sufficient && c.flow.is_some());
        let mut flow = missing.then(|| shape.clone());
        let fixed = local.clone();
        let mut carry = None;
        // State premises precede consumers regardless of selector spelling.
        let entries = clauses.into_iter().flatten();
        let carries = entries.clone().filter(|c| matches!(c, Clause::Carry(_)));
        let resets = entries.clone().filter(|c| matches!(c, Clause::Reset(_)));
        let consumers =
            entries.filter(|c| !matches!(c, Clause::Shape | Clause::Carry(_) | Clause::Reset(_)));
        for clause in carries.chain(resets).chain(consumers) {
            let (mut name, selector) = clause.parts();
            let state_only = matches!(clause, Clause::Carry(_) | Clause::Reset(_));
            let (port, problem) = match selector {
                "out" if !state_only => ("out", None),
                "state" if scan => ("state", None),
                "*" if scan => ("*", Some("AmbiguousPort")),
                "*" if !state_only => ("out", None),
                p => (p, Some("MissingPort")),
            };
            let (class, route) = match clause {
                Clause::Shape => unreachable!(),
                Clause::Carry(_) | Clause::Reset(_) => (Class::Structural, Route::Kernel),
                Clause::Causality(_) => (Class::Causality, Route::Kernel),
                Clause::Numeric(_) => (Class::Numerical, Route::Numbers),
                Clause::Gradient(_) => (Class::Gradient, Route::Kernel),
                Clause::Cost(_) => (Class::Cost, Route::Solver),
            };
            let mut o = Obligation::new(class, route, if state_only { &fixed } else { &local });
            if let Some(reason) = problem {
                o.route = Route::Unresolved;
                o.diagnostic = Some(reason);
            } else if class == Class::Numerical {
                o.baseline = Some("independent_reference");
            } else if class == Class::Causality {
                if n.kind == Kind::Compose {
                    name = "flow_class_compose";
                }
                o.deps
                    .extend(children.iter().filter_map(|c| c.flow.clone()));
                if !children.is_empty() && !sufficient {
                    o.failed_rule = true;
                    o.state = State::Inconclusive(Reason::SufficientConditionFailed);
                }
            } else if matches!(clause, Clause::Reset(_)) {
                if let Some(id) = &carry {
                    o.deps = vec![String::clone(id)]
                } else {
                    o.route = Route::Unresolved;
                    o.diagnostic = Some("MissingCarry");
                }
            }
            let fallback = o.failed_rule();
            let bound = if class == Class::Gradient {
                gradient
            } else {
                subject
            };
            let id = format!("{}.{port}/{name}", n.id);
            // On a single-output node, "*" and "out" name the same
            // claim. Keep both consumer selectors on the shared check.
            if let Some(existing) = self.checks.get_mut(&id) {
                existing.selectors.push(selector.into());
                if fallback {
                    let whole = format!("{}.{port}/whole_causality", n.id);
                    self.checks
                        .get_mut(&whole)
                        .expect("generated fallback")
                        .selectors
                        .push(selector.into());
                }
                continue;
            }
            o.selectors.push(selector.into());
            let mut id = self.add(bound, id, o)?;
            if fallback {
                let mut whole = Obligation::new(Class::Causality, Route::Unresolved, &local);
                whole.selectors.push(selector.into());
                id = self.add(subject, format!("{}.{port}/whole_causality", n.id), whole)?;
            }
            if state_only {
                if matches!(clause, Clause::Carry(_)) && problem.is_none() {
                    carry = Some(id.clone());
                }
                if problem.is_none() {
                    local.push(id);
                }
            } else if class == Class::Causality && port == "out" {
                flow = Some(id);
            }
        }
        for r in &n.rewrites {
            let (name, base) = match r {
                Rewrite::Insert => ("insert_identity", "before.insert_identity"),
                Rewrite::Elide => ("identity_elision", "before.identity_elision"),
            };
            let mut o = Obligation::new(Class::Equivalence, Route::Kernel, &local);
            o.baseline = Some(base);
            self.add(subject, format!("{}.out/equivalence.{name}", n.id), o)?;
        }
        Ok(Summary {
            gradient,
            subject,
            shape,
            flow,
            sufficient,
        })
    }
}

// Match the AIR nesting limit.
const MAX_DEPTH: usize = 128;
pub fn obligations(
    root: &Node,
    contracts: &Contracts,
    preset: Preset,
) -> Result<ObligationGraph, &'static str> {
    let mut g = ObligationGraph {
        root: root.id.clone(),
        checks: BTreeMap::new(),
        order: vec![],
        keys: BTreeMap::new(),
        subjects: BTreeMap::new(),
        scope: Scope::default(),
        contracts: contracts.clone(),
        preset,
    };
    let mut seen = BTreeSet::new();
    let mut work = vec![(root, false, 0, ObjectType::BLOB.id_of(b"root-context/1"))];
    let mut results = BTreeMap::new();
    while let Some((n, ready, depth, context)) = work.pop() {
        if ready {
            let children = n
                .children
                .iter()
                .map(|c| results.remove(&c.id).expect("visited child"))
                .collect();
            results.insert(n.id.clone(), g.visit(n, contracts, children, context)?);
        } else {
            if depth > MAX_DEPTH {
                return Err("Reduce design nesting");
            }
            if n.id.trim().is_empty() || n.id.contains(['.', '/']) || !seen.insert(&n.id) {
                return Err("Give each node a distinct plain name");
            }
            work.push((n, true, depth, context));
            work.extend(
                n.children
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(edge, c)| (c, false, depth + 1, keys::path(context, n, edge))),
            );
        }
    }
    if preset == Preset::Frontier {
        g.add(
            results[&root.id].gradient,
            format!("{}/sign_off", root.id),
            Obligation::new(Class::SignOff, Route::Person, &[]),
        )?;
    }
    Ok(g)
}

/// Use the standard shape and flow templates, including visible scan state.
pub fn generate(root: &Node) -> Result<ObligationGraph, &'static str> {
    let mut db = Contracts::default();
    let mut work = vec![root];
    while let Some(n) = work.pop() {
        if n.kind != Kind::Unknown {
            let id = db
                .put_contract(Contract::standard(matches!(n.kind, Kind::Scan { .. })))
                .map_err(|_| "Check standard clauses")?;
            db.attach(n.subject(), id)
                .map_err(|_| "Check subject attachment")?;
        }
        work.extend(&n.children);
    }
    obligations(root, &db, Preset::Balanced)
}

pub fn reverify(prev: &ObligationGraph, new_root: &Node) -> Result<ObligationGraph, &'static str> {
    prev.rebind(new_root, &prev.contracts, prev.preset, prev.scope)
}
