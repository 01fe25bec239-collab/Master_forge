use super::{Error::*, *};

#[derive(Clone)]
enum Value {
    Tensor(Tensor),
    Tuple(Arc<[Value]>),
}
impl Value {
    fn tensor(&self) -> Result<&Tensor> {
        match self {
            Self::Tensor(t) => Ok(t),
            _ => Err(ShapeMismatch),
        }
    }
    fn condition(&self) -> Result<bool> {
        let t = self.tensor()?;
        let (e, d) = t.ty.array()?;
        if !d.is_empty() || !(numbers::floating(e) || e == Element::Bool) {
            return Err(ShapeMismatch);
        }
        Ok(t.data[0].truth())
    }
    fn check_carry(&self, next: &Value, fuel: &mut usize, depth: usize) -> Result<()> {
        if depth > mf_wire::MAX_DEPTH {
            return Err(Budget);
        }
        *fuel = fuel.checked_sub(1).ok_or(Budget)?;
        match (self, next) {
            (Self::Tensor(a), Self::Tensor(b)) if a.ty == b.ty => Ok(()),
            (Self::Tuple(a), Self::Tuple(b)) if a.len() == b.len() => {
                for (initial, item) in a.iter().zip(b.iter()) {
                    initial.check_carry(item, fuel, depth + 1)?;
                }
                Ok(())
            }
            _ => Err(ShapeMismatch),
        }
    }
    fn flatten(&self, into: &mut Vec<Tensor>, depth: usize) -> Result<()> {
        if depth > mf_wire::MAX_DEPTH || into.len() >= mf_wire::MAX_LINKS {
            return Err(Budget);
        }
        match self {
            Self::Tensor(t) => into.push(t.clone()),
            Self::Tuple(parts) => {
                for value in parts.iter() {
                    value.flatten(into, depth + 1)?
                }
            }
        }
        Ok(())
    }
}

