//! Structural learning checks. The normal form is diagnostic text, never a
//! persisted training identity or evidence of derivative correctness.
use crate::{AirBuilder, Error, Kind, Role, Type, control::outputs, registry};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Gradient,
    Local,
    Average,
    Frozen,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Gradient,
    Tap,
    Perturb,
    Local,
    None,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Model,
    Objective,
    Rule,
}

#[derive(Clone, Copy)]
pub struct Body<'a> {
    pub graph: &'a AirBuilder,
    pub root: usize,
}
pub type Slot = (u32, u32);
pub struct Signal<'a> {
    pub mode: Mode,
    pub site: usize,
    pub port: usize,
    pub ty: &'a Type,
}
#[derive(Debug)]
pub struct Context<'a> {
    pub name: &'a str,
    pub scope: Scope,
    pub ty: &'a Type,
}
pub struct Update<'a> {
    pub body: Body<'a>,
    pub signals: Vec<usize>,
    pub writes: Vec<usize>,
    pub contexts: Vec<usize>,
    pub after: Option<usize>,
}
pub struct Learning<'a> {
    pub model: Body<'a>,
    pub objective: Option<Body<'a>>,
    pub signals: Vec<Signal<'a>>,
    pub parts: Vec<(Slot, Group)>,
    pub contexts: Vec<Context<'a>>,
    pub updates: Vec<Update<'a>>,
}

const WIRING: Error = Error::Invalid("match the ordered learning ports");
const DERIVATIVE: Error = Error::Invalid("missing derivative for requested ports");
const WRITER: Error = Error::Invalid("declare one writer per updated slot");

impl<'a> Body<'a> {
    fn signature(self) -> Result<(&'a [Type], Vec<&'a Type>), Error> {
        self.graph.validate(self.root)?;
        if self.root >= self.graph.rows().len() {
            return Err(WIRING);
        }
        self.graph.signature(self.root)
    }
    fn gradients(self, roots: &[usize]) -> Result<(), Error> {
        let mut stack = roots.to_vec();
        let mut visited = BTreeSet::new();
        while let Some(i) = stack.pop() {
            if !visited.insert(i) {
                continue;
            }
            let row = self.graph.rows().get(i).ok_or(WIRING)?;
            let Kind::Op(op) = &row.kind else {
                stack.extend(&row.links);
                continue;
            };
            let e = registry::entry(&op.def.name, op.def.version.into()).ok_or(DERIVATIVE)?;
            e.definition.check_registration(&op.def)?;
            let args = &row.links[row.regions..];
            match e.derivative {
                "none" if op.def.name == "const" => continue,
                "none" => return Err(DERIVATIVE),
                "zero" => continue,
                "yes for float to float, else none" => {
                    if !floating(&op.ty) || !floating(self.graph.value_type(args[0])?) {
                        return Err(DERIVATIVE);
                    }
                }
                "yes for a and b, none for c" => {
                    stack.extend(&args[1..]);
                    continue;
                }
                "read from the region" if row.derivative.is_some() && op.def.name == "call" => {
                    stack.extend(args);
                    continue;
                }
                "read from the region" if op.def.name == "cond" => {
                    stack.extend(&args[1..]);
                    stack.extend(&row.links[..row.regions]);
                    continue;
                }
                "read from the region"
                | "pass-through"
                | "yes"
                | "identity"
                | "yes for b != 0"
                | "yes for x > 0" => (),
                _ => return Err(DERIVATIVE),
            }
            stack.extend(&row.links);
        }
        Ok(())
    }

