//! Postorder region summaries. Each flattened result field keeps its own
//! resource origin. Substitution at a call maps formal positions to actual
//! fields, without expanding the call DAG. Edits also compare data sources.
use crate::*;
use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    sync::Arc,
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum Source {
    Formal(usize, usize),
    Input(u32, usize),
    State(Arc<str>),
    // The two alternatives remain separate in the referenced conditional.
    // Neither arm is an unconditional use of the other arm's key.
    Choice(usize, usize),
}
#[derive(Clone, Default, Eq, PartialEq)]
struct Field {
    origin: Option<Source>,
    finished: bool,
    label: Option<Arc<str>>,
}
type Fields = Vec<Field>;

// One entry per row, including zero-result slots. Keep ordered links instead
// of copying the transitive set of inputs into every downstream field.
pub(crate) struct Summary {
    fields: Fields,
    latest: Option<usize>,
    predecessor: Option<usize>,
    pub(crate) contract: [u8; 32],
}

// An ephemeral comparison within one edit. Never serialized or used as a
// semantic identity. A plain data constant can change its payload.
struct Local(blake3::Hasher);
impl Hasher for Local {
    fn write(&mut self, b: &[u8]) {
        self.0.update(&(b.len() as u64).to_le_bytes());
        self.0.update(b);
    }
    fn finish(&self) -> u64 {
        u64::from_le_bytes(self.0.finalize().as_bytes()[..8].try_into().unwrap())
    }
}
fn contract(row: &Row, prior: &[Summary]) -> [u8; 32] {
    let mut h = Local(blake3::Hasher::new());
    match &row.kind {
        Kind::Region(params) => ("region", params.len()).hash(&mut h),
        Kind::Op(op) => {
            let name = op.def.name.as_str();
            // Preserve the operation and instance of each slot, the predicate,
            // ordered branches, loop transfer and projection/split positions.
            let words = if name == "const" && op.role == Role::Value {
                [0, 0]
            } else {
                op.words
            };
            (
                "value",
                name,
                words,
                &op.role,
                &op.control,
                op.def.external_outputs,
            )
                .hash(&mut h);
            if op.external || op.role != Role::Value || op.def.effect != "pure" {
                op.def.meaning().as_bytes().hash(&mut h);
            }
        }
    }
    (row.regions, row.links.len()).hash(&mut h);
    for &j in &row.links {
        prior[j].contract.hash(&mut h)
    }
    *h.0.finalize().as_bytes()
}
impl Field {
    fn constrain(&mut self, label: &Arc<str>) -> Result<(), Error> {
        if self.label.as_ref().is_some_and(|s| s != label)
            || matches!(&self.origin,Some(Source::State(s)) if s!=label)
        {
            return Err(Error::Invalid(
                "preserve the state role from its source through its terminal port",
            ));
        }
        self.label = Some(label.clone());
        Ok(())
    }
}
impl Type {
    fn fields<'a>(&'a self, out: &mut Vec<&'a Type>) {
        if let Type::Tuple(ts) = self {
            for t in ts {
                t.fields(out)
            }
        } else {
            out.push(self)
        }
    }
    fn width(&self) -> usize {
        match self {
            Type::Tuple(ts) => ts.iter().map(Type::width).sum(),
            _ => 1,
        }
    }
    fn tracked(&self) -> bool {
        self.linear() || self.contains_state()
    }
    fn required(&self) -> bool {
        match self {
            Type::Token(_) | Type::State(_) => true,
            Type::Tuple(ts) => ts.iter().any(Type::required),
            _ => false,
        }
    }
}

fn substitute(yields: &[usize], args: &[usize], prior: &[Summary]) -> Result<Fields, Error> {
    let actual = |i: usize, k: usize| {
        args.get(i)
            .and_then(|&arg| prior[arg].fields.get(k))
            .ok_or(Error::Invalid("bind each formal field to an actual port"))
    };
    let mut result = Vec::new();
    for field in yields.iter().flat_map(|&j| &prior[j].fields) {
        let mut next = match field.origin {
            Some(Source::Formal(i, k)) => actual(i, k)?.clone(),
            _ => field.clone(),
        };
        if let Some(label) = &field.label {
            next.constrain(label)?
        }
        result.push(next)
    }
    Ok(result)
}

