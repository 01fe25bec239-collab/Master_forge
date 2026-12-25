//! Structural learning checks. The normal form is diagnostic text, never a
//! persisted training identity or evidence of derivative correctness.
use crate::lengths::Answer;
use crate::validate::{Beside, Between, Domain, Links, Part, Plain};
use crate::{AirBuilder, Error, Kind, Role, Type, control::outputs, registry};
mod gradient;
mod occurrence;
use occurrence::Occurrences;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Gradient,
    Local,
    Average,
    Frozen,
}
// Signal order in §53.7, line 3676. Preserve declaration order within each kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
        if self.root >= self.graph.rows().len() {
            return Err(WIRING);
        }
        self.graph.signature(self.root)
    }
    /// Whether an occurrence of this body has a derivative of its own. Rows that it
    /// does not run belong to another design. Nothing is checked yet, so a wrong
    /// link is left to the checks that name it.
    fn derivatives(self) -> bool {
        let rows = self.graph.rows();
        let mut seen = BTreeSet::new();
        let mut todo = vec![self.root];
        while let Some(i) = todo.pop() {
            let Some(row) = rows.get(i).filter(|_| seen.insert(i)) else {
                continue;
            };
            if row.derivative.is_some() {
                return true;
            }
            todo.extend(&row.links)
        }
        false
    }
    fn normal(self, map: &Occurrences) -> Result<(String, BTreeMap<usize, usize>), Error> {
        let graph = self.graph;
        let mut bodies = BTreeMap::new();
        let mut table = Text::default();
        let mut unique = BTreeMap::new();
        for &i in &map.postorder {
            let row = &graph.rows()[i];
            let Kind::Region(params) = &row.kind else {
                continue;
            };
            let order = &map.regions[&i];
            let mut sites = vec![0; order.len()];
            for (&at, &local) in order {
                sites[local] = at;
            }
            let mut body = Text::default();
            body.append(format_args!("{params:?}"))?;
            for at in sites {
                let site = &graph.rows()[at];
                let (children, args) = site.links.split_at(site.regions);
                let child_ids = children
                    .iter()
                    .map(|c| bodies.get(c).copied().ok_or(WIRING))
                    .collect::<Result<Vec<usize>, _>>()?;
                let links = args.iter().map(|j| order[j]).collect::<Vec<_>>();
                body.append(format_args!(
                    "{:?} {:?} {links:?} {child_ids:?}",
                    site.kind.meaning(),
                    site.derivative
                ))?;
            }
            let roots = row.links.iter().map(|j| order[j]).collect::<Vec<_>>();
            body.append(format_args!(" roots={roots:?}"))?;
            let next = unique.len();
            let id = match unique.entry(body.0) {
                std::collections::btree_map::Entry::Occupied(e) => *e.get(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    table.append(format_args!(" body={next} {}", e.key()))?;
                    *e.insert(next)
                }
            };
            bodies.insert(i, id);
        }
        table.append(format_args!(
            " root={}",
            bodies.get(&self.root).ok_or(WIRING)?
        ))?;
        Ok((table.0, bodies))
    }
}
fn types<'a>(contexts: &[&Context<'a>]) -> Vec<&'a Type> {
    contexts.iter().map(|c| c.ty).collect()
}
fn floating(t: &Type) -> bool {
    matches!(t,Type::Scalar(p)|Type::Tensor(p,_) if p.requested.floating())
}

