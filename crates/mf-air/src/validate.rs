//! Validate before allocating a single arena class. All traversal of links is
//! iterative. Dimensions and structured types on the original wire are flat.
use crate::*;
use std::collections::{HashMap, HashSet};

impl Type {
    pub(crate) fn check(&self, require_floor: bool) -> Result<(), Error> {
        match self {
            Type::Scalar(p) | Type::Tensor(p, _) => {
                let selected = p.selected()?;
                if require_floor
                    && selected.floating()
                    && p.floor.is_none()
                    && selected.with_floor(DType::F32)? != selected
                {
                    return Err(Error::Invalid(
                        "declare the floating state or accumulation floor",
                    ));
                }
                if p.unit.as_ref().is_some_and(|s| s.is_empty()) {
                    return Err(Error::Invalid("supply a unit or omit the field"));
                }
                if let Type::Tensor(_, dims) = self {
                    let mut volume = 1usize;
                    let mut ranges = HashMap::new();
                    for d in dims {
                        let mut pending = vec![d];
                        while let Some(part) = pending.pop() {
                            match part {
                                Dim::Var(v) if v.is_empty() => {
                                    return Err(Error::Invalid("name the symbolic dimension"));
                                }
                                Dim::Add(a, b) => pending.extend([&**a, &**b]),
                                Dim::Scale(_, a) | Dim::FloorDiv(a, _) | Dim::Mod(a, _) => {
                                    pending.push(a)
                                }
                                Dim::Product(a, b)
                                    if [a, b]
                                        .iter()
                                        .any(|x| x.min > x.max || x.name.is_empty()) =>
                                {
                                    return Err(Error::Invalid(
                                        "bind each product factor to a finite ordered range",
                                    ));
                                }
                                Dim::Product(a, b) => {
                                    for v in [a, b] {
                                        let range = ranges.entry(&v.name).or_insert((v.min, v.max));
                                        range.0 = range.0.max(v.min);
                                        range.1 = range.1.min(v.max);
                                        if range.0 > range.1 {
                                            return Err(Error::Invalid(
                                                "dimension ranges have no common value",
                                            ));
                                        }
                                    }
                                }
                                _ => (),
                            }
                        }
                        if let Some(n) = d.extent(&Default::default())? {
                            volume = volume
                                .checked_mul(usize::try_from(n).map_err(|_| Error::Limit)?)
                                .ok_or(Error::Limit)?
                        }
                    }
                    volume
                        .checked_mul(usize::from(selected.bits()).div_ceil(8))
                        .ok_or(Error::Limit)?;
                }
            }
            Type::Key(s, v)
                if *v != 1 || !matches!(s.as_str(), "threefry2x32" | "rbg" | "unsafe_rbg") =>
            {
                return Err(Error::Invalid("use a known key schema and version"));
            }
            Type::Token(s) if s.is_empty() => return Err(Error::Invalid("name the token channel")),
            Type::Tuple(ts) => {
                for t in ts {
                    t.check(require_floor)?
                }
            }
            Type::State(t) => t.check(true)?,
            Type::Set(t) | Type::Dist(t) => t.check(require_floor)?,
            _ => (),
        }
        Ok(())
    }
    fn tokens<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Self::Token(c) => out.push(c),
            Self::Tuple(ts) => {
                for t in ts {
                    t.tokens(out)
                }
            }
            _ => (),
        }
    }
}

impl AirBuilder {
    pub fn validate(&self, root: usize) -> Result<(), Error> {
        self.project(root)?.check_graph()
    }