// A visible effect may name more than one channel. Non-channel descriptors
// (e.g. replay policy on an opaque call) do not supply a token.
fn effect(
    op: &Op,
    args: &[usize],
    prior: &[Summary],
    b: &AirBuilder,
    types: &[&Type],
    out: &mut [Field],
) -> Result<(), Error> {
    let mut incoming = HashMap::new();
    for &j in args {
        let mut ts = vec![];
        b.value_type(j)?.fields(&mut ts);
        for (k, t) in ts.iter().enumerate() {
            if let Type::Token(name) = t
                && incoming
                    .insert(name.as_str(), &prior[j].fields[k])
                    .is_some()
            {
                return Err(Error::Invalid("use one token chain per channel"));
            }
        }
    }
    let mut declared = HashSet::new();
    for item in op.def.effect.split(',').map(str::trim) {
        if !item.starts_with("visible") {
            match item {
                "pure" if op.def.effect == "pure" => continue,
                "may-fail" => continue,
                "nondeterministic" | "replay=none" if op.opaque.is_some() => continue,
                _ => return Err(Error::Invalid("unsupported effect descriptor")),
            }
        } else {
            let name = item
                .strip_prefix("visible(")
                .and_then(|s| s.strip_suffix(')'))
                .filter(|s| !s.is_empty() && !s.contains(['(', ')']))
                .ok_or(Error::Invalid("name the visible channel"))?;
            if !declared.insert(name) || !incoming.contains_key(name) {
                return Err(Error::Invalid("thread the declared visible channel"));
            }
        }
    }
    if incoming.is_empty() && op.def.effect != "pure" {
        return Err(Error::Invalid("sequence the effect on a token"));
    }
    for (t, field) in types.iter().zip(out) {
        if let Type::Token(name) = t {
            field.origin = incoming
                .remove(name.as_str())
                .ok_or(Error::Invalid("token has no predecessor"))?
                .origin
                .clone();
        }
    }
    if !incoming.is_empty() {
        return Err(Error::Invalid("thread each effect token to its successor"));
    }
    Ok(())
}

