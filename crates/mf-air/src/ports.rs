//! The closed signature table for builders and segment decoding. Operations
//! outside this table require an explicit external definition.
use crate::control::outputs;
use crate::lengths::Answer;
use crate::*;

/// Information flow from the closed signature table. It is derived metadata,
/// never a new field in an ordered identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InfoFlow {
    Tokenwise,
    CausalMix,
    ScanState,
    Global,
    Stochastic,
    Opaque,
    DerivedFromRegions,
}

impl Definition {
    pub(crate) fn external_flow(&self) -> InfoFlow {
        // A closed leaf's rule text names its boundary, never a flow.
        if self.rule.ends_with(" elementwise") {
            InfoFlow::Tokenwise
        } else {
            InfoFlow::Opaque
        }
    }
}

impl Op {
    pub fn info_flow(&self) -> InfoFlow {
        use InfoFlow::*;
        if self.external {
            return self.def.external_flow();
        }
        registry::entry(&self.def.name, self.def.version.into()).map_or(Opaque, |e| e.flow)
    }
}

pub(crate) fn same<'a, 'b>(
    a: impl IntoIterator<Item = &'a Type>,
    b: impl IntoIterator<Item = &'b Type>,
) -> bool {
    same_by(a, b, &|a, b| Answer::plain(a.compatible(b))) == Answer::Yes(())
}
pub(crate) fn same_by<'a, 'b>(
    a: impl IntoIterator<Item = &'a Type>,
    b: impl IntoIterator<Item = &'b Type>,
    same: &impl Fn(&Type, &Type) -> Answer,
) -> Answer {
    let (a, b): (Vec<_>, Vec<_>) = (a.into_iter().collect(), b.into_iter().collect());
    if a.len() != b.len() {
        return Answer::No;
    }
    Answer::all(a.into_iter().zip(b).map(|(a, b)| same(a, b)))
}
pub(crate) fn marker(ty: &Type) -> bool {
    matches!(ty, Type::Tensor(_,dims) if dims==&[Dim::Lit(u32::MAX)] && *ty==Type::f32([Dim::Lit(u32::MAX)]))
}
pub(crate) const MARKER: Error = Error::Invalid("use the legacy marker only at aggregate ports");
/// A legacy aggregate has no scalar value or independently typed fields.
pub(crate) fn unreserved(ty: &Type) -> Result<(), Error> {
    if marker(ty) {
        return Err(MARKER);
    }
    Ok(())
}
fn numeric(t: &Type) -> bool {
    matches!(t,Type::Tensor(p,_)|Type::Scalar(p) if p.requested!=DType::Bool)
}
fn ordinary(t: &Type) -> bool {
    !t.linear() && !t.contains_state()
}
fn word(t: &Type) -> bool {
    t.compatible(&Type::f32([Dim::Lit(1)]))
}
fn state_role(op: &Op) -> bool {
    matches!(&op.role,Role::State(s) if !s.is_empty())
}

