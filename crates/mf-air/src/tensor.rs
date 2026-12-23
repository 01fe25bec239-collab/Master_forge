//! Shape rules for inventory operations. Packed settings are checked before
//! operand arity or compatibility. Never infer a broadcast from equal volumes.
use crate::validate::Declared;
use crate::{BoundedDim, DType, Dim, Error, Op, Precision, Type, registry::Entry};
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
/// numbers that divide them.
fn volume(dims: &[Dim], declared: &Declared) -> Result<(u64, Vec<Dim>), Error> {
    let empty = declared.empty(dims);
    let mut n = 1u64;
    let mut symbolic = vec![];
    for d in dims {
        if let Some(k) = d.extent(&Default::default())? {
            if !empty {
                n = n.checked_mul(k).ok_or(Error::Limit)?
            }
        } else {
            symbolic.push(d)
        }
    }
    if empty {
        return Ok((0, vec![]));
    }
    let (numbers, parts): (Vec<_>, Vec<_>) = symbolic.iter().map(|d| d.apart()).unzip();
    // All or none of them, so that the order of the sizes does not matter.
    let all = numbers.iter().try_fold(n, |n, &k| n.checked_mul(k));
    Ok(match all.filter(|&n| i64::try_from(n).is_ok()) {
        Some(n) => (n, parts),
        None => (n, symbolic.into_iter().cloned().collect()),
    })
}
/// The product of two sizes: sums and multiples of lengths, and only lengths with a
/// finite range are multiplied with each other (3352).
fn times(a: &Dim, b: &Dim, declared: &Declared) -> Option<Dim> {
    declared.spend(1)?;
    let range = |name: &String| {
        let &(min, max) = declared.domain().ranges.get(name)?;
        let name = name.clone();
        Some(BoundedDim { name, min, max })
    };
    Some(match (a, b) {
        (Dim::Add(x, y), d) | (d, Dim::Add(x, y)) => {
            let (x, y) = (times(x, d, declared)?, times(y, d, declared)?);
            Dim::Add(Box::new(x), Box::new(y))
        }
        (Dim::Scale(k, x), d) | (d, Dim::Scale(k, x)) => {
            Dim::Scale(*k, Box::new(times(x, d, declared)?))
        }
        (Dim::Lit(k), d @ (Dim::Lit(_) | Dim::Var(_))) | (d @ Dim::Var(_), Dim::Lit(k)) => {
            Dim::Scale((*k).into(), Box::new(d.clone()))
        }
        (Dim::Var(x), Dim::Var(y)) => Dim::Product(range(x)?, range(y)?),
        _ => return None,
    })
}
/// A number of elements as one size, for at most two symbolic factors.
fn count(n: u64, symbolic: &[Dim], declared: &Declared) -> Option<Dim> {
    let factor = match symbolic {
        [] => Dim::Lit(1),
        [d] => d.clone(),
        [a, b] => times(a, b, declared)?,
        _ => return None,
    };
    Some(Dim::Scale(n.try_into().ok()?, Box::new(factor)))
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
                let axis = x.get((w & 255) as usize).ok_or(Invalid("AxisMissing"))?;
                if declared.zero([axis])? {
                    return Err(Invalid("EmptyAxis"));
                }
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
                let mut kept = vec![];
                for (i, d) in x.iter().enumerate() {
                    if w & (1 << i) == 0 {
                        kept.push(d.clone())
                    } else if arity == 1 && declared.zero([d])? {
                        return Err(Invalid("EmptyAxis"));
                    }
                }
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
                let (n, mut a) = volume(x, declared)?;
                let (m, mut b) = volume(out, declared)?;
                let same = |a: &[Dim], b: &[Dim]| {
                    let (a, b) = (count(n, a, declared), count(m, b, declared));
                    a.zip(b).is_some_and(|(a, b)| declared.same(&a, &b))
                };
                let (whole, other) = (a.clone(), b.clone());
                // A size on both sides is left out, whatever its value is.
                let mut left_out = |a: &mut Vec<Dim>, same: &dyn Fn(&Dim, &Dim) -> bool| {
                    b.retain(|dim| {
                        let i = a.iter().position(|d| same(d, dim));
                        i.map(|i| a.swap_remove(i)).is_none()
                    });
                    b.is_empty() && a.is_empty() && n == m
                };
                if !left_out(&mut a, &Dim::equivalent) && !same(&whole, &other) {
                    left_out(&mut a, &|x, y| declared.same(x, y));
                    if !same(&a, &b) {
                        return Err(Invalid("ElementCount"));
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
