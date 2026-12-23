//! Shape rules for inventory operations. Packed settings are checked before
//! operand arity or compatibility. Never infer a broadcast from equal volumes.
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
fn volume<'a>(dims: &'a [Dim], declared: &Declared) -> Result<(u64, Vec<&'a Dim>), Error> {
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
    Ok((n, symbolic))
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
                if axis.equivalent(&Dim::Lit(0)) {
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
                    } else if arity == 1 && d.equivalent(&Dim::Lit(0)) {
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
                let (m, b) = volume(out, declared)?;
                if n != m || a.len() != b.len() {
                    return Err(Invalid("ElementCount"));
                }
                for dim in b {
                    let i = a
                        .iter()
                        .position(|d| d.equivalent(dim))
                        .ok_or(Invalid("ElementCount"))?;
                    a.swap_remove(i);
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
