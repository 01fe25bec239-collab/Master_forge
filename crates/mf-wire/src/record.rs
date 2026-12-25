//! Records whose fields are the generated ones. The schema check in `scan`
//! has already proved presence, known values, counts and digest lengths, so the
//! generated getters never fall back to a default for a required field.
//!
//! Here stand the rules that hold between fields. They say nothing about rights:
//! a record names a grant, and the receiver looks the grant up.
pub use crate::pb::{
    Admission, Assignment, Call, CallKind, Capture, Certainty, Charge, CheckClass, CheckState,
    Chunk, Closed, Context, Contract, Control, Definition, Dimension, DimensionKind, Direction,
    ElementType, Evidence, ExecReport, Fact, FactKind, Final, Flow, FlowClass, FlowKind, Grant,
    Heartbeat, Learning, Lease, LibraryOrigin, Meter, NamedObject, Node, NumericClass, Obligation,
    Outcome, Part, PartGroup, Pin, Proposal, ProposalAnswer, Region, Reservation, Right, Role,
    RoleKind, Route, Scope, Setting, Signal, SignalKind, Update, Value, ValueKind, ValueType,
};
use crate::{MAX_TEXT, Message};
use mf_types::Reason;

impl ElementType {
    /// Bytes of one element in [Value::words].
    pub fn width(self) -> usize {
        use ElementType::*;
        match self {
            Unspecified => 0,
            Bool | U8 | I8 | F8e4m3 | F8e5m2 => 1,
            U16 | I16 | F16 | Bf16 => 2,
            U32 | I32 | F32 => 4,
            U64 | I64 | F64 => 8,
        }
    }
}

fn unique<T: PartialEq>(items: &[T]) -> Result<(), Reason> {
    for (i, item) in items.iter().enumerate() {
        if items[..i].contains(item) {
            return Err(Reason::Duplicate);
        }
    }
    Ok(())
}
fn charges(list: &[Charge]) -> Result<(), Reason> {
    unique(&list.iter().map(|c| c.meter).collect::<Vec<_>>())
}
fn named<'a>(names: impl Iterator<Item = &'a str>) -> Result<(), Reason> {
    let mut seen = std::collections::BTreeSet::new();
    for name in names {
        if name.is_empty() {
            return Err(Reason::Missing);
        }
        if !seen.insert(name) {
            return Err(Reason::Duplicate);
        }
    }
    Ok(())
}
fn values(list: &[Value]) -> Result<(), Reason> {
    named(list.iter().map(Value::name))?;
    for v in list {
        let size = v
            .shape
            .iter()
            .try_fold(v.element().width(), |n, &d| n.checked_mul(d as usize));
        if size != Some(v.words().len()) {
            return Err(Reason::Malformed);
        }
        if v.element() == ElementType::Bool && v.words().iter().any(|&b| b > 1) {
            return Err(Reason::Malformed);
        }
    }
    Ok(())
}
/// A field that belongs to some kinds only: there it must stand, elsewhere not.
fn only(present: bool, belongs: bool) -> Result<(), Reason> {
    match (present, belongs) {
        (true, false) => Err(Reason::Surplus),
        (false, true) => Err(Reason::Missing),
        _ => Ok(()),
    }
}
/// What is wrong with the text that names a device or a version in a report. It
/// is one line that says something, short enough, without a control character.
pub fn backend_fault(text: &str) -> Option<Reason> {
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if text.trim().is_empty() {
        Some(Reason::Missing)
    } else if text.len() > MAX_TEXT {
        Some(Reason::Size)
    } else {
        text.contains(breaks).then_some(Reason::Malformed)
    }
}
/// A report is whole or refused. No value in it is empty, and its times agree.
fn report(r: &ExecReport) -> Result<(), Reason> {
    if r.p95_ns.is_some() != r.median_half_ns.is_some()
        || r.backend_version.is_some() != r.device.is_some()
        || r.repeats() == 0
        || r.peak_rss == Some(0)
        || r.peak_footprint == Some(0)
    {
        return Err(Reason::Missing);
    }
    if let Some(fault) = [&r.device, &r.backend_version]
        .into_iter()
        .flatten()
        .find_map(|text| backend_fault(text))
    {
        return Err(fault);
    }
    // One repeat takes no longer than all of them, and the time in the middle
    // is not above the one at rank 95.
    if r.wall_ns.is_some_and(|wall| r.p95_ns() > wall)
        || r.median_half_ns() > r.p95_ns().saturating_mul(2)
    {
        return Err(Reason::Malformed);
    }
    Ok(())
}

