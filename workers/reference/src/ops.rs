use super::{
    Error::*,
    Number::*,
    numbers::{floating, supported},
    *,
};

fn binary(name: &str, x: Number, y: Number, e: Element) -> Result<Number> {
    let flag = |b: bool| {
        if floating(e) {
            Float(u8::from(b) as f64)
        } else {
            Int(i128::from(b))
        }
    };
    let result = match (x, y) {
        (Float(a), Float(b)) => match name {
            "add" => Float(a + b),
            "sub" => Float(a - b),
            "mul" => Float(a * b),
            "div" => Float(a / b),
            "lt" => flag(a < b),
            "ge" => flag(a >= b),
            "reduce_max" => {
                if b.is_nan() || b > a || (a == 0. && b == 0. && b.is_sign_positive()) {
                    y
                } else {
                    x
                }
            }
            _ => return Err(Unsupported(name.into())),
        },
        (Int(a), Int(b)) => match name {
            "add" => Int(a.checked_add(b).ok_or(IntegerOverflow)?),
            "sub" => Int(a.checked_sub(b).ok_or(IntegerOverflow)?),
            "mul" => Int(a.checked_mul(b).ok_or(IntegerOverflow)?),
            "lt" => flag(a < b),
            "ge" => flag(a >= b),
            _ => return Err(Unsupported(name.into())),
        },
        _ => return Err(ShapeMismatch),
    };
    result.check(e)?;
    Ok(result)
}
fn same(b: bool) -> Result<()> {
    if b { Ok(()) } else { Err(ShapeMismatch) }
}
fn check_mask(w: u32, rank: usize) -> Result<()> {
    if rank > 32 || (rank < 32 && w >> rank != 0) {
        Err(SettingInvalid)
    } else {
        Ok(())
    }
}

/// Without the size limit of a run: this counts for a region that never runs too.
fn elements(d: &[usize]) -> Result<usize> {
    if d.contains(&0) {
        return Ok(0);
    }
    d.iter()
        .try_fold(1usize, |a, &b| a.checked_mul(b))
        .ok_or(Budget)
}

