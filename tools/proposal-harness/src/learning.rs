//! Resolve proposal-local table indices before checking ordered learning uses.
use crate::{Design, LEARNING, Refusal};
use mf_air::learning::{Body, Context, Group, Learning, Mode, Scope, Signal, Update};
use mf_wire::record as wire;

fn bad() -> Refusal {
    Refusal {
        code: LEARNING,
        detail: "missing or invalid learning link".into(),
    }
}

pub(crate) fn check(r: &wire::Learning, d: &Design) -> Result<String, Refusal> {
    let body = |id: Option<u32>| {
        let p = d.parts.get(&id.ok_or_else(bad)?).ok_or_else(bad)?;
        Ok(Body {
            graph: &p.graph,
            root: p.at,
        })
    };
    let ty = |id: Option<u32>| d.value_type(id.ok_or_else(bad)?).ok_or_else(bad);
    if r.model != Some(d.root_index()) {
        return Err(bad());
    }
    let mut l = Learning {
        model: body(r.model)?,
        objective: r.objective.map(|i| body(Some(i))).transpose()?,
        signals: vec![],
        parts: vec![],
        contexts: vec![],
        updates: vec![],
    };
    // Preserve declaration order for AIR to check (§53.7, lines 3676–3677, 3688).
    for s in &r.signals {
        use wire::SignalKind as K;
        let mode = match s.kind() {
            K::Gradient => Mode::Gradient,
            K::Tap => Mode::Tap,
            K::Perturb => Mode::Perturb,
            K::Local => Mode::Local,
            K::None => Mode::None,
            _ => return Err(bad()),
        };
        l.signals.push(Signal {
            mode,
            site: *d
                .root()
                .nodes
                .get(&s.node.ok_or_else(bad)?)
                .ok_or_else(bad)?,
            port: s.port.ok_or_else(bad)? as usize,
            ty: ty(s.r#type)?,
        });
    }
    for p in &r.parts {
        use wire::PartGroup as G;
        let group = match p.group() {
            G::Gradient => Group::Gradient,
            G::Local => Group::Local,
            G::Average => Group::Average,
            G::Frozen => Group::Frozen,
            _ => return Err(bad()),
        };
        l.parts.push((
            (p.slot.ok_or_else(bad)?, p.instance.ok_or_else(bad)?),
            group,
        ));
    }
    for c in &r.contexts {
        let scope = match c.scope() {
            wire::Scope::Model => Scope::Model,
            wire::Scope::Objective => Scope::Objective,
            wire::Scope::Rule => Scope::Rule,
            _ => return Err(bad()),
        };
        l.contexts.push(Context {
            scope,
            name: c.name(),
            ty: ty(c.r#type)?,
        });
    }
    let ids = |list: &[u32]| list.iter().map(|&i| i as usize).collect();
    // Keep rule state and step in their declared rule contexts (line 3549).
    for u in &r.updates {
        l.updates.push(Update {
            body: body(u.rule)?,
            signals: ids(&u.signals),
            writes: ids(&u.writes),
            contexts: ids(&u.contexts),
            after: u.after.map(|v| v as usize),
        });
    }
    l.check().map_err(|e| Refusal {
        code: LEARNING,
        detail: e.to_string(),
    })
}