impl AirBuilder {
    fn trace_op(&self, row: &Row, op: &Op, prior: &[Summary]) -> Result<Fields, Error> {
        let (children, args) = row.links.split_at(row.regions);
        let name = op.def.name.as_str();
        if args
            .iter()
            .any(|&j| prior[j].fields.iter().any(|f| f.finished))
        {
            return Err(Error::Invalid("state_out may only reach the root yield"));
        }
        let mut ts = vec![];
        op.ty.fields(&mut ts);
        let mut out = vec![Field::default(); ts.len()];
        match name {
            "param" | "input" | "state_in" => {
                for (k, (t, field)) in ts.iter().zip(&mut out).enumerate() {
                    let source = match (&op.role, name) {
                        (_, "param") => Source::Formal(op.words[0] as usize, k),
                        (Role::State(s), "state_in") => Source::State(Arc::from(s.as_str())),
                        _ => Source::Input(op.words[0], k),
                    };
                    if t.tracked() {
                        field.origin = Some(source.clone())
                    }
                }
            }
            "tuple" => {
                out = args
                    .iter()
                    .flat_map(|&j| prior[j].fields.iter().cloned())
                    .collect()
            }
            "proj" => {
                let port = op.words[0] as usize;
                let start = match self.value_type(args[0])? {
                    Type::Tuple(fields) => fields[..port].iter().map(Type::width).sum(),
                    // A declared legacy external has homogeneous, untracked
                    // results. Port bounds were checked against its rule.
                    _ if matches!(&self.rows[args[0]].kind, Kind::Op(src) if src.external) => 0,
                    _ => port,
                };
                out = prior[args[0]]
                    .fields
                    .get(start..start + ts.len())
                    .ok_or(Error::Invalid("missing projected fields"))?
                    .to_vec();
            }
            "call" => out = substitute(&self.rows[children[0]].links, args, prior)?,
            "cond" => {
                out = substitute(&self.rows[children[0]].links, &args[1..], prior)?;
                let other = substitute(&self.rows[children[1]].links, &args[1..], prior)?;
                for (k, (field, alt)) in out.iter_mut().zip(other).enumerate() {
                    if field.origin != alt.origin {
                        if !matches!(ts.get(k), Some(Type::Key(..))) {
                            return Err(Error::Invalid("match branch resource origins"));
                        }
                        field.origin = Some(Source::Choice(prior.len(), k));
                    }
                }
            }
            "scan" | "while" => {
                let body = *children.last().unwrap();
                out = substitute(&self.rows[body].links, args, prior)?;
                let carry = match op.control {
                    Some(Control::Scan { carry, .. } | Control::While { carry, .. }) => carry,
                    _ => self.rows[body].links.len(),
                };
                for (result, initial) in out
                    .iter_mut()
                    .zip(args[..carry].iter().flat_map(|&j| &prior[j].fields))
                {
                    if result.origin != initial.origin
                        && !matches!(result.origin, Some(Source::Choice(..)))
                    {
                        return Err(Error::Invalid("preserve carry resource origins"));
                    }
                }
            }
            "state_out" => {
                let previous = &prior[args[0]].fields[0];
                if !matches!(previous.origin, Some(Source::State(_))) {
                    return Err(Error::Invalid("state_out needs an unfinished state_in"));
                }
                out[0] = previous.clone();
                out[0].finished = true;
            }
            _ => {
                if op.external || matches!(name, "emit" | "fault") {
                    effect(op, args, prior, self, &ts, &mut out)?;
                }
                if matches!(name, "rng_split" | "fold_in") {
                    for field in &mut out {
                        field.origin = prior[args[0]].fields[0].origin.clone()
                    }
                }
            }
        }
        if let Role::State(label) = &op.role {
            let label: Arc<str> = Arc::from(label.as_str());
            for (field, t) in out.iter_mut().zip(ts) {
                if matches!(t, Type::State(_)) {
                    field.constrain(&label)?
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn trace(&self, edit: bool) -> Result<Vec<Summary>, Error> {
        let mut prior: Vec<Summary> = Vec::with_capacity(self.rows.len());
        let mut tests = HashSet::new();
        let mut scans = HashSet::new();
        for (i, row) in self.rows.iter().enumerate() {
            let (children, args) = row.links.split_at(row.regions);
            let predecessor = args.iter().filter_map(|&j| prior[j].latest).max();
            let (fields, mandatory) = match &row.kind {
                Kind::Region(_) => {
                    if i + 1 != self.rows.len()
                        && row
                            .links
                            .iter()
                            .any(|&j| prior[j].fields.iter().any(|f| f.finished))
                    {
                        return Err(Error::Invalid("state_out may only reach the root yield"));
                    }
                    // Keep yields as links. Repeating a large value at the
                    // root must not multiply the summary by its width.
                    (vec![], false)
                }
                Kind::Op(op) => {
                    match op.def.name.as_str() {
                        "scan" => {
                            scans.insert(children[0]);
                        }
                        "while" => {
                            tests.insert(children[0]);
                        }
                        _ => (),
                    }
                    let mandatory = !matches!(op.def.effect.as_str(), "pure" | "explicit-key")
                        || children.iter().any(|&j| prior[j].latest.is_some());
                    (self.trace_op(row, op, &prior)?, mandatory)
                }
            };
            let latest = if mandatory { Some(i) } else { predecessor };
            let contract = if edit { contract(row, &prior) } else { [0; 32] };
            prior.push(Summary {
                fields,
                latest,
                predecessor,
                contract,
            });
        }
        for (i, row) in self.rows.iter().enumerate() {
            let outer = i + 1 == self.rows.len();
            if let Kind::Region(params) = &row.kind {
                if !scans.contains(&i) && params.iter().any(Type::contains_state) {
                    return Err(Error::Invalid("state parameters require a scan carry"));
                }
                self.scope(&row.links, params, outer, tests.contains(&i), &prior)?;
            } else if outer {
                self.scope(&[i], &[], true, false, &prior)?
            }
        }
        Ok(prior)
    }

    fn scope(
        &self,
        yields: &[usize],
        params: &[Type],
        outer: bool,
        predicate: bool,
        prior: &[Summary],
    ) -> Result<(), Error> {
        let mut required = HashSet::new();
        let mut channels = HashSet::new();
        let mut sources = HashSet::new();
        let mut uses = HashSet::new();
        let mut add_source = |ty: &Type, origin: Source| -> Result<(), Error> {
            if let Type::Token(channel) = ty {
                if predicate {
                    return Err(Error::Unsupported("while predicate token transfer"));
                }
                if !channels.insert(channel.clone()) {
                    return Err(Error::Invalid("use one source per token channel"));
                }
            }
            if ty.required() && !required.insert(origin) {
                return Err(Error::Invalid("duplicate resource source"));
            }
            Ok(())
        };
        for (i, t) in params.iter().enumerate() {
            let mut fields = vec![];
            t.fields(&mut fields);
            for (k, ty) in fields.into_iter().enumerate() {
                add_source(ty, Source::Formal(i, k))?
            }
        }
        let mut consume = |j: usize, port: Option<usize>| -> Result<(), Error> {
            for (k, t) in control::outputs(self.value_type(j)?).iter().enumerate() {
                if t.tracked() && port.is_none_or(|p| p == k) && !uses.insert((j, k)) {
                    return Err(Error::Invalid(
                        "consume a key, token or state once per path",
                    ));
                }
            }
            Ok(())
        };
        for &j in yields {
            consume(j, None)?
        }
        let mut work = yields.to_vec();
        let mut seen = HashSet::new();
        while let Some(i) = work.pop() {
            if !seen.insert(i) {
                continue;
            }
            let row = &self.rows[i];
            let Kind::Op(op) = &row.kind else {
                return Err(Error::Invalid("yield a value"));
            };
            let name = op.def.name.as_str();
            if name == "param"
                && !params
                    .get(op.words[0] as usize)
                    .is_some_and(|t| t.compatible(&op.ty))
            {
                return Err(Error::Invalid("bind the parameter by position and type"));
            }
            if !outer && matches!(name, "input" | "state_in") {
                return Err(Error::Invalid("pass free values through region parameters"));
            }
            if predicate
                && (op.ty.tracked() || op.def.effect != "pure" || prior[i].latest == Some(i))
            {
                return Err(Error::Invalid(
                    "predicates may only read unrestricted inputs",
                ));
            }
            if op.ty.tracked() && matches!(name, "input" | "param" | "state_in") {
                let mut fields = vec![];
                op.ty.fields(&mut fields);
                for (ty, field) in fields.into_iter().zip(&prior[i].fields) {
                    if let Some(origin) = &field.origin {
                        if !sources.insert(origin.clone()) {
                            return Err(Error::Invalid("do not duplicate an affine input"));
                        }
                        if name != "param" {
                            add_source(ty, origin.clone())?
                        }
                    }
                }
            }
            for &j in &row.links[row.regions..] {
                consume(j, (name == "proj").then_some(op.words[0] as usize))?;
                work.push(j)
            }
        }
        // The projection order is topological, never a sequencing edge on
        // its own. Each mandatory occurrence must depend on its predecessor.
        let mut effects: Vec<_> = seen
            .iter()
            .copied()
            .filter(|&i| prior[i].latest == Some(i))
            .collect();
        effects.sort_unstable();
        for pair in effects.windows(2) {
            if prior[pair[1]].predecessor != Some(pair[0]) {
                return Err(Error::Invalid(
                    "sequence conflicting effects across channels",
                ));
            }
        }
        for i in seen {
            for (k, t) in control::outputs(self.value_type(i)?).iter().enumerate() {
                if t.required() && !uses.contains(&(i, k)) {
                    return Err(Error::Invalid("a mandatory successor was dropped"));
                }
            }
        }
        for &j in yields {
            let mut types = vec![];
            self.value_type(j)?.fields(&mut types);
            for (t, field) in types.into_iter().zip(&prior[j].fields) {
                if t.required()
                    && (!field.origin.as_ref().is_some_and(|s| required.remove(s))
                        || (outer && t.contains_state() && !field.finished))
                {
                    return Err(Error::Invalid("return each terminal from its own source"));
                }
            }
        }
        if !required.is_empty() {
            return Err(Error::Invalid(
                "return each required formal at a terminal port",
            ));
        }
        Ok(())
    }
}