/// The type rule of one operation without regions. The answer has, for broadcast
/// and transpose, the axis of the operand that each result axis reads.
pub(super) fn check(n: &Node, args: &[&Type]) -> Result<Vec<Option<usize>>> {
    let name = n.op.as_str();
    let w = n.word;
    let [ty] = n.types.as_slice() else {
        return Err(ShapeMismatch);
    };
    let (e, d) = ty.array()?;
    // Validate rank-dependent settings before dispatching on precision.
    let mut src_axes = vec![];
    match (name, args) {
        ("const", []) => {
            numbers::literal(e, w)?;
            return Ok(src_axes);
        }
        ("reduce_sum" | "reduce_max", [a, ..]) => {
            let (_, ad) = a.array()?;
            if ad.len() > 32 {
                return Err(SettingInvalid);
            }
            if let Some(axes) = &n.axes {
                let mut mask = 0;
                for &i in axes {
                    let bit = 1u32.checked_shl(i).ok_or(AxisMissing)?;
                    if mask & bit != 0 {
                        return Err(AxisRepeated);
                    }
                    mask |= bit;
                }
                if mask != w {
                    return Err(SettingInvalid);
                }
            }
            check_mask(w, ad.len()).map_err(|_| AxisMissing)?;
        }
        ("broadcast", _) => {
            if d.len() > 16 {
                return Err(SettingInvalid);
            }
            let (new, stretch) = (w & 65535, w >> 16);
            check_mask(new | stretch, d.len())?;
            if new & stretch != 0 {
                return Err(SettingInvalid);
            }
        }
        ("transpose", [a]) => {
            let (_, ad) = a.array()?;
            if ad.len() > 8 {
                return Err(SettingInvalid);
            }
            check_mask(w, 4 * ad.len())?;
            for i in 0..ad.len() {
                let j = (w >> (4 * i) & 15) as usize;
                if j >= ad.len() || src_axes.contains(&Some(j)) {
                    return Err(NotPermutation);
                }
                src_axes.push(Some(j));
            }
        }
        ("roll", [a]) => {
            a.array()?.1.get((w & 255) as usize).ok_or(AxisMissing)?;
        }
        _ => {}
    }
    supported(e, name)?;
    // A reduction and a matrix product are over floats only. A Boolean is
    // neither a float nor an integer: it has no arithmetic, order or conversion.
    let known = match (name, args) {
        ("matmul" | "reduce_sum" | "reduce_max", _) => floating(e),
        ("neg" | "square", _) => e != Element::Bool,
        ("lt" | "ge", [a, _]) => a.array()?.0 != Element::Bool,
        ("convert", [a]) => e != Element::Bool && a.array()?.0 != Element::Bool,
        _ => true,
    };
    same(known)?;
    match (name, args) {
        ("add" | "sub" | "mul" | "div" | "lt" | "ge", [a, b]) => {
            let (src, shape) = a.array()?;
            let compare = matches!(name, "lt" | "ge");
            same(
                a == b
                    && shape == d
                    && if compare {
                        e == Element::Bool || floating(e)
                    } else {
                        src == e && e != Element::Bool
                    },
            )?;
            if name == "div" && !floating(src) {
                return Err(Unsupported(name.into()));
            }
        }
        ("neg" | "square" | "exp" | "sqrt" | "convert" | "stop_gradient", [a]) => {
            same(a.array()?.1 == d && (name == "convert" || *a == ty))?;
            if matches!(name, "exp" | "sqrt") && !floating(e) {
                return Err(Unsupported(name.into()));
            }
        }
        ("where", [c, a, b]) => {
            let (kind, shape) = c.array()?;
            same(
                (kind == Element::Bool || floating(kind))
                    && (shape.is_empty() || shape == d)
                    && a == b
                    && *a == ty,
            )?;
        }
        ("matmul", [a, b, start]) => {
            let (ae, ad) = a.array()?;
            let (be, bd) = b.array()?;
            let ([m, k], [k2, cols]) = (ad, bd) else {
                return Err(ShapeMismatch);
            };
            same(ae == e && be == e && k == k2 && d == [*m, *cols] && *start == ty)?;
        }
        ("reduce_sum", [a, _]) | ("reduce_max", [a]) => {
            let (ae, ad) = a.array()?;
            let mut kept = vec![];
            for (i, &k) in ad.iter().enumerate() {
                if w >> i & 1 == 0 {
                    kept.push(k)
                } else if k == 0 && name == "reduce_max" {
                    return Err(EmptyAxis);
                }
            }
            same(kept == d && ae == e && args.get(1).is_none_or(|start| *start == ty))?;
        }
        ("reshape", [a]) => {
            let (ae, ad) = a.array()?;
            if elements(ad)? != elements(d)? {
                return Err(ElementCount);
            }
            same(e == ae)?;
        }
        ("roll", [a]) => {
            if a.array()?.1[(w & 255) as usize] == 0 {
                return Err(EmptyAxis);
            }
            same(*a == ty)?;
        }
        ("broadcast", [a]) => {
            let (ae, ad) = a.array()?;
            let (new, stretch) = (w & 65535, w >> 16);
            let mut j = 0;
            for (i, &width) in d.iter().enumerate() {
                if new >> i & 1 != 0 {
                    src_axes.push(None);
                    continue;
                }
                let stretched = stretch >> i & 1 != 0;
                same(ad.get(j) == Some(if stretched { &1 } else { &width }))?;
                src_axes.push((!stretched).then_some(j));
                j += 1;
            }
            same(j == ad.len() && ae == e)?;
        }
        ("transpose", [a]) => {
            let (ae, ad) = a.array()?;
            same(
                ae == e
                    && d.len() == ad.len()
                    && src_axes
                        .iter()
                        .zip(d)
                        .all(|(j, width)| ad[j.unwrap()] == *width),
            )?;
        }
        _ => return Err(ShapeMismatch),
    }
    Ok(src_axes)
}