impl<'a> Body<'a> {
    fn reads(
        self,
        map: &Occurrences,
        scope: Scope,
        context_count: usize,
        same: &impl Fn(&Type, &Type) -> Answer,
    ) -> Result<BTreeMap<Slot, Vec<&'a Type>>, Error> {
        self.graph.validate(self.root)?;
        let (params, _) = self.signature()?;
        let offset = params.len().checked_sub(context_count).ok_or(WIRING)?;
        // The type of each slot, in all the ways that the rows write it.
        let mut slots = BTreeMap::<_, Vec<&Type>>::new();
        let mut written = HashSet::new();
        for (&owner, sites) in &map.regions {
            for &i in sites.keys() {
                let Kind::Op(op) = &self.graph.rows()[i].kind else {
                    continue;
                };
                let name = op.def.name.as_str();
                if scope != Scope::Model && matches!(name, "weight" | "input" | "state_in") {
                    return Err(WRITER);
                }
                if op.role == Role::RuleState
                    && (scope != Scope::Rule
                        || name != "param"
                        || owner != self.root
                        || (op.words[0] as usize) < offset)
                {
                    return Err(WIRING);
                }
                if let Role::Parameter { slot, instance } = op.role {
                    if scope != Scope::Model
                        || !matches!(name, "weight" | "input" | "param")
                        || name == "weight" && op.words[0] != slot
                    {
                        return Err(WRITER);
                    }
                    let types = slots.entry((slot, instance)).or_default();
                    if let Some(first) = types.first() {
                        same(first, &op.ty).or(WRITER)?
                    }
                    if written.insert((slot, instance, &op.ty)) {
                        types.push(&op.ty)
                    }
                } else if name == "weight" {
                    return Err(WRITER);
                }
            }
        }
        Ok(slots)
    }
    fn contexts(
        self,
        map: &Occurrences,
        contexts: &[&Context<'_>],
        same: &impl Fn(&Type, &Type) -> Answer,
    ) -> Result<(), Error> {
        if contexts.is_empty() {
            return Ok(());
        }
        let (inputs, results) = self.signature()?;
        let offset = inputs.len().checked_sub(contexts.len()).ok_or(WIRING)?;
        let end = results.len().checked_sub(contexts.len()).ok_or(WIRING)?;
        let order = &map.regions[&self.root];
        for (k, c) in contexts.iter().enumerate() {
            let (input, result) = (&inputs[offset + k], results[end + k]);
            Answer::all([same(c.ty, input), same(c.ty, result)]).or(WIRING)?;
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
        self.check_with_model_positions(|_, _| {})
    }

    /// On success, report each model row and its (body, definition, result)
    /// position. Body numbers follow first use of the interned content.
    pub fn check_with_model_positions(
        &self,
        mut emit: impl FnMut(usize, (usize, usize, usize)),
    ) -> Result<String, Error> {
        if self.signals.is_empty()
            && self.updates.is_empty()
            && self.objective.is_none()
            && !self.model.derivatives()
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
        // As for each row of a graph, before anything walks through these types.
        let declared = self.contexts.iter().map(|c| c.ty);
        let mut declared = declared.chain(self.signals.iter().map(|s| s.ty));
        declared.try_for_each(Type::depth_check)?;
        let contexts = |scope| {
            self.contexts
                .iter()
                .filter(|c| c.scope == scope)
                .collect::<Vec<_>>()
        };
        self.model.graph.validate(self.model.root)?;
        // Lines 3409, 3510. The root of the model does not bind a row that only a
        // signal reads, so it has to be one that may be dropped, also if another
        // root in the builder reads it.
        let rows = self.model.graph.rows().len();
        let sites = self.signals.iter().map(|s| s.site).filter(|&i| i < rows);
        let rows = std::iter::once(self.model.root).chain(sites).collect();
        let (alone, places) = self.model.graph.reachable(rows)?;
        alone.validate(places[self.model.root].ok_or(WIRING)?)?;
        if !self.signals.iter().map(|s| s.mode).is_sorted() {
            return Err(WIRING);
        }
        // Each part of a record has its own lengths. The ports that join the parts say
        // which of them are the same.
        let mut model_types = types(&contexts(Scope::Model));
        model_types.extend(self.signals.iter().map(|s| s.ty));
        // The rows that only a signal reads are part of this design.
        let model_types = Beside::new(&alone, model_types);
        let model_part = || Part {
            graph: &alone,
            beside: Some(&model_types),
            links: Links::default(),
        };
        let one = Between::new(vec![model_part()]);
        let inside = |a: &Type, b: &Type| one.same([0, 0], a, b);
        let declares = |ty: &Type, port: &Type| one.declares(0, ty, port);
        // All other parts, with what each has in common with the model.
        let mut all = vec![];
        let primal = self.model.occurrences()?;
        self.model
            .contexts(&primal, &contexts(Scope::Model), &declares)?;
        let primary = &primal.regions[&self.model.root];
        let yields = self.model.graph.rows()[self.model.root].links.len();
        let mut extended;
        let (model, map) = if self.signals.iter().any(|s| !primary.contains_key(&s.site)) {
            extended = self.model.graph.clone();
            let mut seen = BTreeSet::new();
            for signal in &self.signals {
                if !primary.contains_key(&signal.site) && seen.insert(signal.site) {
                    extended.rows[self.model.root].links.push(signal.site);
                }
            }
            let augmented = Body {
                graph: &extended,
                root: self.model.root,
            };
            // A model site can reuse closed operands from a child. Only
            // the selected child occurrence or a free child formal would
            // require choosing a call path before adding these roots.
            let scoped = augmented.occurrences()?;
            let outer = &scoped.regions[&augmented.root];
            for (&region, child) in &scoped.regions {
                if region == augmented.root {
                    continue;
                }
                for &i in child.keys() {
                    if outer.contains_key(&i)
                        && !primary.contains_key(&i)
                        && (seen.contains(&i)
                            || matches!(&extended.rows[i].kind, Kind::Op(op) if op.def.name == "param"))
                    {
                        return Err(Error::Unsupported(
                            "child signal needs an explicit call path",
                        ));
                    }
                }
            }
            (augmented, scoped)
        } else {
            (self.model, primal)
        };
        let slots = model.reads(&map, Scope::Model, contexts(Scope::Model).len(), &inside)?;
        let sites = &map.regions[&model.root];
        let mut gradients = false;
        let mut declared = BTreeSet::new();
        for (slot, _) in &self.parts {
            if !slots.contains_key(slot) || !declared.insert(slot) {
                return Err(WRITER);
            }
        }
        if slots.len() != declared.len() {
            return Err(WRITER);
        }
        let mut form = Text::default();
        // Use the original yields with the extended table. Signal roots
        // have their own kind, local index and result port below.
        let (text, bodies) = self.model.normal(&map)?;
        form.append(format_args!(
            "model={text} partition={:?} contexts={:?}",
            self.parts, self.contexts
        ))?;
        let extra = &model.graph.rows()[model.root].links[yields..];
        if !extra.is_empty() {
            let digests = model.graph.ordered_sites(&map.postorder)?;
            for at in extra {
                let local = sites[at];
                // Lines 3510, 3726–3728: the primal alone cannot attest a tap.
                let digest = digests.get(at).ok_or(Error::Unsupported(
                    "air-se/2 cannot bind this tap-only learning site, check the primal separately",
                ))?;
                form.append(format_args!(" site={local} ordered={digest}"))?;
            }
        }
        for s in &self.signals {
            let local = sites.get(&s.site).ok_or(WIRING)?;
            let ty = self.model.graph.value_type(s.site)?;
            declares(s.ty, outputs(ty).get(s.port).ok_or(WIRING)?).or(WIRING)?;
            if s.mode == Mode::Gradient {
                if !floating(s.ty) {
                    return Err(DERIVATIVE);
                }
                gradients = true
            }
            form.append(format_args!(
                " signal={:?} {local} {} {:?}",
                s.mode, s.port, s.ty
            ))?;
        }
        let objective_contexts = contexts(Scope::Objective);
        if let Some(o) = self.objective {
            let objective = o.occurrences()?;
            o.reads(
                &objective,
                Scope::Objective,
                objective_contexts.len(),
                &Type::written,
            )?;
            let graph = o.graph.project(o.root)?;
            let (params, _) = o.signature()?;
            let (_, ys) = self.model.signature()?;
            let n = ys.len() - contexts(Scope::Model).len();
            let mut links = Links::new(&alone, &graph);
            let ports = params.iter().zip(&ys[..n]);
            ports.for_each(|(own, model)| links.port(model, own));
            let beside = Beside::new(&graph, types(&objective_contexts));
            let part = Part {
                graph: &graph,
                beside: Some(&beside),
                links: links.clone(),
            };
            let between = Between::new(vec![model_part(), part]);
            let own = |ty: &Type, port: &Type| between.declares(1, ty, port);
            o.contexts(&objective, &objective_contexts, &own)?;
            if params.len() - objective_contexts.len() < n {
                return Err(WIRING);
            }
            let same = |a: &Type, b: &Type| between.same([0, 1], a, b);
            crate::ports::same_by(ys[..n].iter().copied(), &params[..n], &same).or(WIRING)?;
            all.push((graph, links));
            if gradients {
                let losses=o.graph.rows()[o.root].links.iter().copied().filter(|&i|matches!(&o.graph.rows()[i].kind,Kind::Op(op) if op.role==Role::Objective && floating(&op.ty))).collect::<Vec<_>>();
                if losses.len() != 1 {
                    return Err(Error::Invalid("gradient needs one objective loss"));
                }
                let required = o.gradients(&objective, &[(losses[0], Vec::new())], &mut form)?;
                let outputs = &self.model.graph.rows()[self.model.root].links[..n];
                let roots = required
                    .into_iter()
                    .filter_map(|(j, port)| outputs.get(j).map(|&i| (i, port)))
                    .collect::<Vec<_>>();
                self.model.gradients(&map, &roots, &mut form)?;
            }
            form.append(format_args!(" objective={}", o.normal(&objective)?.0))?;
        } else if gradients || !objective_contexts.is_empty() {
            return Err(Error::Invalid("supply the objective region"));
        }
        let mut rules = BTreeMap::new();
        let mut by_content = BTreeMap::new();
        let mut writers = BTreeMap::new();
        let mut states = BTreeMap::new();
        for (i, u) in self.updates.iter().enumerate() {
            if u.after.is_some_and(|j| j >= i) || u.writes.is_empty() {
                return Err(WRITER);
            }
            // §53.7, lines 3676–3677 and 3549: prior writes, selected signals,
            // then rule contexts (including rule state and step). Return
            // successors of writes followed by successors of those contexts.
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
                args.push(slots[slot].clone());
            }
            let mut previous = None;
            for &j in &u.signals {
                let s = self.signals.get(j).ok_or(WIRING)?;
                if s.mode == Mode::None || previous.is_some_and(|mode| mode > s.mode) {
                    return Err(WIRING);
                }
                previous = Some(s.mode);
                let site = outputs(self.model.graph.value_type(s.site)?);
                args.push(vec![s.ty, site.get(s.port).ok_or(WIRING)?])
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
                args.push(vec![c.ty])
            }
            let key = (
                std::ptr::from_ref(u.body.graph),
                u.body.root,
                selected.len(),
            );
            let (rule, assignments) = match rules.entry(key) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    let assignments = u.body.occurrences()?;
                    u.body
                        .reads(&assignments, Scope::Rule, selected.len(), &Type::written)?;
                    let (text, _) = u.body.normal(&assignments)?;
                    let id = by_content.len();
                    let id = match by_content.entry(text) {
                        std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            form.append(format_args!(" rule={id} {}", entry.key()))?;
                            *entry.insert(id)
                        }
                    };
                    slot.insert((id, assignments))
                }
            };
            let graph = u.body.graph.project(u.body.root)?;
            let (p, y) = u.body.signature()?;
            // The model gives the weights and the signals. The contexts are of the rule.
            // The types of one port are the same in the model, so the first one is enough
            // to compare, but the rule may write any of them.
            let given = u.writes.len() + u.signals.len();
            let ways = args;
            let args: Vec<_> = ways.iter().map(|types| types[0]).collect();
            let mut links = Links::new(&alone, &graph);
            let ports = p.iter().zip(&ways[..given]);
            let ports = ports.chain(y.iter().copied().zip(&ways[..u.writes.len()]));
            for (own, types) in ports {
                types.iter().for_each(|model| links.port(model, own))
            }
            let beside = Beside::new(&graph, types(&selected));
            let part = Part {
                graph: &graph,
                beside: Some(&beside),
                links: links.clone(),
            };
            let between = Between::new(vec![model_part(), part]);
            let same = |a: &Type, b: &Type| between.same([0, 1], a, b);
            let own = |ty: &Type, port: &Type| between.declares(1, ty, port);
            u.body.contexts(assignments, &selected, &own)?;
            let writes = u.writes.len();
            if p.len() != args.len() || y.len() != writes + selected.len() {
                return Err(WIRING);
            }
            let (from, contexts) = args.split_at(given);
            Answer::all([
                crate::ports::same_by(from.iter().copied(), &p[..given], &same),
                crate::ports::same_by(contexts.iter().copied(), &p[given..], &own),
                crate::ports::same_by(
                    from[..writes].iter().copied(),
                    y[..writes].iter().copied(),
                    &same,
                ),
            ])
            .or(WIRING)?;
            all.push((graph, links));
            form.append(format_args!(
                " update={} {:?} {:?} {:?} {:?}",
                rule, u.signals, u.writes, u.contexts, u.after
            ))?;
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
        // Lines 3471, 3674. One run of the record has to fit all of its parts. Each fits
        // alone, so this takes two that say something. The model stays the first one,
        // as the others are linked to it.
        let model = (alone, Links::default());
        let all = || std::iter::once(&model).chain(&all);
        let says = |(graph, _): &&(AirBuilder, _)| !Domain::new(&Plain::new(graph)).free();
        if all().filter(says).count() > 1 {
            let parts = all().map(|(graph, links)| Part {
                graph,
                beside: None,
                links: links.clone(),
            });
            Between::new(parts.collect()).possible().or(WIRING)?
        }
        let mut positions = BTreeMap::new();
        for region in &map.preorder {
            let next = positions.len();
            let body = *positions.entry(bodies[region]).or_insert(next);
            for (&row, &local) in &map.regions[region] {
                emit(row, (body, local, 0));
            }
        }
        Ok(form.0)
    }
}

// Choice: diagnostic expansion has the same byte budget as a proposal.
const MAX_NORMAL: usize = 16 * 1024 * 1024;
#[derive(Default)]
struct Text(String);
impl Write for Text {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if s.len() > MAX_NORMAL - self.0.len() {
            return Err(std::fmt::Error);
        }
        self.0.push_str(s);
        Ok(())
    }
}
impl Text {
    fn append(&mut self, args: std::fmt::Arguments<'_>) -> Result<(), Error> {
        self.write_fmt(args).map_err(|_| Error::Limit)
    }
}