    pub(crate) fn check_graph(&self) -> Result<(), Error> {
        let mut defs = HashMap::new();
        let mut conditions = HashSet::new();
        let mut scans = HashSet::new();
        for (i, row) in self.rows.iter().enumerate() {
            let (children, operands) = row.links.split_at(row.regions);
            let mut args = vec![];
            for &j in operands {
                args.push(self.value_type(j)?)
            }
            for &r in children {
                if !matches!(self.rows[r].kind, Kind::Region(_)) {
                    return Err(Error::Invalid("pass a region on the child port"));
                }
            }
            let Kind::Op(op) = &row.kind else {
                if row.derivative.is_some() || row.regions != 0 {
                    return Err(Error::Invalid("regions may only yield values"));
                }
                if let Kind::Region(params) = &row.kind {
                    for t in params {
                        t.check(false)?
                    }
                }
                continue;
            };
            let d = &op.def;
            let builtin = matches!(
                d.name.as_str(),
                "input"
                    | "param"
                    | "weight"
                    | "const"
                    | "state_in"
                    | "state_out"
                    | "add"
                    | "mul"
                    | "sub"
                    | "div"
                    | "neg"
                    | "square"
                    | "lt"
                    | "ge"
                    | "where"
                    | "call"
                    | "while"
                    | "scan"
                    | "cond"
                    | "tuple"
                    | "proj"
                    | "bitcast"
                    | "emit"
                    | "fault"
                    | "rng_split"
                    | "fold_in"
                    | "rng_bits"
                    | "bernoulli"
                    | "sample"
            );
            if op.external != d.external_outputs.is_some()
                || op.external == builtin
                || d.external_outputs == Some(0)
            {
                return Err(Error::Binding);
            }
            if d.commutative_operands
                .iter()
                .any(|&(a, b)| a == b || usize::from(a.max(b)) >= args.len())
            {
                return Err(Error::Invalid("select two distinct operand ports"));
            }
            if d.name.is_empty() || d.rule.is_empty() || d.effect.is_empty() {
                return Err(Error::Invalid(
                    "supply the operation name, type rule and effects",
                ));
            }
            if let Some(old) = defs.insert((&d.name, d.version), d) {
                old.check_registration(d)?
            }
            op.ty.check(
                matches!(op.role, Role::State(_) | Role::Decay | Role::RuleState)
                    || matches!(d.numerics, Numerics::Reduction(_) | Numerics::Softmax),
            )?;
            resources(op, &args)?;
            if d.name == "bitcast" && d.respects_nan {
                return Err(Error::Invalid("bitcast observes payloads"));
            }
            if op.control.is_none() && op.opaque.is_none() && !op.external {
                let valid = match (d.name.as_str(), children) {
                    ("input" | "param" | "weight" | "const" | "state_in", []) => args.is_empty(),
                    ("add" | "mul" | "sub" | "div", []) => {
                        args.len() == 2 && args.iter().all(|t| t.compatible(&op.ty))
                    }
                    ("square" | "neg", []) => args.len() == 1 && args[0].compatible(&op.ty),
                    ("lt" | "ge", []) => {
                        args.len() == 2
                            && args[0].compatible(args[1])
                            && (op.ty == Type::boolean() || op.ty.compatible(args[0]))
                    }
                    ("where", []) => {
                        args.len() == 3
                            && args[1..].iter().all(|t| t.compatible(&op.ty))
                            && (args[0] == &Type::boolean() || args[0].compatible(&op.ty))
                    }
                    ("call", [r]) => {
                        let (p, y) = self.signature(*r)?;
                        p.iter().eq(args.iter().copied())
                            && y.iter().copied().eq(control::outputs(&op.ty))
                    }
                    ("while", [test, body]) => {
                        conditions.insert(*test);
                        let (p, y) = self.signature(*body)?;
                        let (q, z) = self.signature(*test)?;
                        p == q
                            && p.iter().eq(args.iter().copied())
                            && y == args
                            && !args.iter().any(|a| a.linear())
                            && z.len() == 1
                            && op.ty == Type::f32([Dim::Lit(u32::MAX)])
                    }
                    ("scan", [body]) => {
                        let (p, y) = self.signature(*body)?;
                        p.len() == args.len()
                            && !y.is_empty()
                            && !args.iter().any(|a| a.linear() || a.contains_state())
                            && args.starts_with(&y)
                            && op.ty == Type::f32([Dim::Lit(u32::MAX)])
                    }
                    ("call" | "while" | "scan" | "cond" | "state_out", _) => false,
                    ("tuple", []) => match &op.ty {
                        Type::Tuple(ts) => ts.iter().eq(args.iter().copied()),
                        t => {
                            *t == Type::f32([Dim::Lit(u32::MAX)])
                                && !args.iter().any(|a| a.linear() || a.contains_state())
                        }
                    },
                    ("proj", []) if args.len() == 1 => {
                        let port = op.words[0] as usize;
                        match args[0] {
                            Type::Tuple(ts) => ts.get(port) == Some(&op.ty),
                            t if *t == Type::f32([Dim::Lit(u32::MAX)])
                                && matches!(
                                    op.ty,
                                    Type::Tensor(
                                        Precision {
                                            requested: DType::F32,
                                            floor: None,
                                            unit: None
                                        },
                                        _
                                    )
                                ) =>
                            {
                                let producer = &self.rows[operands[0]];
                                if producer.regions > 0 {
                                    let body = producer.links[producer.regions - 1];
                                    self.signature(body)?.1.get(port) == Some(&&op.ty)
                                } else {
                                    // f32[u32::MAX] is only the legacy tuple marker.
                                    // It carries no width. Recover that from its producer.
                                    matches!(&producer.kind,Kind::Op(def) if
                                        def.def.external_outputs.is_some_and(|n|port<n) ||
                                        def.def.name=="tuple" && producer.links.get(port).is_some_and(|&l| self.value_type(l)==Ok(&op.ty)))
                                }
                            }
                            _ => false,
                        }
                    }
                    ("proj", _) => false,
                    _ => children.is_empty(),
                };
                if !valid {
                    return Err(Error::Invalid(
                        "match operand types, arity and result ports",
                    ));
                }
            }
            if let Some(Control::Scan { .. }) = op.control
                && let [body] = children
            {
                scans.insert(*body);
            }
            if let Some(Control::While { .. }) = op.control
                && let Some(&test) = children.first()
            {
                conditions.insert(test);
            }
            if let Some(c) = &op.control {
                let name = match c {
                    Control::While { .. } => "while",
                    Control::Scan { .. } => "scan",
                    Control::Cond => "cond",
                    Control::State { .. } => "state_out",
                    Control::Random { .. } => &d.name,
                };
                if name != d.name {
                    return Err(Error::Invalid("match the declared control operation"));
                }
            }
            if d.name == "fault" && matches!(d.effect.as_str(), "pure" | "explicit-key") {
                return Err(Error::Invalid("declare and sequence a failing operation"));
            }
            if d.name == "emit" && !d.effect.starts_with("visible(") {
                return Err(Error::Invalid("declare the visible effect channel"));
            }
            if !matches!(d.name.as_str(), "input" | "param" | "tuple" | "proj") {
                let mut incoming = vec![];
                let mut outgoing = vec![];
                for arg in args {
                    arg.tokens(&mut incoming)
                }
                op.ty.tokens(&mut outgoing);
                incoming.sort_unstable();
                outgoing.sort_unstable();
                if let Some(effect) = d.effect.strip_prefix("visible(") {
                    let (channel, _) = effect
                        .split_once(')')
                        .ok_or(Error::Invalid("name the visible channel"))?;
                    if !incoming.contains(&channel) {
                        return Err(Error::Invalid("thread the declared visible channel"));
                    }
                }
                if incoming != outgoing
                    || incoming.windows(2).any(|w| w[0] == w[1])
                    || (!matches!(d.effect.as_str(), "pure" | "explicit-key")
                        && incoming.is_empty())
                {
                    return Err(Error::Invalid("thread each effect token to its successor"));
                }
            }
            if i + 1 == self.rows.len() {
                self.check_scope(&[i], &[], true, false)?
            }
        }
        for (i, r) in self.rows.iter().enumerate() {
            if let Kind::Region(params) = &r.kind {
                if !scans.contains(&i) && params.iter().any(Type::contains_state) {
                    return Err(Error::Invalid("state parameters require a scan carry"));
                }
                self.check_scope(
                    &r.links,
                    params,
                    i + 1 == self.rows.len(),
                    conditions.contains(&i),
                )?;
            }
        }
        self.check_control()?;
        self.check_opaque()
    }