pub(super) fn eval(n: &Node, args: &[&Tensor]) -> Result<Tensor> {
    let src_axes = check(n, &args.iter().map(|a| &a.ty).collect::<Vec<_>>())?;
    let name = n.op.as_str();
    let w = n.word;
    let ty = &n.types[0];
    let (e, d) = ty.array()?;
    let len = count(d)?;
    let data: Vec<Number> = match (name, args) {
        ("const", []) => vec![numbers::literal(e, w)?; len],
        ("add" | "sub" | "mul" | "div" | "lt" | "ge", [a, b]) => {
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                out.push(binary(name, a.data[i], b.data[i], e)?)
            }
            out
        }
        ("neg" | "square" | "exp" | "sqrt" | "convert" | "stop_gradient", [a]) => {
            let mut out = Vec::with_capacity(len);
            for &x in a.data.iter() {
                out.push(match (name, x) {
                    ("neg", Float(f)) => Float(-f),
                    ("neg", Int(i)) => Int(-i),
                    ("square", _) => binary("mul", x, x, e)?,
                    ("exp", Float(f)) => Float(exp(f)),
                    ("sqrt", Float(f)) => Float(f.sqrt()),
                    ("convert", _) => x.convert(e)?,
                    ("stop_gradient", _) => x,
                    _ => return Err(ShapeMismatch),
                })
            }
            out
        }
        ("where", [c, a, b]) => {
            let scalar = c.ty.array()?.1.is_empty();
            (0..len)
                .map(|i| {
                    if c.data[if scalar { 0 } else { i }].truth() {
                        a.data[i]
                    } else {
                        b.data[i]
                    }
                })
                .collect()
        }
        ("matmul", [a, b, start]) => {
            let ([_, k], [_, cols]) = (a.ty.array()?.1, b.ty.array()?.1) else {
                return Err(ShapeMismatch);
            };
            let mut out = start.data.to_vec();
            for (index, r) in out.iter_mut().enumerate() {
                let (i, j) = (index / cols, index % cols);
                for q in 0..*k {
                    let product = binary("mul", a.data[i * k + q], b.data[q * cols + j], e)?;
                    *r = binary("add", *r, product, e)?;
                }
            }
            out
        }
        ("reduce_sum", [a, _]) | ("reduce_max", [a]) => {
            let (_, ad) = a.ty.array()?;
            // A maximum begins with the first element of its group.
            let mut out = match args.get(1) {
                Some(start) => start.data.to_vec(),
                None => vec![Int(0); len],
            };
            for (mut i, &x) in a.data.iter().enumerate() {
                let (mut j, mut stride, mut first) = (0, 1, true);
                for (axis, &width) in ad.iter().enumerate().rev() {
                    let pos = i % width;
                    i /= width;
                    if w >> axis & 1 == 0 {
                        j += pos * stride;
                        stride *= width
                    } else {
                        first &= pos == 0
                    }
                }
                out[j] = if name == "reduce_sum" {
                    binary("add", out[j], x, e)?
                } else if first {
                    x
                } else {
                    binary(name, out[j], x, e)?
                };
            }
            out
        }
        ("reshape", [a]) => a.data.to_vec(),
        ("roll", [a]) => {
            let axis = (w & 255) as usize;
            let width = a.ty.array()?.1[axis];
            let stride = if len == 0 { 0 } else { count(&d[axis + 1..])? };
            let shift = (w as i32 >> 8) as i64;
            (0..len)
                .map(|i| {
                    let pos = i / stride % width;
                    let src = (pos as i64 + shift).rem_euclid(width as i64) as usize;
                    a.data[i - pos * stride + src * stride]
                })
                .collect()
        }
        ("broadcast" | "transpose", [a]) => {
            let (_, ad) = a.ty.array()?;
            let mut strides = vec![1; ad.len()];
            if len > 0 {
                for i in (1..ad.len()).rev() {
                    strides[i - 1] = ad[i] * strides[i]
                }
            }
            (0..len)
                .map(|mut i| {
                    let mut j = 0;
                    for (width, axis) in d.iter().zip(&src_axes).rev() {
                        if let Some(k) = axis {
                            j += i % width * strides[*k]
                        }
                        i /= width;
                    }
                    a.data[j]
                })
                .collect()
        }
        _ => return Err(ShapeMismatch),
    };
    Ok(Tensor {
        ty: ty.clone(),
        data: data.into(),
    })
}