pub(crate) fn check(body: &Message) -> Result<(), Reason> {
    match body {
        Message::Grant(g) => unique(&g.rights),
        Message::Reservation(r) => {
            charges(&r.upper)?;
            let open = matches!(r.answer(), Admission::Pending | Admission::Denied);
            only(r.reason.is_some(), open)
        }
        Message::Assignment(a) => {
            named(a.inputs.iter().map(NamedObject::name))?;
            named(a.settings.iter().map(Setting::name))?;
            charges(&a.limits)?;
            unique(&a.needs)
        }
        Message::Call(c) => {
            let run = c.kind() == CallKind::Run;
            only(c.artifact.is_some(), c.kind() == CallKind::Load)?;
            only(c.seed.is_some(), run)?;
            only(c.repeats.is_some(), run)?;
            if !run && !c.inputs.is_empty() {
                return Err(Reason::Surplus);
            }
            values(&c.inputs)
        }
        Message::Heartbeat(h) => {
            charges(&h.used)?;
            h.report.as_ref().map_or(Ok(()), report)
        }
        Message::Final(f) => {
            named(f.outputs.iter().map(NamedObject::name))?;
            only(f.reason.is_some(), f.outcome() != Outcome::Complete)
        }
        Message::Capture(c) => {
            if c.refusal.is_some() && !(c.outputs.is_empty() && c.state.is_empty()) {
                return Err(Reason::Surplus);
            }
            values(&c.outputs)?;
            values(&c.state)
        }
        Message::Fact(f) => {
            let confirmed = f.certainty() == Certainty::Confirmed;
            charges(&f.used)?;
            only(
                f.object.is_some(),
                confirmed && f.kind() == FactKind::CaptureReady,
            )?;
            only(
                !f.used.is_empty(),
                confirmed && f.kind() == FactKind::BillFinal,
            )
        }
        Message::Obligation(o) => {
            unique(&o.needs)?;
            only(
                !o.conditions.is_empty(),
                o.state() == CheckState::ConditionallyProven,
            )?;
            // Without a reason these two would look like a plain answer.
            let told = matches!(
                o.state(),
                CheckState::Inconclusive | CheckState::NotApplicable
            );
            if told && o.reason().is_empty() {
                return Err(Reason::Missing);
            }
            Ok(())
        }
        Message::Proposal(p) => {
            for role in p.nodes.iter().filter_map(|n| n.role.as_ref()) {
                let slot = role.kind() == RoleKind::Mechanism;
                only(role.class.is_some(), slot)?;
                let written = role.writing.is_some();
                if written && !slot {
                    return Err(Reason::Surplus);
                }
                only(role.writing_port.is_some(), written)?;
                only(role.writing_axis.is_some(), written)?;
            }
            let mut seen = std::collections::BTreeSet::new();
            for o in &p.origins {
                if o.name().is_empty() || o.licence().trim().is_empty() {
                    return Err(Reason::Missing);
                }
                if !seen.insert((o.name(), o.version())) {
                    return Err(Reason::Duplicate);
                }
            }
            Ok(())
        }
        Message::ProposalAnswer(a) => {
            // Exactly one of the two: a root, or the reason why there is none.
            only(a.note.is_some(), a.test_root.is_none())
        }
        _ => Ok(()),
    }
}
