//! Trace only demanded output ports. A summary belongs to one child output,
//! so sharing a region between calls cannot cross-wire the operands.
use super::*;
use crate::{Control, DType};

// The last component is selected first, so projections push and tuple
// constructors pop. An empty path demands the value as a whole.
type Port = (usize, Vec<usize>);
type Query = usize; // index of the summary for a region and selection path
#[derive(Default)]
struct Summary {
    inputs: BTreeSet<Port>,
    callers: BTreeSet<(Query, usize)>,
}

impl Body<'_> {
    pub(super) fn gradients(
        self,
        roots: &[Port],
        form: &mut Text,
    ) -> Result<BTreeSet<Port>, Error> {
        let mut work = roots.iter().cloned().map(|p| (0, p)).collect::<Vec<_>>();
        let rows = self.graph.rows();
        let mut visited = BTreeSet::new();
        let mut queries = BTreeMap::new();
        let mut summaries = vec![Summary::default()];
        let forward = |work: &mut Vec<(Query, Port)>,
                       (parent, call): (Query, usize),
                       (arg, path): &Port|
         -> Result<(), Error> {
            let arg = *arg;
            let row = &rows[call];
            let Kind::Op(op) = &row.kind else {
                return Err(WIRING);
            };
            let shift = usize::from(op.def.name == "cond");
            let at = *row.links.get(row.regions + shift + arg).ok_or(WIRING)?;
            work.push((parent, (at, path.clone())));
            if arg < carry(&op.control) {
                // A loop input can come from an earlier iteration.
                let mut selection = path.clone();
                selection.push(arg);
                work.push((parent, (call, selection)));
            }
            Ok(())
        };
        while let Some((query, (i, mut path))) = work.pop() {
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
                    let summary = &mut summaries[query];
                    if summary.inputs.insert(input.clone()) {
                        for &caller in &summary.callers {
                            forward(&mut work, caller, &input)?
                        }
                    }
                    continue;
                }
                "proj" => {
                    path.push(op.words[0] as usize);
                    work.push((query, (args[0], path)));
                    continue;
                }
                "tuple" => {
                    if let Some(port) = path.pop() {
                        work.push((query, (*args.get(port).ok_or(WIRING)?, path)));
                    } else {
                        work.extend(args.iter().map(|&a| (query, (a, Vec::new()))));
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
                    work.extend(args[1..].iter().map(|&a| (query, (a, path.clone()))));
                    continue;
                }
                "read from the region" if !children.is_empty() && row.derivative.is_none() => {
                    // Calls expose the child yields as their outer ports.
                    // Keep the rest of the selection in the summary key.
                    if path.is_empty() && matches!(op.ty, Type::Tuple(_)) {
                        let body = *children.last().ok_or(WIRING)?;
                        work.extend((0..rows[body].links.len()).map(|j| (query, (i, vec![j]))));
                        continue;
                    }
                    let port = path.pop().unwrap_or(0);
                    if port < carry(&op.control) {
                        work.push((query, (*args.get(port).ok_or(WIRING)?, path.clone())));
                    }
                    for &child in &children[usize::from(name == "while")..] {
                        let key = (child, port, path.clone());
                        let target = *queries.entry(key).or_insert_with(|| {
                            summaries.push(Summary::default());
                            summaries.len() - 1
                        });
                        let summary = &mut summaries[target];
                        let caller = (query, i);
                        if summary.callers.insert(caller) {
                            for p in &summary.inputs {
                                forward(&mut work, caller, p)?
                            }
                            let result = *rows[child].links.get(port).ok_or(WIRING)?;
                            work.push((target, (result, path.clone())));
                        }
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
                        form.append(format_args!(
                            " unresolved derivative at {i}: {}",
                            entry.derivative
                        ))?;
                    }
                }
                "read from the region" | "pass-through" | "yes" | "identity" => (),
                _ => return Err(DERIVATIVE),
            }
            work.extend(args.iter().map(|&arg| (query, (arg, Vec::new()))));
        }
        Ok(summaries.swap_remove(0).inputs)
    }
}

fn carry(control: &Option<Control>) -> usize {
    match control {
        Some(Control::Scan { carry, .. } | Control::While { carry, .. }) => *carry,
        _ => 0,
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
