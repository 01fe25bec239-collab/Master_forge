//! The writing axis of an autoregressive slot, followed by data flow from
//! the declared operand through every region binding. Lengths are not compared:
//! a feature axis may have the length of the sequence.
use crate::*;
use std::collections::BTreeSet;

const WRITING: Error = Error::Invalid("name the writing axis at a slot port");
const DIRECTION: Error =
    Error::Invalid("run each scan over the writing axis in the writing direction");

/// An axis of one flattened field at a formal position.
type Source = (usize, usize, usize);
/// For each flattened field and each of its axes, the formal axes it follows.
type Value = Vec<Vec<BTreeSet<Source>>>;

/// What a row yields, and each scanned formal axis with its direction. A
/// region keeps the values of its links apart, in terms of its own formals.
#[derive(Default)]
struct Trace {
    value: Value,
    scans: BTreeSet<(Source, bool)>,
}

fn rank(ty: &Type) -> usize {
    match ty {
        Type::Tensor(_, dims) => dims.len(),
        Type::State(t) | Type::Dist(t) | Type::Set(t) => rank(t),
        _ => 0,
    }
}

fn formal(i: usize, ty: &Type) -> Value {
    let mut fields = vec![];
    ty.fields(&mut fields);
    let axes = |(k, t)| (0..rank(t)).map(|a| [(i, k, a)].into()).collect();
    fields.into_iter().enumerate().map(axes).collect()
}

fn follow(actual: &[Value], (i, k, a): Source) -> impl Iterator<Item = Source> {
    let axis = actual.get(i).and_then(|v| v.get(k)?.get(a));
    axis.into_iter().flatten().copied()
}

fn bind(value: &Value, actual: &[Value]) -> Value {
    let axis = |set: &BTreeSet<Source>| set.iter().flat_map(|&s| follow(actual, s)).collect();
    let field = |axes: &Vec<BTreeSet<Source>>| axes.iter().map(axis).collect();
    value.iter().map(field).collect()
}

/// Add the sources of the same field and axis, and report a change.
fn join(into: &mut Value, from: &Value) -> bool {
    let mut grown = false;
    for (a, b) in into.iter_mut().zip(from) {
        for (a, b) in a.iter_mut().zip(b) {
            let before = a.len();
            a.extend(b);
            grown |= a.len() != before;
        }
    }
    grown
}