    fn check_scope(
        &self,
        yields: &[usize],
        params: &[Type],
        outer: bool,
        predicate: bool,
    ) -> Result<(), Error> {
        let mut work = yields.to_vec();
        let mut seen = HashSet::new();
        let mut channels = HashSet::new();
        let mut linear_sources = HashSet::new();
        let mut terminals = vec![];
        let mut uses = HashMap::new();
        let mut consume = |j: usize, port: Option<u32>| -> Result<(), Error> {
            if let (Some(i), Type::Tuple(ts)) = (port, self.value_type(j)?)
                && ts.get(i as usize).is_some_and(|t| !t.linear())
            {
                return Ok(());
            }
            if !self.value_type(j)?.linear() {
                return Ok(());
            }
            let used = uses.entry(j).or_insert_with(HashSet::new);
            if used.contains(&None) || (port.is_none() && !used.is_empty()) || !used.insert(port) {
                return Err(Error::Invalid("consume a key or token once per path"));
            }
            Ok(())
        };
        for &v in yields {
            consume(v, None)?;
            self.value_type(v)?.tokens(&mut terminals)
        }
        while let Some(i) = work.pop() {
            if !seen.insert(i) {
                continue;
            }
            let row = &self.rows[i];
            let Kind::Op(op) = &row.kind else {
                return Err(Error::Invalid("yield a value"));
            };
            let name = op.def.name.as_str();
            if name == "param" && params.get(op.words[0] as usize) != Some(&op.ty) {
                return Err(Error::Invalid("bind the parameter by position and type"));
            }
            if !outer && matches!(name, "input" | "state_in") {
                return Err(Error::Invalid("pass free values through region parameters"));
            }
            if op.ty.linear()
                && matches!(name, "input" | "param")
                && !linear_sources.insert((name, op.words[0]))
            {
                return Err(Error::Invalid("do not duplicate an affine input"));
            }
            if predicate && (op.ty.linear() || op.def.effect != "pure") {
                return Err(Error::Invalid(
                    "predicates may only read unrestricted inputs",
                ));
            }
            let mut tokens = vec![];
            op.ty.tokens(&mut tokens);
            channels.extend(tokens);
            // Each projection consumes its selected field. A use of the
            // entire tuple conflicts with any such consumption.
            for &j in &row.links[row.regions..] {
                consume(j, (name == "proj").then_some(op.words[0]))?;
                work.push(j)
            }
        }
        for i in seen {
            let fields = control::outputs(self.value_type(i)?);
            for (idx, t) in fields.iter().enumerate() {
                let mut required = Vec::new();
                t.tokens(&mut required);
                if !required.is_empty()
                    && !uses
                        .get(&i)
                        .is_some_and(|u| u.contains(&None) || u.contains(&Some(idx as u32)))
                {
                    return Err(Error::Invalid("a token successor was dropped"));
                }
            }
        }
        for p in params {
            let mut tokens = vec![];
            p.tokens(&mut tokens);
            if predicate && !tokens.is_empty() {
                return Err(Error::Unsupported("while predicate token transfer"));
            }
            channels.extend(tokens)
        }
        if channels.len() != terminals.len() || !terminals.into_iter().all(|t| channels.remove(t)) {
            return Err(Error::Invalid("return one terminal token per channel"));
        }
        Ok(())
    }
}