// The legacy tuple marker encodes no arity. Only the demonstrated homogeneous
// signature binds its width in the rule bytes already committed by M(op).
fn external(op: &Op, args: &[&Type]) -> Result<(), Error> {
    let d = &op.def;
    let n = d.external_outputs.ok_or(Error::Binding)?;
    if n == 0
        || op.control.is_some()
        || op.ty.contains_state()
        || args.iter().any(|t| t.contains_state() || t.contains_key())
        || op.ty.contains_key()
    {
        return Err(Error::Binding);
    }
    if let Some(boundary) = &op.opaque {
        // The original declaration and ABI are checked separately. These
        // are the resolved input types, including graph-wide constraints.
        if !same(&boundary.inputs, args.iter().copied()) {
            return Err(Error::Binding);
        }
    } else if d.rule == "declared signature" {
        // The historical unary payload observer predates written port lists.
        // Bind the entire definition, including the reference and both defaults.
        if d.name != "test.payload_observer"
            || d.version != 1
            || n != 1
            || d.reference != crate::meaning::derive("w1 worker artifact", &[&17u32.to_le_bytes()])
            || d.effect != "pure"
            || d.respects_nan
            || d.numerics != Numerics::Opaque
            || !d.commutative_operands.is_empty()
            || !matches!(args,[a] if word(a))
            || !word(&op.ty)
        {
            return Err(Error::Binding);
        }
    } else {
        let (input, result) = d
            .rule
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(") elementwise"))
            .and_then(|s| s.split_once(")->("))
            .ok_or(Error::Binding)?;
        let rank_zero = result.starts_with("f32[]");
        let field = if rank_zero { "f32[]" } else { "f32" };
        let matches_field = |t: &Type| {
            if rank_zero {
                t == &Type::f32([])
            } else {
                word(t)
            }
        };
        let fields = |s: &str| {
            if s.is_empty() {
                return Some(0);
            }
            s.split(',')
                .all(|v| v == field)
                .then(|| s.split(',').count())
        };
        if fields(input) != Some(args.len())
            || fields(result) != Some(n)
            || !args.iter().all(|a| matches_field(a))
            || (marker(&op.ty) && rank_zero)
            || (!marker(&op.ty) && !outputs(&op.ty).iter().all(matches_field))
        {
            return Err(Error::Binding);
        }
    }
    if !marker(&op.ty) && outputs(&op.ty).len() != n {
        return Err(Error::Binding);
    }
    Ok(())
}
impl AirBuilder {
    fn projection(&self, producer: usize, index: usize, ty: &Type) -> Result<bool, Error> {
        let prior = &self.rows[producer];
        let Kind::Op(op) = &prior.kind else {
            return Ok(false);
        };
        if let Type::Tuple(ts) = &op.ty {
            return Ok(ts.get(index).is_some_and(|t| t.compatible(ty)));
        }
        if !marker(&op.ty) {
            return Ok(false);
        }
        Ok(match op.def.name.as_str() {
            "scan" | "while" => self
                .signature(prior.links[prior.regions - 1])?
                .1
                .get(index)
                .is_some_and(|p| p.compatible(ty)),
            "tuple" => prior
                .links
                .get(index)
                .is_some_and(|&i| self.value_type(i).is_ok_and(|t| t.compatible(ty))),
            _ => op.def.external_outputs.is_some_and(|n| index < n) && word(ty),
        })
    }

