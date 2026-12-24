//! Shape rules for inventory operations. Packed settings are checked before
//! operand arity or compatibility. Never infer a broadcast from equal volumes.
use crate::lengths::Answer;
use crate::validate::Declared;
use crate::{DType, Dim, Error, Op, Precision, Type, registry::Entry};
use Error::Invalid;

const SETTING: Error = Invalid("SettingInvalid");
const SHAPE: Error = Invalid("ShapeMismatch");
const ORDER: Error =
    Invalid("lt and ge need an order, which Boolean operands lack, compare numbers");
const FLOATS: Error =
    Invalid("a reduction takes floats only, convert an integer operand to a float first");
const ARRAYS: Error = Invalid(
    "where chooses between elements of arrays, not whole tuple or opaque values, apply it to each array",
);

fn tensor(t: &Type) -> Result<(&Precision, &[Dim]), Error> {
    match t {
        Type::Tensor(p, d) => Ok((p, d)),
        Type::Scalar(p) => Ok((p, &[])),
        _ => Err(SHAPE),
    }
}
/// A number of elements: a number, and the sizes that depend on a length, without the
/// numbers that divide them. Without an answer whether it is empty the sizes stay, and
/// `open` is set.
fn volume(dims: &[Dim], declared: &Declared, open: &mut bool) -> Result<(i128, Vec<Dim>), Error> {
    let zero = declared.zero(dims);
    *open |= zero == Answer::Unknown;
    let empty = match zero {
        Answer::Yes(()) => true,
        Answer::No | Answer::Unknown => false,
    };
    let (mut known, mut symbolic) = (vec![], vec![]);
    for d in dims {
        match d.extent(&Default::default())? {
            Some(k) => known.push(i128::from(k)),
            None => symbolic.push(d),
        }
    }
    if empty {
        return Ok((0, vec![]));
    }
    let Some(n) = known.iter().try_fold(1i128, |n, &k| n.checked_mul(k)) else {
        // Above 128 bits the numbers stay sizes too.
        return Ok((1, dims.to_vec()));
    };
    let (numbers, parts): (Vec<_>, Vec<_>) = symbolic.iter().map(|d| d.apart()).unzip();
    // All or none of them, so that the order of the sizes does not matter.
    let all = numbers.iter().try_fold(n, |n, &k| n.checked_mul(k.into()));
    Ok(match all {
        Some(n) => (n, parts),
        None => (n, symbolic.into_iter().cloned().collect()),
    })
}
fn equal(a: &[Dim], b: &[Dim]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(i, j)| i.equivalent(j))
}
fn boolean(p: &Precision) -> bool {
    p.requested == DType::Bool && p.floor.is_none() && p.unit.is_none()
}
/// `lt` and `ge` give one answer for each pair of elements: a Boolean, or a
/// float that is 1 or 0. An integer result has no meaning in the inventory.
pub(crate) fn comparison(ty: &Type, args: &[&Type]) -> Result<(), Error> {
    let [a, b] = args else { return Err(SHAPE) };
    let ((p, x), (q, y)) = (tensor(a)?, tensor(ty)?);
    if p.requested == DType::Bool {
        return Err(ORDER);
    }
    if a.compatible(b) && equal(x, y) && (boolean(q) || q.requested.floating() && p.unit == q.unit)
    {
        Ok(())
    } else {
        Err(SHAPE)
    }
}
/// `where` takes a Boolean or a float condition, which is true if it is not
/// zero. It has the shape of the values, or is one scalar for all of them.
pub(crate) fn selection(ty: &Type, args: &[&Type]) -> Result<(), Error> {
    let [c, a, b] = args else { return Err(SHAPE) };
    let (_, y) = tensor(ty).map_err(|_| ARRAYS)?;
    let (p, x) = tensor(c)?;
    if (x.is_empty() || equal(x, y))
        && (boolean(p) || p.requested.floating())
        && a.compatible(ty)
        && b.compatible(ty)
    {
        Ok(())
    } else {
        Err(SHAPE)
    }
}
fn filled(op: &Op, from: &Type, declared: &Declared) -> Result<(), Error> {
    for axis in occupied(op, from) {
        match declared.zero([axis]) {
            Answer::Yes(()) => return Err(Invalid("EmptyAxis")),
            Answer::No => (),
            Answer::Unknown => return Err(Error::Limit),
        }
    }
    Ok(())
}
/// The axes of the first operand that this operation needs to have an element.
pub(crate) fn occupied<'a>(op: &Op, from: &'a Type) -> Vec<&'a Dim> {
    let entry = crate::registry::entry(&op.def.name, op.def.version.into());
    let (Some(entry), Ok((_, dims))) = (entry, tensor(from)) else {
        return vec![];
    };
    let word = op.words[0] as usize;
    let needed = |axis: &usize| match entry.check {
        "shift" => *axis == word & 255,
        "reduce" => *axis < 32 && word >> axis & 1 == 1,
        _ => false,
    };
    let axes = dims.iter().enumerate().filter(|(axis, _)| needed(axis));
    axes.map(|(_, d)| d).collect()
}
fn fits(word: u32, bits: usize) -> bool {
    bits >= 32 || word >> bits == 0
}