struct Run<'a> {
    program: &'a Program,
    inputs: &'a [Tensor],
    state: Vec<Tensor>,
    read_only: bool,
    fuel: usize,
}
pub fn reference(program: &Program, inputs: &[Tensor]) -> Result<Report> {
    arithmetic()?;
    // Choice of fuel for one interpreter invocation, in nodes and tensor elements.
    const FUEL: usize = 16 * MAX_ELEMENTS;
    let mut run = Run {
        program,
        inputs,
        state: vec![],
        read_only: false,
        fuel: FUEL,
    };
    let mut outputs = vec![];
    for value in run.region("main", &[], 0)? {
        value.flatten(&mut outputs, 0)?
    }
    let state = run.state;
    let nonfinite = outputs
        .iter()
        .chain(&state)
        .flat_map(|t| t.data.iter())
        .filter(|v| matches!(v,Number::Float(x) if !x.is_finite()))
        .count() as u64;
    Ok(Report {
        outputs,
        state,
        nonfinite,
    })
}
impl Run<'_> {
    fn region(&mut self, name: &str, params: &[Value], depth: usize) -> Result<Vec<Value>> {
        if depth > mf_wire::MAX_DEPTH {
            return Err(Budget);
        }
        let region = self.program.regions.get(name).ok_or(InvalidProgram)?;
        let mut env = BTreeMap::<&str, Value>::new();
        for n in &region.nodes {
            n.setting()?;
            self.fuel = self.fuel.checked_sub(1).ok_or(Budget)?;
            for ty in &n.types {
                if let Type::Array(_, d) = ty {
                    self.fuel = self.fuel.checked_sub(count(d)?).ok_or(Budget)?
                }
            }
            let args = n
                .args
                .iter()
                .map(|s| env.get(s.as_str()).cloned().ok_or(InvalidProgram))
                .collect::<Result<Vec<_>>>()?;
            let ys = self.apply(n, &args, params, depth + 1)?;
            if ys.len() != n.results.len() || ys.len() != n.types.len() {
                return Err(ShapeMismatch);
            }
            for ((key, ty), val) in n.results.iter().zip(&n.types).zip(ys) {
                match &val {
                    Value::Tensor(t) if &t.ty == ty => t.check(&n.op)?,
                    Value::Tuple(_) if ty == &Type::Tuple => {}
                    _ => return Err(ShapeMismatch),
                }
                if env.insert(key, val).is_some() {
                    return Err(InvalidProgram);
                }
            }
        }
        region
            .returns
            .iter()
            .map(|s| env.get(s.as_str()).cloned().ok_or(InvalidProgram))
            .collect()
    }
    fn apply(
        &mut self,
        n: &Node,
        args: &[Value],
        params: &[Value],
        depth: usize,
    ) -> Result<Vec<Value>> {
        use Value::{Tensor as T, Tuple};
        let i = n.word as usize;
        let v = match (n.op.as_str(), args, n.regions.as_slice()) {
            ("input" | "weight", [], []) => T(self.inputs.get(i).ok_or(SettingInvalid)?.clone()),
            ("param", [], []) => params.get(i).ok_or(SettingInvalid)?.clone(),
            ("tuple", _, []) => Tuple(args.into()),
            ("proj", [Tuple(parts)], []) => parts.get(i).ok_or(SettingInvalid)?.clone(),
            ("state_in", [], []) => T(self.inputs.first().ok_or(SettingInvalid)?.clone()),
            ("state_out", [old, next], []) => {
                if self.read_only {
                    return Err(InvalidProgram);
                }
                let next = next.tensor()?;
                if old.tensor()?.ty != next.ty {
                    return Err(ShapeMismatch);
                }
                self.state.push(next.clone());
                T(next.clone())
            }
            ("call", _, [body]) => return self.region(body, args, depth),
            ("cond", [c, rest @ ..], [yes, no]) => {
                return self.region(if c.condition()? { yes } else { no }, rest, depth);
            }
            ("while", [_, ..], [test, body]) => {
                let mut frame = args.to_vec();
                let mut left = n.bound.ok_or(SettingInvalid)?;
                loop {
                    let read_only = std::mem::replace(&mut self.read_only, true);
                    let result = self.region(test, &frame, depth);
                    self.read_only = read_only;
                    let result = result?;
                    let [T(c)] = result.as_slice() else {
                        return Err(ShapeMismatch);
                    };
                    if c.ty.array()? != (Element::Bool, &[]) {
                        return Err(ShapeMismatch);
                    }
                    if !c.data[0].truth() {
                        break;
                    }
                    left = left.checked_sub(1).ok_or(LoopBoundExceeded)?;
                    let [carry] = self
                        .region(body, &frame, depth)?
                        .try_into()
                        .map_err(|_| ShapeMismatch)?;
                    args[0].check_carry(&carry, &mut self.fuel, 0)?;
                    frame[0] = carry;
                }
                frame.remove(0)
            }
            ("scan", [_, T(xs), ..], [body]) => {
                let (xe, xd) = xs.ty.array()?;
                let [steps, rest @ ..] = xd else {
                    return Err(ShapeMismatch);
                };
                let [_, yt] = n.types.as_slice() else {
                    return Err(ShapeMismatch);
                };
                let (ye, yd) = yt.array()?;
                if yd.first() != Some(steps) {
                    return Err(ShapeMismatch);
                }
                let mut frame = args.to_vec();
                let mut data = vec![Number::Int(0); count(yd)?];
                for t in 0..*steps {
                    let j = if n.reverse { steps - 1 - t } else { t };
                    let width = xs.data.len() / steps;
                    frame[1] = T(Tensor {
                        ty: Type::Array(xe, rest.to_vec()),
                        data: xs.data[j * width..(j + 1) * width].into(),
                    });
                    let [carry, y] = self
                        .region(body, &frame, depth)?
                        .try_into()
                        .map_err(|_| ShapeMismatch)?;
                    args[0].check_carry(&carry, &mut self.fuel, 0)?;
                    let y = y.tensor()?;
                    if y.ty.array()? != (ye, &yd[1..]) {
                        return Err(ShapeMismatch);
                    }
                    let start = j * y.data.len();
                    data[start..start + y.data.len()].copy_from_slice(&y.data);
                    frame[0] = carry;
                }
                return Ok(vec![
                    frame.remove(0),
                    T(Tensor {
                        ty: yt.clone(),
                        data: data.into(),
                    }),
                ]);
            }
            ("rng_split" | "fold_in", [T(key), rest @ ..], []) => {
                if key.ty.array()? != (Element::U32, &[2]) {
                    return Err(ShapeMismatch);
                }
                let word = |v: Number| {
                    if let Number::Int(x) = v {
                        x as u32
                    } else {
                        unreachable!()
                    }
                };
                let key = [word(key.data[0]), word(key.data[1])];
                let child = |index| {
                    T(Tensor {
                        ty: key_type(),
                        data: block(key, index).map(|v| Number::Int(v.into())).into(),
                    })
                };
                match (n.op.as_str(), rest) {
                    ("rng_split", []) => {
                        if i != n.types.len() {
                            return Err(ShapeMismatch);
                        }
                        return Ok((0..i).map(|j| child(j as u64)).collect());
                    }
                    ("fold_in", [T(d)]) if d.ty.array()? == (Element::U32, &[]) => {
                        child(word(d.data[0]).into())
                    }
                    _ => return Err(ShapeMismatch),
                }
            }
            (_, _, []) => T(ops::eval(
                n,
                &args.iter().map(Value::tensor).collect::<Result<Vec<_>>>()?,
            )?),
            _ => return Err(InvalidProgram),
        };
        Ok(vec![v])
    }
}
fn key_type() -> Type {
    Type::Array(Element::U32, vec![2])
}