    pub(crate) fn check_ports(
        &self,
        row: &Row,
        op: &Op,
        args: &[&Type],
        ranges: &mut crate::validate::Ranges,
        declared: &crate::validate::Declared,
    ) -> Result<(), Error> {
        let (children, inputs) = row.links.split_at(row.regions);
        let d = &op.def;
        let ty = &op.ty;
        let results = outputs(ty);
        let name = d.name.as_str();
        if op.external != d.external_outputs.is_some() {
            return Err(Error::Binding);
        }
        // Name and version decide, whatever the policy fields of the definition say.
        if let Some(e) = registry::entry(name, d.version.into()) {
            let [first, second] = op.words;
            // The setting is the first word and the second is 0. A region
            // instance has the opposite order.
            let instance = e.setting == "instance number";
            // The original profile uses word two for named mechanism instances.
            let slot = e.check == "core" && matches!(op.role, Role::Mechanism(_));
            if (first != 0 && (instance || e.setting == "0")) || (second != 0 && !instance && !slot)
            {
                return Err(Error::Invalid("SettingInvalid"));
            }
        }
        if d.commutative_operands
            .iter()
            .any(|&(a, b)| a == b || usize::from(a.max(b)) >= args.len())
        {
            return Err(Error::Invalid("select two distinct operand ports"));
        }
        // Only a projection may read a legacy aggregate, never another one.
        if name != "proj" {
            args.iter().try_for_each(|t| unreserved(t))?
        }
        if !op.external && !matches!(name, "tuple" | "scan" | "while") {
            unreserved(ty)?
        }
        let simple = children.is_empty() && op.control.is_none();
        let value = ordinary(ty) && args.iter().all(|t| ordinary(t));
        let pure = d.effect == "pure";
        let keyed = d.effect == "explicit-key";
        // The inventory has one block function. The other schemes have only the
        // form of their key.
        if matches!(name, "rng_split" | "fold_in")
            && matches!(args.first(), Some(Type::Key(scheme, _)) if scheme != "threefry2x32")
        {
            return Err(Error::Invalid(
                "only threefry2x32 keys have a registered block function, use a threefry2x32 key",
            ));
        }
        if let Some(e) = registry::entry(name, d.version.into())
            && e.check != "core"
        {
            if !simple || op.external || op.opaque.is_some() {
                return Err(Error::Binding);
            }
            return e.check_tensor(op, args, declared);
        }
        let valid = match name {
            "input" => simple && pure && args.is_empty() && !ty.contains_state(),
            "param" => simple && pure && args.is_empty(),
            "const" | "weight" => {
                if name == "const" && matches!(ty,Type::Tuple(parts) if !parts.is_empty()) {
                    return Err(Error::Invalid(
                        "construct aggregates from typed tuple operands",
                    ));
                }
                if name == "const"
                    && let Type::Tensor(p, _) | Type::Scalar(p) = ty
                {
                    let bits = p.requested.bits();
                    if (bits < 32 && op.words[0] >> bits != 0) || bits > 32 || op.words[1] != 0 {
                        return Err(Error::Invalid("SettingInvalid"));
                    }
                }
                simple && pure && args.is_empty() && value
            }
            "state_in" => {
                simple
                    && pure
                    && args.is_empty()
                    && matches!(ty,Type::State(t) if ordinary(t))
                    && state_role(op)
            }
            "state_out" => {
                let (Some(Control::State { delay }), Type::State(inner)) = (&op.control, ty) else {
                    return Err(Error::Invalid("declare a state port"));
                };
                if *delay == 0 {
                    return Err(Error::Invalid("feedback requires positive delay"));
                }
                if !args.first().is_some_and(|a| a.compatible(ty)) {
                    return Err(Error::Invalid("supply the prior state carry"));
                }
                if !args.get(1).is_some_and(|a| a.compatible(inner)) {
                    return Err(Error::Invalid("match the reset shape to the state"));
                }
                pure && children.is_empty() && args.len() == 2 && state_role(op) && ordinary(inner)
            }
            "add" | "mul" | "sub" | "div" => {
                simple
                    && pure
                    && numeric(ty)
                    && args.len() == 2
                    && args.iter().all(|a| ty.compatible(a))
            }
            "neg" | "square" => {
                simple && pure && numeric(ty) && matches!(args,[x] if ty.compatible(x))
            }
            "bitcast" => {
                simple
                    && pure
                    && !d.respects_nan
                    && numeric(ty)
                    && matches!(args,[x] if ty.compatible(x))
            }
            "lt" | "ge" => {
                crate::tensor::comparison(ty, args)?;
                simple && pure
            }
            "where" => {
                crate::tensor::selection(ty, args)?;
                simple && pure
            }
            "tuple" => {
                simple
                    && pure
                    && match ty {
                        Type::Tuple(ts) => same(ts, args.iter().copied()),
                        _ => {
                            marker(ty)
                                && value
                                && !args.is_empty()
                                && args.iter().all(|a| matches!(a, Type::Tensor(..)))
                        }
                    }
            }
            "proj" => {
                simple
                    && pure
                    && inputs.len() == 1
                    && self.projection(inputs[0], op.words[0] as usize, ty)?
            }
            "call" | "cond" | "while" | "scan" => {
                pure && self.region_ports(op, children, args, results, ranges, declared)?
            }
            "emit" => {
                simple
                    && d.effect.starts_with("visible(")
                    && !ty.contains_key()
                    && !ty.contains_state()
                    && !args.iter().any(|a| a.contains_key() || a.contains_state())
            }
            "fault" => {
                simple
                    && !pure
                    && !keyed
                    && !ty.contains_key()
                    && !ty.contains_state()
                    && !args.iter().any(|a| a.contains_key() || a.contains_state())
            }
            "rng_split" => {
                simple
                    && keyed
                    && matches!(args, [Type::Key(..)])
                    && matches!(ty,Type::Tuple(ts) if !ts.is_empty() && ts.len()==op.words[0] as usize && ts.iter().all(|t|t==args[0]))
            }
            "fold_in" => {
                simple
                    && keyed
                    && matches!(args,[Type::Key(..), Type::Scalar(Precision{requested:DType::U32,floor:None,unit:None})] if ty==args[0])
            }
            "rng_bits" | "bernoulli" | "sample" => {
                keyed
                    && children.is_empty()
                    && matches!(&op.control,Some(Control::Random{stream}) if !stream.is_empty())
                    && matches!(args,[Type::Key(..),rest @ ..] if rest.iter().all(|t|ordinary(t)) && (name=="sample" || rest.is_empty()))
                    && matches!(ty, Type::Scalar(_) | Type::Tensor(..))
            }
            _ if op.external && children.is_empty() => return external(op, args),
            _ => return Err(Error::Binding),
        };
        if op.external || op.opaque.is_some() {
            return Err(Error::Binding);
        }
        if !valid && name == "cond" {
            return Err(Error::Invalid("branch join: incompatible ports"));
        }
        if !valid {
            return Err(Error::Invalid(
                "match operand types, arity and result ports",
            ));
        }
        Ok(())
    }