impl Entry {
    pub(crate) fn check_tensor(
        &self,
        op: &Op,
        args: &[&Type],
        declared: &Declared,
    ) -> Result<(), Error> {
        self.definition.check_registration(&op.def)?;
        let w = op.words[0];
        let (_, out) = tensor(&op.ty)?;
        let rank = out.len();
        let new = w & 0xffff;
        let stretch = w >> 16;
        if match self.check {
            "expand" => rank > 16 || !fits(new | stretch, rank) || new & stretch != 0,
            "permute" => rank > 8 || !fits(w, 4 * rank),
            "reduce" | "reduce-start" | "shift" => false,
            _ => w != 0,
        } {
            return Err(SETTING);
        }
        let arity = match self.check {
            "contract" => 3,
            "reduce-start" => 2,
            _ => 1,
        };
        if args.len() != arity {
            return Err(SHAPE);
        }
        let (p, x) = tensor(args[0])?;
        let (q, _) = tensor(&op.ty)?;
        if self.check != "cast" && p != q
            || matches!(args[0], Type::Scalar(_)) != matches!(op.ty, Type::Scalar(_))
        {
            return Err(SHAPE);
        }
        let valid = match self.check {
            "float" => p.requested.floating() && equal(x, out),
            "copy" => equal(x, out),
            "cast" => {
                p.requested != DType::Bool
                    && q.requested != DType::Bool
                    && p.unit == q.unit
                    && equal(x, out)
            }
            "shift" => {
                x.get((w & 255) as usize).ok_or(Invalid("AxisMissing"))?;
                filled(op, args[0], declared)?;
                equal(x, out)
            }
            "contract" => {
                let (b, y) = tensor(args[1])?;
                matches!((x,y,out),([m,k],[l,n],[r,c]) if k.equivalent(l)&&m.equivalent(r)&&n.equivalent(c))
                    && p == b
                    && p.requested.floating()
                    && args[2].compatible(&op.ty)
            }
            "reduce" | "reduce-start" => {
                if x.len() > 32 {
                    return Err(SETTING);
                }
                if !fits(w, x.len()) {
                    return Err(Invalid("AxisMissing"));
                }
                let kept = x.iter().enumerate().filter(|(i, _)| w & (1 << i) == 0);
                let kept: Vec<_> = kept.map(|(_, d)| d.clone()).collect();
                filled(op, args[0], declared)?;
                if !p.requested.floating() {
                    return Err(FLOATS);
                }
                equal(&kept, out) && (arity == 1 || args[1].compatible(&op.ty))
            }
            "expand" => {
                let mut src = x.iter();
                out.iter().enumerate().all(|(i, d)| {
                    new & (1 << i) != 0
                        || src.next().is_some_and(|a| {
                            if stretch & (1 << i) != 0 {
                                a.equivalent(&Dim::Lit(1))
                            } else {
                                a.equivalent(d)
                            }
                        })
                }) && src.next().is_none()
            }
            "reshape" => {
                let mut open = false;
                let (n, mut a) = volume(x, declared, &mut open)?;
                let (m, mut b) = volume(out, declared, &mut open)?;
                let same = |a: &[Dim], b: &[Dim]| declared.same((n, a), (m, b));
                let (whole, other) = (a.clone(), b.clone());
                // A size on both sides is left out, whatever its value is.
                let mut left_out = |a: &mut Vec<Dim>, same: &dyn Fn(&Dim, &Dim) -> bool| {
                    b.retain(|dim| {
                        let i = a.iter().position(|d| same(d, dim));
                        i.map(|i| a.swap_remove(i)).is_none()
                    });
                    b.is_empty() && a.is_empty() && n == m
                };
                if !left_out(&mut a, &Dim::equivalent) {
                    let one = std::slice::from_ref::<Dim>;
                    let count = Invalid("ElementCount");
                    match same(&whole, &other) {
                        Some(Answer::Yes(())) => (),
                        Some(Answer::No) => return Err(count),
                        // Only what is proven is left out. If the rest is not the same,
                        // the whole may still be, where a size that is left out is zero.
                        whole @ (None | Some(Answer::Unknown)) => {
                            left_out(&mut a, &|x, y| {
                                declared.same((1, one(x)), (1, one(y))) == Some(Answer::Yes(()))
                            });
                            match same(&a, &b) {
                                Some(Answer::Yes(())) => (),
                                None | Some(Answer::No) if whole.is_none() && !open => {
                                    return Err(count);
                                }
                                _ => return Err(Error::Limit),
                            }
                        }
                    }
                }
                true
            }
            "permute" => {
                let mut seen = 0u32;
                let mut ok = x.len() == rank;
                for (i, d) in out.iter().enumerate() {
                    let axis = ((w >> (4 * i)) & 15) as usize;
                    if axis >= rank || seen & (1 << axis) != 0 {
                        return Err(Invalid("NotPermutation"));
                    }
                    seen |= 1 << axis;
                    ok &= x.get(axis).is_some_and(|a| a.equivalent(d));
                }
                ok
            }
            _ => return Err(Error::Binding),
        };
        if valid { Ok(()) } else { Err(SHAPE) }
    }
}
