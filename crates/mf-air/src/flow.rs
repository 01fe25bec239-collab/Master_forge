//! Postorder region summaries. Each flattened result field keeps its own
//! resource origin. Substitution at a call maps formal positions to actual
//! fields, without expanding the call DAG. Edits also compare data sources.
use crate::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum Source {
    Formal(usize, usize),
    Input(u32, usize),
    State(String),
    Slot(Role, String, u32),
}
#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct Field {
    origin: Option<Source>,
    finished: bool,
    deps: HashSet<Source>,
}
type Fields = Vec<Field>;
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

fn substitute(fields: &[Field], args: &[usize], prior: &[Fields]) -> Result<Fields, Error> {
    let actual = |i: usize, k: usize| {
        args.get(i)
            .and_then(|&arg| prior[arg].get(k))
            .ok_or(Error::Invalid("bind each formal field to an actual port"))
    };
    let mut result = Vec::with_capacity(fields.len());
    for field in fields {
        let mut next = Field::default();
        if let Some(Source::Formal(i, k)) = field.origin {
            let value = actual(i, k)?;
            next.origin = value.origin.clone();
            next.finished = value.finished;
        }
        for dep in &field.deps {
            if let Source::Formal(i, k) = *dep {
                next.deps.extend(actual(i, k)?.deps.iter().cloned())
            } else {
                next.deps.insert(dep.clone());
            }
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
    prior: &[Fields],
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
                && incoming.insert(name.as_str(), &prior[j][k]).is_some()
            {
                return Err(Error::Invalid("use one token chain per channel"));
            }
        }
    }
    let mut declared = HashSet::new();
    for item in op.def.effect.split(',').map(str::trim) {
        if item.starts_with("visible") {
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
    if incoming.is_empty() && !matches!(op.def.effect.as_str(), "pure" | "explicit-key") {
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
    fn trace_op(&self, row: &Row, op: &Op, prior: &[Fields], edit: bool) -> Result<Fields, Error> {
        let (children, args) = row.links.split_at(row.regions);
        let name = op.def.name.as_str();
        let mut ts = vec![];
        op.ty.fields(&mut ts);
        let mut out = vec![Field::default(); ts.len()];
        match name {
            "param" | "input" | "state_in" => {
                for (k, (t, field)) in ts.iter().zip(&mut out).enumerate() {
                    let source = match (&op.role, name) {
                        (_, "param") => Source::Formal(op.words[0] as usize, k),
                        (Role::State(s), "state_in") => Source::State(s.clone()),
                        _ => Source::Input(op.words[0], k),
                    };
                    if t.tracked() {
                        field.origin = Some(source.clone())
                    }
                    if edit {
                        field.deps.insert(source);
                    }
                }
            }
            "tuple" => {
                out = args
                    .iter()
                    .flat_map(|&j| prior[j].iter().cloned())
                    .collect()
            }
            "proj" => {
                let port = op.words[0] as usize;
                let start = match self.value_type(args[0])? {
                    Type::Tuple(fields) => fields[..port].iter().map(Type::width).sum(),
                    _ => port,
                };
                out = prior[args[0]]
                    .get(start..start + ts.len())
                    .ok_or(Error::Invalid("missing projected fields"))?
                    .to_vec();
            }
            "call" => out = substitute(&prior[children[0]], args, prior)?,
            "cond" => {
                out = substitute(&prior[children[0]], &args[1..], prior)?;
                let other = substitute(&prior[children[1]], &args[1..], prior)?;
                for (field, alt) in out.iter_mut().zip(other) {
                    if field.origin != alt.origin {
                        return Err(Error::Invalid("match branch resource origins"));
                    }
                    field.deps.extend(alt.deps);
                    field
                        .deps
                        .extend(prior[args[0]].iter().flat_map(|f| f.deps.iter().cloned()));
                }
            }
            "scan" | "while" => {
                let body = *children.last().unwrap();
                out = substitute(&prior[body], args, prior)?;
                let carry = match op.control {
                    Some(Control::Scan { carry, .. } | Control::While { carry, .. }) => carry,
                    _ => self.rows[body].links.len(),
                };
                for (result, initial) in out
                    .iter_mut()
                    .zip(args[..carry].iter().flat_map(|&j| &prior[j]))
                {
                    if result.origin != initial.origin {
                        return Err(Error::Invalid("preserve carry resource origins"));
                    }
                    result.deps.extend(initial.deps.iter().cloned());
                }
                if edit && name == "while" {
                    let condition = substitute(&prior[children[0]], args, prior)?;
                    for field in &mut out {
                        field
                            .deps
                            .extend(condition.iter().flat_map(|f| f.deps.iter().cloned()))
                    }
                }
            }
            "state_out" => {
                let previous = &prior[args[0]][0];
                if previous.finished || !matches!(previous.origin, Some(Source::State(_))) {
                    return Err(Error::Invalid("state_out needs an unfinished state_in"));
                }
                out[0] = previous.clone();
                out[0].finished = true;
                if edit {
                    out[0]
                        .deps
                        .extend(prior[args[1]].iter().flat_map(|f| f.deps.iter().cloned()))
                }
            }
            _ => {
                if op.external || matches!(name, "emit" | "fault") {
                    effect(op, args, prior, self, &ts, &mut out)?;
                }
                if matches!(name, "rng_split" | "fold_in") {
                    for field in &mut out {
                        field.origin = prior[args[0]][0].origin.clone()
                    }
                }
                if edit {
                    for field in &mut out {
                        field.deps.extend(
                            args.iter()
                                .flat_map(|&j| prior[j].iter())
                                .flat_map(|f| f.deps.iter().cloned()),
                        );
                    }
                }
                if let Some(n) = op.def.external_outputs
                    && n > 1
                    && !matches!(op.ty, Type::Tuple(_))
                {
                    out.resize(n, out[0].clone())
                }
            }
        }
        for field in &mut out {
            if let (Role::State(label), Some(Source::State(source))) = (&op.role, &field.origin)
                && label != source
            {
                return Err(Error::Invalid(
                    "preserve the state role from its source through its terminal port",
                ));
            }
            if edit
                && (op.role != Role::Value
                    || op.external
                    || op.def.effect != "pure"
                    || op.control.is_some()
                    || name == "weight")
            {
                field.deps.insert(Source::Slot(
                    op.role.clone(),
                    op.def.meaning().to_hex(),
                    if name == "call" {
                        op.words[1]
                    } else {
                        op.words[0]
                    },
                ));
            }
        }
        Ok(out)
    }

    pub(crate) fn trace(&self, edit: bool) -> Result<Vec<Fields>, Error> {
        let mut prior: Vec<Fields> = Vec::with_capacity(self.rows.len());
        let mut tests = HashSet::new();
        let mut scans = HashSet::new();
        for row in &self.rows {
            let fields = match &row.kind {
                Kind::Region(_) => row
                    .links
                    .iter()
                    .flat_map(|&i| prior[i].iter().cloned())
                    .collect(),
                Kind::Op(op) => {
                    match op.def.name.as_str() {
                        "scan" => {
                            scans.insert(row.links[0]);
                        }
                        "while" => {
                            tests.insert(row.links[0]);
                        }
                        _ => (),
                    }
                    self.trace_op(row, op, &prior, edit)?
                }
            };
            prior.push(fields);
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
        prior: &[Fields],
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
            if predicate && (op.ty.tracked() || op.def.effect != "pure") {
                return Err(Error::Invalid(
                    "predicates may only read unrestricted inputs",
                ));
            }
            if op.ty.tracked() && matches!(name, "input" | "param" | "state_in") {
                let mut fields = vec![];
                op.ty.fields(&mut fields);
                for (ty, field) in fields.into_iter().zip(&prior[i]) {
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
            for (t, field) in types.into_iter().zip(&prior[j]) {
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
