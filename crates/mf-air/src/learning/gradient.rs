//! Trace only demanded output ports. A summary belongs to one child output,
//! so sharing a region between calls cannot cross-wire the operands.
use super::*;
use crate::{Control, DType};

type Port = (usize, usize);
type Query = (usize, usize); // region and demanded output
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
        let entry = (self.root, usize::MAX);
        let rows = self.graph.rows();
        let mut work = roots.iter().map(|&p| (entry, p)).collect::<Vec<_>>();
        let mut visited = BTreeSet::new();
        let mut queries = BTreeMap::<Query, Summary>::new();
        let forward = |work: &mut Vec<(Query, Port)>,
                       (parent, call): (Query, usize),
                       (arg, port): Port|
         -> Result<(), Error> {
            let row = &rows[call];
            let Kind::Op(op) = &row.kind else {
                return Err(WIRING);
            };
            let shift = usize::from(op.def.name == "cond");
            let at = *row.links.get(row.regions + shift + arg).ok_or(WIRING)?;
            work.push((parent, (at, port)));
            if arg < carry(&op.control) {
                // A loop input can come from an earlier iteration.
                work.push((parent, (call, arg)));
            }
            Ok(())
        };
        while let Some((query, (i, port))) = work.pop() {
            if !visited.insert((query, i, port)) {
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
                    let input = (op.words[0] as usize, port);
                    let summary = queries.entry(query).or_default();
                    if summary.inputs.insert(input) {
                        for &caller in &summary.callers {
                            forward(&mut work, caller, input)?
                        }
                    }
                    continue;
                }
                "proj" => {
                    work.push((query, (args[0], op.words[0] as usize)));
                    continue;
                }
                "tuple" => {
                    work.push((query, (*args.get(port).ok_or(WIRING)?, 0)));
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
                    work.extend(args[1..].iter().map(|&a| (query, (a, port))));
                    continue;
                }
                "read from the region" if !children.is_empty() && row.derivative.is_none() => {
                    if port < carry(&op.control) {
                        work.push((query, (*args.get(port).ok_or(WIRING)?, 0)));
                    }
                    for &child in &children[usize::from(name == "while")..] {
                        let key = (child, port);
                        let summary = queries.entry(key).or_default();
                        let caller = (query, i);
                        if summary.callers.insert(caller) {
                            for &p in &summary.inputs {
                                forward(&mut work, caller, p)?
                            }
                            let yields = &rows[child].links;
                            let result = *yields.get(port).ok_or(WIRING)?;
                            work.push((key, (result, 0)));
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
            work.extend(args.iter().map(|&arg| (query, (arg, 0))));
        }
        Ok(queries.remove(&entry).unwrap_or_default().inputs)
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
