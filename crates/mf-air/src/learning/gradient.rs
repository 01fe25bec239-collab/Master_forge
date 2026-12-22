//! Trace only demanded output ports. A summary belongs to one child output,
//! so sharing a region between calls cannot cross-wire the operands.
use super::*;
use crate::{Control, DType, Dim};

// The last component is selected first, so projections push and tuple
// constructors pop. An empty path demands the value as a whole.
type Port = (usize, Vec<usize>);
type Query = usize; // index of the summary for a region and selection path
// A literal scan segment acts like a region. Its carry outputs come
// from the last iteration, its history outputs from every iteration.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Segment {
    carry: usize,
    steps: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Caller {
    Site(Query, usize, usize),
    Prefix(Query, usize, Segment),
    Parent(Query),
}

enum Task {
    Visit(Query, Port),
    Input(Query, Port),
    Send(Caller, Port),
    Demand(Caller, usize, Port, Option<Segment>),
}

#[derive(Default)]
struct Summary {
    region: usize,
    inputs: BTreeSet<Port>,
    callers: BTreeSet<Caller>,
}

impl Body<'_> {
    pub(super) fn gradients(
        self,
        map: &Occurrences,
        roots: &[Port],
        form: &mut Text,
    ) -> Result<BTreeSet<Port>, Error> {
        use Task::*;
        let mut work = roots
            .iter()
            .cloned()
            .map(|p| Visit(0, p))
            .collect::<Vec<_>>();
        let rows = self.graph.rows();
        let mut visited = BTreeSet::new();
        let mut queries = BTreeMap::new();
        let mut summaries = vec![Summary {
            region: self.root,
            ..Summary::default()
        }];
        while let Some(task) = work.pop() {
            let (query, (i, mut path)) = match task {
                Visit(query, port) => (query, port),
                Input(query, input) => {
                    let summary = &mut summaries[query];
                    if summary.inputs.insert(input.clone()) {
                        work.extend(summary.callers.iter().map(|&c| Send(c, input.clone())));
                    }
                    continue;
                }
                Send(caller, (arg, path)) => {
                    match caller {
                        Caller::Prefix(parent, child, prefix) if arg < prefix.carry => {
                            work.push(Demand(
                                Caller::Parent(parent),
                                child,
                                (arg, path),
                                Some(prefix),
                            ));
                        }
                        Caller::Parent(parent) | Caller::Prefix(parent, ..) => {
                            work.push(Input(parent, (arg, path)));
                        }
                        Caller::Site(parent, call, recurrent) => {
                            let row = &rows[call];
                            let Kind::Op(op) = &row.kind else {
                                return Err(WIRING);
                            };
                            let shift = usize::from(op.def.name == "cond");
                            let at = *row.links.get(row.regions + shift + arg).ok_or(WIRING)?;
                            work.push(Visit(parent, (at, path.clone())));
                            if arg < recurrent {
                                // Unknown trip count: include every possible prior carry.
                                let mut earlier = path;
                                earlier.push(arg);
                                work.push(Visit(parent, (call, earlier)));
                            }
                        }
                    }
                    continue;
                }
                Demand(caller, child, output, segment) => {
                    let key = (child, output.clone(), segment);
                    if let Some(&id) = queries.get(&key) {
                        let summary: &mut Summary = &mut summaries[id];
                        if summary.callers.insert(caller) {
                            work.extend(summary.inputs.iter().map(|p| Send(caller, p.clone())));
                        }
                        continue;
                    }
                    let id = summaries.len();
                    queries.insert(key, id);
                    summaries.push(Summary {
                        region: child,
                        callers: BTreeSet::from([caller]),
                        ..Summary::default()
                    });
                    match segment {
                        Some(Segment { carry, steps: 0 }) => {
                            if output.0 < carry {
                                work.push(Input(id, output));
                            }
                        }
                        Some(Segment { carry, steps }) if steps > 1 => {
                            // Compose exact prefix and suffix transfers. Equal-length
                            // segments reuse the same summary even for very large T.
                            let prefix = Segment {
                                carry,
                                steps: steps / 2,
                            };
                            let suffix = Segment {
                                carry,
                                steps: steps - prefix.steps,
                            };
                            if output.0 >= carry {
                                work.push(Demand(
                                    Caller::Parent(id),
                                    child,
                                    output.clone(),
                                    Some(prefix),
                                ));
                            }
                            work.push(Demand(
                                Caller::Prefix(id, child, prefix),
                                child,
                                output,
                                Some(suffix),
                            ));
                        }
                        _ => {
                            let result = *rows[child].links.get(output.0).ok_or(WIRING)?;
                            work.push(Visit(id, (result, output.1)));
                        }
                    }
                    continue;
                }
            };
            if !visited.insert((query, i, path.clone())) {
                continue;
            }
            let row = &rows[i];
            let Kind::Op(op) = &row.kind else {
                return Err(WIRING);
            };
            let name = op.def.name.as_str();
            let entry = registry::entry(name, op.def.version.into()).ok_or(DERIVATIVE)?;
            entry.definition.check_registration(&op.def)?;
            let (children, args) = row.links.split_at(row.regions);
            match name {
                "param" => {
                    let input = (op.words[0] as usize, path);
                    work.push(Input(query, input));
                    continue;
                }
                "proj" => {
                    path.push(op.words[0] as usize);
                    work.push(Visit(query, (args[0], path)));
                    continue;
                }
                "tuple" => {
                    if let Some(port) = path.pop() {
                        work.push(Visit(query, (*args.get(port).ok_or(WIRING)?, path)));
                    } else {
                        work.extend(args.iter().map(|&a| Visit(query, (a, Vec::new()))));
                    }
                    continue;
                }
                "const" => continue,
                _ => (),
            }
            match entry.derivative {
                "none" => return Err(DERIVATIVE),
                "zero" => continue,
                "yes for float to float, else none" => {
                    if !floating(&op.ty) || !floating(self.graph.value_type(args[0])?) {
                        return Err(DERIVATIVE);
                    }
                }
                "yes for a and b, none for c" => {
                    work.extend(args[1..].iter().map(|&a| Visit(query, (a, path.clone()))));
                    continue;
                }
                "read from the region" if !children.is_empty() && row.derivative.is_none() => {
                    // Calls expose the child yields as their outer ports.
                    // Keep the rest of the selection in the summary key.
                    if path.is_empty() && matches!(op.ty, Type::Tuple(_)) {
                        let body = *children.last().ok_or(WIRING)?;
                        work.extend(
                            (0..rows[body].links.len()).map(|j| Visit(query, (i, vec![j]))),
                        );
                        continue;
                    }
                    let port = path.pop().unwrap_or(0);
                    let (recurrent, segment) = self.loop_transfer(op, children, args)?;
                    if port < recurrent {
                        work.push(Visit(query, (*args.get(port).ok_or(WIRING)?, path.clone())));
                    }
                    for &child in &children[usize::from(name == "while")..] {
                        work.push(Demand(
                            Caller::Site(query, i, recurrent),
                            child,
                            (port, path.clone()),
                            segment,
                        ));
                    }
                    continue;
                }
                "yes for b != 0" | "yes for x > 0" => {
                    let operand = args[usize::from(name == "div")];
                    let Kind::Op(value) = &rows[operand].kind else {
                        return Err(WIRING);
                    };
                    if value.def.name == "const" {
                        if !in_domain(value, name == "sqrt") {
                            return Err(DERIVATIVE);
                        }
                    } else {
                        let local = map.regions[&summaries[query].region][&i];
                        form.append(format_args!(
                            " unresolved derivative at {name} {local}: {}",
                            entry.derivative
                        ))?;
                    }
                }
                "read from the region" | "pass-through" | "yes" | "identity" => (),
                _ => return Err(DERIVATIVE),
            }
            work.extend(args.iter().map(|&arg| Visit(query, (arg, Vec::new()))));
        }
        Ok(summaries.swap_remove(0).inputs)
    }

    // A literal scan is composed exactly. For an unknown trip count, each
    // carried port may come from the initial value or an earlier iteration.
    fn loop_transfer(
        self,
        op: &crate::Op,
        children: &[usize],
        args: &[usize],
    ) -> Result<(usize, Option<Segment>), Error> {
        let (carry, steps) = match (&op.control, op.def.name.as_str()) {
            (Some(Control::Scan { carry, steps, .. }), _) => (*carry, Some(steps)),
            (Some(Control::While { carry, .. }), _) => (*carry, None),
            (None, "scan" | "while") => {
                // In the original validated signature every body yield is
                // carried. The following scan input is a rank-one sequence.
                let body = *children.last().ok_or(WIRING)?;
                let n = self.graph.rows()[body].links.len();
                let steps = if op.def.name == "scan" {
                    let Type::Tensor(_, dims) =
                        self.graph.value_type(*args.get(n).ok_or(WIRING)?)?
                    else {
                        return Err(WIRING);
                    };
                    Some(dims.first().ok_or(WIRING)?)
                } else {
                    None
                };
                (n, steps)
            }
            _ => (0, None),
        };
        Ok(match steps {
            Some(Dim::Lit(steps)) => (
                0,
                Some(Segment {
                    carry,
                    steps: *steps,
                }),
            ),
            _ => (carry, None),
        })
    }
}

fn in_domain(value: &crate::Op, positive: bool) -> bool {
    let (Type::Scalar(p) | Type::Tensor(p, _)) = &value.ty else {
        return false;
    };
    let bits = value.words[0];
    if !p.requested.floating() {
        return !positive && bits != 0;
    }
    let sign = 1u32 << (p.requested.bits() - 1);
    let magnitude = bits & (sign - 1);
    if magnitude == 0 {
        return false;
    }
    if !positive {
        return true;
    }
    let max = match p.requested {
        DType::F8E4M3 => 0x7e,
        DType::F8E5M2 => 0x7c,
        DType::F16 => 0x7c00,
        DType::BF16 => 0x7f80,
        DType::F32 => 0x7f800000,
        _ => return false,
    };
    bits <= max
}