    fn region_ports(
        &self,
        op: &Op,
        children: &[usize],
        args: &[&Type],
        results: &[Type],
        ranges: &mut crate::validate::Ranges,
        declared: &crate::validate::Declared,
    ) -> Result<bool, Error> {
        let fixed = |params: &[Type]| same(params, args.iter().copied());
        let yielded = |ys: &[&Type]| same(ys.iter().copied(), results);
        let legacy = marker(&op.ty)
            && args.iter().all(|a| {
                matches!(
                    a,
                    Type::Tensor(
                        Precision {
                            requested: DType::F32,
                            floor: None,
                            unit: None
                        },
                        _
                    )
                )
            });
        Ok(match (op.def.name.as_str(), &op.control, children) {
            ("call", None, [r]) => {
                let (p, y) = self.signature(*r)?;
                fixed(p) && yielded(&y) && !p.iter().any(Type::contains_state)
            }
            ("cond", Some(Control::Cond), [a, b]) => {
                let (pa, ya) = self.signature(*a)?;
                let (pb, yb) = self.signature(*b)?;
                args.first() == Some(&&Type::boolean())
                    && same(pa, pb)
                    && same(pa, args[1..].iter().copied())
                    && yielded(&ya)
                    && yielded(&yb)
                    && !pa.iter().any(Type::contains_state)
            }
            ("while", control, [test, body]) => {
                let (p, y) = self.signature(*body)?;
                let (q, z) = self.signature(*test)?;
                if p.is_empty() || !fixed(p) || !fixed(q) || p.iter().any(Type::contains_state) {
                    return Ok(false);
                }
                match control {
                    Some(Control::While { carry, .. }) => {
                        *carry > 0
                            && *carry <= p.len()
                            && z == [&Type::boolean()]
                            && yielded(&y)
                            && same(&p[..*carry], results)
                            && !p[*carry..].iter().any(Type::linear)
                    }
                    None => {
                        legacy
                            && same(p, y.iter().copied())
                            && z.len() == 1
                            && word(z[0])
                            && matches!(&self.rows[self.rows[*test].links[0]].kind,Kind::Op(test) if matches!(test.def.name.as_str(),"lt"|"ge"))
                    }
                    _ => false,
                }
            }
            ("scan", control, [body]) => {
                let (p, y) = self.signature(*body)?;
                if p.len() != args.len() {
                    return Ok(false);
                }
                match control {
                    Some(Control::Scan {
                        carry, steps, axis, ..
                    }) => {
                        let n = *carry;
                        if n == 0 || n >= p.len() || n > y.len() || y.len() != results.len() {
                            return Ok(false);
                        }
                        for t in &p[..n] {
                            t.check(true, ranges, declared)?
                        }
                        let slice = |tensor: &Type, item: &Type| {
                            if let (Type::Tensor(a, dims), Type::Tensor(b, part)) = (tensor, item) {
                                a == b
                                    && dims.get(*axis).is_some_and(|d| d.equivalent(steps))
                                    && dims.len() == part.len() + 1
                                    && dims
                                        .iter()
                                        .enumerate()
                                        .filter_map(|(i, d)| (i != *axis).then_some(d))
                                        .zip(part)
                                        .all(|(d, e)| d.equivalent(e))
                            } else {
                                false
                            }
                        };
                        same(&p[..n], args[..n].iter().copied())
                            && same(&p[..n], y[..n].iter().copied())
                            && same(&p[..n], &results[..n])
                            && slice(args[n], &p[n])
                            && same(&p[n + 1..], args[n + 1..].iter().copied())
                            && p[n + 1..].iter().all(ordinary)
                            && results[n..].iter().zip(&y[n..]).all(|(a, b)| slice(a, b))
                    }
                    None => {
                        // Original profile: all yields are carries, followed in the input
                        // list by one vector whose elements are represented as f32[1].
                        let n = y.len();
                        legacy
                            && op.words == [0, 0]
                            && n > 0
                            && n < p.len()
                            && same(&p[..n], y.iter().copied())
                            && same(&p[..n], args[..n].iter().copied())
                            && word(&p[n])
                            && matches!(args[n],Type::Tensor(Precision{requested:DType::F32,floor:None,unit:None},dims) if dims.len()==1 && !marker(args[n]))
                            && same(&p[n + 1..], args[n + 1..].iter().copied())
                    }
                    _ => false,
                }
            }
            _ => false,
        })
    }
}