    // DFS numbers the first encounter of each logical definition. Never
    // hash-cons distinct evaluations. Child bodies get their own local table.
    fn order(self) -> Result<BTreeMap<usize, usize>, Error> {
        let mut order = BTreeMap::new();
        let mut stack = self
            .graph
            .rows()
            .get(self.root)
            .ok_or(WIRING)?
            .links
            .clone();
        stack.reverse();
        while let Some(i) = stack.pop() {
            let next = order.len();
            if let std::collections::btree_map::Entry::Vacant(slot) = order.entry(i) {
                slot.insert(next);
                let row = &self.graph.rows()[i];
                stack.extend(row.links[row.regions..].iter().rev());
            }
        }
        Ok(order)
    }
    fn normal(self) -> Result<String, Error> {
        let projected = self.graph.project(self.root)?;
        let graph = &projected;
        let mut bodies = BTreeMap::new();
        let mut unique = BTreeMap::new();
        for (i, row) in graph.rows().iter().enumerate() {
            let Kind::Region(params) = &row.kind else {
                continue;
            };
            let order = Body { root: i, graph }.order()?;
            let mut sites = vec![String::new(); order.len()];
            for (&at, &local) in &order {
                let site = &graph.rows()[at];
                let (children, args) = site.links.split_at(site.regions);
                let child_ids = children
                    .iter()
                    .map(|c| bodies.get(c).copied().ok_or(WIRING))
                    .collect::<Result<Vec<usize>, _>>()?;
                let links = args.iter().map(|j| order[j]).collect::<Vec<_>>();
                sites[local] = format!(
                    "{:?} {:?} {links:?} {child_ids:?}",
                    site.kind, site.derivative
                );
            }
            let roots = row.links.iter().map(|j| order[j]).collect::<Vec<_>>();
            let text = format!("{params:?} {sites:?} {roots:?}");
            let next = unique.len();
            bodies.insert(i, *unique.entry(text).or_insert(next));
        }
        Ok(format!(
            "{unique:?} root={}",
            bodies.get(&(graph.rows().len() - 1)).ok_or(WIRING)?
        ))
    }
}
fn floating(t: &Type) -> bool {
    matches!(t,Type::Scalar(p)|Type::Tensor(p,_) if p.requested.floating())
}