impl Type {
    fn contains_key(&self) -> bool {
        match self {
            Type::Key(..) => true,
            Type::Tuple(v) => v.iter().any(Type::contains_key),
            Type::State(t) | Type::Set(t) | Type::Dist(t) => t.contains_key(),
            _ => false,
        }
    }
    pub(crate) fn contains_state(&self) -> bool {
        match self {
            Type::State(_) => true,
            Type::Tuple(v) => v.iter().any(Type::contains_state),
            Type::Set(t) | Type::Dist(t) => t.contains_state(),
            _ => false,
        }
    }
}

fn resources(op: &Op, args: &[&Type]) -> Result<(), Error> {
    let name = op.def.name.as_str();
    let has_key = op.ty.contains_key() || args.iter().any(|t| t.contains_key());
    let structural = matches!(
        name,
        "input" | "param" | "tuple" | "proj" | "call" | "cond" | "while" | "scan"
    );
    let key_ok = match name {
        "rng_split" => {
            matches!(args, [Type::Key(..)])
                && matches!(&op.ty,Type::Tuple(ts) if !ts.is_empty() && ts.len()==op.words[0] as usize && ts.iter().all(|t|t==args[0]))
        }
        "fold_in" => matches!(args,[Type::Key(..),data] if !data.linear() && args[0]==&op.ty),
        "bernoulli" | "rng_bits" | "sample" => {
            matches!(op.control, Some(Control::Random { .. }))
                && matches!(args.first(), Some(Type::Key(..)))
                && !op.ty.contains_key()
                && !args[1..].iter().any(|t| t.contains_key())
        }
        _ => !has_key || structural,
    };
    if !key_ok {
        return Err(Error::Invalid(
            "thread a key of the same scheme and derive only by split or fold_in",
        ));
    }
    if name == "state_in" {
        if !matches!(&op.ty, Type::State(_)) || !matches!(&op.role,Role::State(s) if !s.is_empty())
        {
            return Err(Error::Invalid("state_in requires a named state port"));
        }
    } else if (op.ty.contains_state() || args.iter().any(|t| t.contains_state()))
        && !matches!(name, "state_out" | "param" | "scan" | "proj" | "tuple")
    {
        return Err(Error::Invalid(
            "pass state through state ports or invariant scan carries",
        ));
    }
    Ok(())
}