impl AirBuilder {
    /// An autoregressive part refuses a scan that reads later positions first.
    pub(crate) fn check_writing(&self) -> Result<(), Error> {
        let slots = |row: &Row| matches!(&row.kind, Kind::Op(op) if op.writing().is_some());
        if !self.rows.iter().any(slots) {
            return Ok(());
        }
        let mut prior: Vec<Trace> = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let args = &row.links[row.regions..];
            let Kind::Op(op) = &row.kind else {
                let scans = args.iter().flat_map(|&j| &prior[j].scans);
                prior.push(Trace {
                    value: vec![],
                    scans: scans.copied().collect(),
                });
                continue;
            };
            if let Some(w) = op.writing() {
                let port = args.get(w.port).ok_or(WRITING)?;
                if !matches!(self.value_type(*port)?, Type::Tensor(_, d) if w.axis < d.len()) {
                    return Err(WRITING);
                }
                let mut own = vec![];
                for (i, &j) in args.iter().enumerate() {
                    own.push(formal(i, self.value_type(j)?));
                }
                let scans = self.follow_row(row, op, own, &prior).scans;
                if scans.contains(&((w.port, 0, w.axis), !w.backward)) {
                    return Err(DIRECTION);
                }
            }
            let actual = args.iter().map(|&j| prior[j].value.clone()).collect();
            let mut next = self.follow_row(row, op, actual, &prior);
            next.scans
                .extend(args.iter().flat_map(|&j| &prior[j].scans));
            prior.push(next);
        }
        Ok(())
    }

    /// The effect of one row on the axes of its operands.
    fn follow_row(&self, row: &Row, op: &Op, mut actual: Vec<Value>, prior: &[Trace]) -> Trace {
        let (children, args) = row.links.split_at(row.regions);
        let mut out = Trace::default();
        let mut enter = |region: usize, actual: &[Value]| -> Vec<Value> {
            for &(source, reverse) in &prior[region].scans {
                out.scans
                    .extend(follow(actual, source).map(|s| (s, reverse)));
            }
            let yields = self.rows[region].links.iter();
            yields.map(|&j| bind(&prior[j].value, actual)).collect()
        };
        let results = match (op.def.name.as_str(), &op.control) {
            ("param", _) => vec![formal(op.words[0] as usize, &op.ty)],
            ("tuple", _) => actual,
            ("proj", _) => {
                let port = op.words[0] as usize;
                let start = match self.value_type(args[0]) {
                    Ok(Type::Tuple(fields)) => fields[..port].iter().map(Type::width).sum(),
                    _ => port,
                };
                let end = start + op.ty.width();
                vec![actual[0].get(start..end).unwrap_or_default().to_vec()]
            }
            ("call", _) => enter(children[0], &actual),
            ("cond", _) => {
                let mut yes = enter(children[0], &actual[1..]);
                let no = enter(children[1], &actual[1..]);
                for (a, b) in yes.iter_mut().zip(&no) {
                    join(a, b);
                }
                yes
            }
            ("scan" | "while", control) => {
                let body = *children.last().unwrap();
                // The original form yields its carries alone and runs forward
                // over the vector after them.
                let (carry, over) = match control {
                    Some(Control::Scan {
                        carry,
                        axis,
                        reverse,
                        ..
                    }) => (*carry, Some((*axis, *reverse))),
                    Some(Control::While { carry, .. }) => (*carry, None),
                    _ => (
                        self.rows[body].links.len(),
                        (op.def.name == "scan").then_some((0, false)),
                    ),
                };
                // One step sees the operand without the scanned axis.
                let mut steps = BTreeSet::new();
                if let Some((axis, _)) = over
                    && let Some(field) = actual[carry].first_mut()
                    && axis < field.len()
                {
                    steps = field.remove(axis);
                }
                // A later round reads what an earlier one left in the carry.
                let results = loop {
                    let results = enter(body, &actual);
                    let grown = actual[..carry].iter_mut().zip(&results);
                    if !grown.fold(false, |g, (a, b)| join(a, b) | g) {
                        break results;
                    }
                };
                if let [test, _] = children {
                    enter(*test, &actual);
                }
                if let Some((axis, reverse)) = over {
                    out.scans.extend(steps.iter().map(|&s| (s, reverse)));
                    let stack = |mut value: Value| {
                        for field in &mut value {
                            field.insert(axis.min(field.len()), steps.clone());
                        }
                        value
                    };
                    let ys = results.into_iter().skip(carry).map(stack);
                    actual.truncate(carry);
                    actual.into_iter().chain(ys).collect()
                } else {
                    actual.truncate(carry);
                    actual
                }
            }
            _ => vec![self.follow_leaf(op, &actual)],
        };
        out.value = results.into_iter().flatten().collect();
        out
    }

    fn follow_leaf(&self, op: &Op, actual: &[Value]) -> Value {
        let mut fields = vec![];
        op.ty.fields(&mut fields);
        let mut out: Value = fields
            .iter()
            .map(|t| vec![BTreeSet::new(); rank(t)])
            .collect();
        if op.def.name == "broadcast" {
            let mut source = actual.iter().flatten().flatten();
            for (i, axis) in out.iter_mut().flatten().enumerate() {
                if op.words[0] & (1 << i) == 0 {
                    axis.extend(source.next().into_iter().flatten());
                }
            }
        } else if op.info_flow() == InfoFlow::Tokenwise || op.def.name == "state_out" {
            // Operands have the shape of the result, except a scalar condition.
            for value in actual {
                join(&mut out, value);
            }
        } else {
            // No slot with a writing axis admits another flow, so this only
            // has to be safe: each axis follows every axis of the operands.
            let all: BTreeSet<Source> = actual
                .iter()
                .flatten()
                .flatten()
                .flatten()
                .copied()
                .collect();
            out.iter_mut().flatten().for_each(|axis| axis.extend(&all));
        }
        out
    }
}