impl Body<'_> {
    fn contexts(self, contexts: &[&Context<'_>]) -> Result<(), Error> {
        let (inputs, results) = self.signature()?;
        let offset = inputs.len().checked_sub(contexts.len()).ok_or(WIRING)?;
        let end = results.len().checked_sub(contexts.len()).ok_or(WIRING)?;
        let order = self.order()?;
        for (k, c) in contexts.iter().enumerate() {
            if !inputs[offset + k].compatible(c.ty) || !results[end + k].compatible(c.ty) {
                return Err(WIRING);
            }
            let port = self.graph.rows()[self.root].links[end + k];
            let state=order.keys().any(|&i|matches!(&self.graph.rows()[i].kind,Kind::Op(op)
                if op.def.name=="param" && op.words[0] as usize==offset+k && op.role==Role::RuleState));
            if !state
                && !c.ty.linear()
                && !c.ty.contains_state()
                && !matches!(&self.graph.rows()[port].kind,Kind::Op(op) if op.def.name=="param" && op.words[0] as usize==offset+k)
            {
                return Err(Error::Invalid("return constant contexts unchanged"));
            }
        }
        Ok(())
    }
}
impl Learning<'_> {
    pub fn check(&self) -> Result<String, Error> {
        if self.signals.is_empty()
            && self.updates.is_empty()
            && self.objective.is_none()
            && !self
                .model
                .graph
                .rows()
                .iter()
                .any(|r| r.derivative.is_some())
        {
            return Err(Error::Invalid(
                "empty learning record not checked: declare a signal, rule or objective",
            ));
        }
        let mut names = BTreeSet::new();
        for c in &self.contexts {
            if c.name.is_empty() || !names.insert((c.scope, c.name)) {
                return Err(WIRING);
            }
        }
        let contexts = |scope| {
            self.contexts
                .iter()
                .filter(|c| c.scope == scope)
                .collect::<Vec<_>>()
        };
        self.model.contexts(&contexts(Scope::Model))?;
        let sites = self.model.order()?;
        let mut slots = BTreeMap::new();
        let mut gradients = vec![];
        for &i in sites.keys() {
            let Kind::Op(op) = &self.model.graph.rows()[i].kind else {
                return Err(WIRING);
            };
            if let Role::Parameter { slot, instance } = op.role {
                if !matches!(op.def.name.as_str(), "weight" | "input" | "param")
                    || slots
                        .insert((slot, instance), &op.ty)
                        .is_some_and(|p| p != &op.ty)
                {
                    return Err(WRITER);
                }
            } else if op.def.name == "weight" {
                return Err(WRITER);
            }
        }
        let mut declared = BTreeSet::new();
        for (slot, _) in &self.parts {
            if !slots.contains_key(slot) || !declared.insert(slot) {
                return Err(WRITER);
            }
        }
        if slots.len() != declared.len() {
            return Err(WRITER);
        }
        let mut form = format!(
            "model={} partition={:?} contexts={:?}",
            self.model.normal()?,
            self.parts,
            self.contexts
        );
        for s in &self.signals {
            let local = sites.get(&s.site).ok_or(WIRING)?;
            let ty = self.model.graph.value_type(s.site)?;
            if !outputs(ty).get(s.port).is_some_and(|p| p.compatible(s.ty)) {
                return Err(WIRING);
            }
            if s.mode == Mode::Gradient {
                if !floating(s.ty) {
                    return Err(DERIVATIVE);
                }
                gradients.push(s.site)
            }
            form.push_str(&format!(
                " signal={:?} {local} {} {:?}",
                s.mode, s.port, s.ty
            ));
        }
        let objective_contexts = contexts(Scope::Objective);
        if let Some(o) = self.objective {
            o.contexts(&objective_contexts)?;
            let (params, _) = o.signature()?;
            let (_, ys) = self.model.signature()?;
            let n = ys.len() - contexts(Scope::Model).len();
            if params.len() - objective_contexts.len() < n
                || !crate::ports::same(&params[..n], ys[..n].iter().copied())
            {
                return Err(WIRING);
            }
            if !gradients.is_empty() {
                let losses=o.graph.rows()[o.root].links.iter().copied().filter(|&i|matches!(&o.graph.rows()[i].kind,Kind::Op(op) if op.role==Role::Objective && floating(&op.ty))).collect::<Vec<_>>();
                if losses.len() != 1 {
                    return Err(Error::Invalid("gradient needs one objective loss"));
                }
                o.gradients(&losses)?;
                // Validate the complete forward path into the loss, even
                // when the requested signal names an earlier parameter.
                gradients.extend(&self.model.graph.rows()[self.model.root].links[..n]);
                self.model.gradients(&gradients)?;
            }
            form.push_str(&format!(" objective={}", o.normal()?));
        } else if !gradients.is_empty() || !objective_contexts.is_empty() {
            return Err(Error::Invalid("supply the objective region"));
        }
        let mut writers = BTreeMap::new();
        let mut states = BTreeMap::new();
        for (i, u) in self.updates.iter().enumerate() {
            if u.after.is_some_and(|j| j >= i) || u.writes.is_empty() {
                return Err(WRITER);
            }
            let mut args = vec![];
            for &w in &u.writes {
                let (slot, group) = self.parts.get(w).ok_or(WRITER)?;
                if *group == Group::Frozen
                    || writers
                        .insert(w, i)
                        .is_some_and(|last| Some(last) != u.after)
                {
                    return Err(WRITER);
                }
                if *group == Group::Gradient
                    && !u.signals.iter().any(|&j| {
                        self.signals
                            .get(j)
                            .is_some_and(|s| s.mode == Mode::Gradient)
                    })
                {
                    return Err(DERIVATIVE);
                }
                args.push(slots[slot]);
            }
            for &j in &u.signals {
                let s = self.signals.get(j).ok_or(WIRING)?;
                if s.mode == Mode::None {
                    return Err(WIRING);
                }
                args.push(s.ty)
            }
            let mut selected = vec![];
            for &j in &u.contexts {
                let c = self.contexts.get(j).ok_or(WIRING)?;
                if c.scope != Scope::Rule
                    || states
                        .insert(j, i)
                        .is_some_and(|last| Some(last) != u.after)
                {
                    return Err(WIRING);
                }
                selected.push(c);
                args.push(c.ty)
            }
            u.body.contexts(&selected)?;
            let (p, y) = u.body.signature()?;
            if !crate::ports::same(p, args.iter().copied())
                || y.len() != u.writes.len() + selected.len()
                || !crate::ports::same(
                    y[..u.writes.len()].iter().copied(),
                    args[..u.writes.len()].iter().copied(),
                )
            {
                return Err(WIRING);
            }
            form.push_str(&format!(
                " update={} {:?} {:?} {:?} {:?}",
                u.body.normal()?,
                u.signals,
                u.writes,
                u.contexts,
                u.after
            ));
        }
        if self
            .parts
            .iter()
            .enumerate()
            .any(|(j, (_, g))| *g != Group::Frozen && !writers.contains_key(&j))
        {
            return Err(WRITER);
        }
        if states.len() != contexts(Scope::Rule).len() {
            return Err(WIRING);
        }
        Ok(form)
    }
}
