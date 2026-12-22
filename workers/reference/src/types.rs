//! Types are static. Before any value is computed, every region that the program
//! names is checked on the declared types, also one that will never run: the body
//! of a loop without steps and the branch that is not chosen.
use super::{Element, Error::*, Node, Program, Result, Type, ops};
use std::collections::{BTreeMap, HashMap};

/// A declared type together with the parts of a tuple. Equal types have equal
/// positions in the table, so a shared nested tuple is compared once.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Full {
    Array(Type),
    Tuple(Vec<usize>),
}
#[derive(Default)]
struct Table {
    /// Each type and how deeply its tuples are nested.
    rows: Vec<(Full, usize)>,
    index: HashMap<Full, usize>,
}
impl Table {
    fn add(&mut self, ty: Full) -> Result<usize> {
        if let Some(&i) = self.index.get(&ty) {
            return Ok(i);
        }
        let depth = match &ty {
            Full::Array(_) => 0,
            Full::Tuple(parts) => 1 + parts.iter().map(|&i| self.rows[i].1).max().unwrap_or(0),
        };
        if depth > mf_wire::MAX_DEPTH {
            return Err(Budget);
        }
        self.rows.push((ty.clone(), depth));
        self.index.insert(ty, self.rows.len() - 1);
        Ok(self.rows.len() - 1)
    }
    fn array(&mut self, e: Element, d: &[usize]) -> Result<usize> {
        self.add(Full::Array(Type::Array(e, d.to_vec())))
    }
    fn read(&self, i: usize) -> Result<&Type> {
        match &self.rows[i].0 {
            Full::Array(ty) => Ok(ty),
            Full::Tuple(_) => Err(ShapeMismatch),
        }
    }
}

struct Check<'a> {
    program: &'a Program,
    table: Table,
    /// The results of a region for the types of its parameters.
    done: HashMap<(&'a str, Vec<usize>), Vec<usize>>,
    fuel: usize,
}
pub(super) fn check(program: &Program) -> Result<()> {
    // Choice of fuel, in nodes and operands.
    const FUEL: usize = 16 * mf_wire::MAX_NODES;
    let mut check = Check {
        program,
        table: Table::default(),
        done: HashMap::new(),
        fuel: FUEL,
    };
    check.region("main", &[], 0).map(drop)
}
fn same(b: bool) -> Result<()> {
    if b { Ok(()) } else { Err(ShapeMismatch) }
}
impl<'a> Check<'a> {
    fn region(&mut self, name: &'a str, params: &[usize], depth: usize) -> Result<Vec<usize>> {
        if depth > mf_wire::MAX_DEPTH {
            return Err(Budget);
        }
        if let Some(results) = self.done.get(&(name, params.to_vec())) {
            return Ok(results.clone());
        }
        let region = self.program.regions.get(name).ok_or(InvalidProgram)?;
        let mut env = BTreeMap::<&str, usize>::new();
        for n in &region.nodes {
            n.setting()?;
            self.fuel = self.fuel.checked_sub(1 + n.args.len()).ok_or(Budget)?;
            let args = n
                .args
                .iter()
                .map(|s| env.get(s.as_str()).copied().ok_or(InvalidProgram))
                .collect::<Result<Vec<_>>>()?;
            let ys = self.node(n, &args, params, depth + 1)?;
            same(ys.len() == n.results.len() && ys.len() == n.types.len())?;
            for ((key, ty), y) in n.results.iter().zip(&n.types).zip(ys) {
                match (&self.table.rows[y].0, ty) {
                    (Full::Array(actual), Type::Array(e, _)) if actual == ty => {
                        super::numbers::supported(*e, &n.op)?
                    }
                    (Full::Tuple(_), Type::Tuple) => {}
                    _ => return Err(ShapeMismatch),
                }
                if env.insert(key, y).is_some() {
                    return Err(InvalidProgram);
                }
            }
        }
        let results = region
            .returns
            .iter()
            .map(|s| env.get(s.as_str()).copied().ok_or(InvalidProgram))
            .collect::<Result<Vec<_>>>()?;
        self.done.insert((name, params.to_vec()), results.clone());
        Ok(results)
    }
    fn node(
        &mut self,
        n: &'a Node,
        args: &[usize],
        params: &[usize],
        depth: usize,
    ) -> Result<Vec<usize>> {
        let i = n.word as usize;
        // The run compares the given value with this declaration.
        let declared = |table: &mut Table| match n.types.as_slice() {
            [ty @ Type::Array(..)] => table.add(Full::Array(ty.clone())),
            _ => Err(ShapeMismatch),
        };
        let y = match (n.op.as_str(), args, n.regions.as_slice()) {
            ("input" | "weight" | "state_in", [], []) => declared(&mut self.table)?,
            ("param", [], []) => *params.get(i).ok_or(SettingInvalid)?,
            ("tuple", _, []) => self.table.add(Full::Tuple(args.to_vec()))?,
            ("proj", &[t], []) => match &self.table.rows[t].0 {
                Full::Tuple(parts) => *parts.get(i).ok_or(SettingInvalid)?,
                Full::Array(_) => return Err(ShapeMismatch),
            },
            ("state_out", &[old, next], []) => {
                self.table.read(next)?;
                same(old == next)?;
                next
            }
            ("call", _, [body]) => return self.region(body, args, depth),
            ("cond", [c, rest @ ..], [yes, no]) => {
                same(self.table.read(*c)?.array()? == (Element::Bool, &[]))?;
                let results = self.region(yes, rest, depth)?;
                same(results == self.region(no, rest, depth)?)?;
                return Ok(results);
            }
            ("while", [carry, ..], [test, body]) => {
                n.bound.ok_or(SettingInvalid)?;
                let flag = self.table.array(Element::Bool, &[])?;
                same(self.region(test, args, depth)? == [flag])?;
                same(self.region(body, args, depth)? == [*carry])?;
                *carry
            }
            ("scan", &[carry, xs, ..], [body]) => {
                let (xe, xd) = self.table.read(xs)?.array()?;
                let [steps, rest @ ..] = xd else {
                    return Err(ShapeMismatch);
                };
                let [_, yt] = n.types.as_slice() else {
                    return Err(ShapeMismatch);
                };
                let (ye, yd) = yt.array()?;
                same(yd.first() == Some(steps))?;
                let rest = rest.to_vec();
                let mut frame = args.to_vec();
                frame[1] = self.table.array(xe, &rest)?;
                let y = self.table.array(ye, &yd[1..])?;
                same(self.region(body, &frame, depth)? == [carry, y])?;
                return Ok(vec![carry, self.table.array(ye, yd)?]);
            }
            ("rng_split" | "fold_in", &[key, ref rest @ ..], []) => {
                same(self.table.read(key)?.array()? == (Element::U32, &[2]))?;
                match (n.op.as_str(), rest) {
                    ("rng_split", []) => {
                        same(i == n.types.len())?;
                        return Ok(vec![key; i]);
                    }
                    ("fold_in", &[d]) => {
                        same(self.table.read(d)?.array()? == (Element::U32, &[]))?;
                        key
                    }
                    _ => return Err(ShapeMismatch),
                }
            }
            (_, _, []) => {
                let types = args.iter().map(|&i| self.table.read(i));
                ops::check(n, &types.collect::<Result<Vec<_>>>()?)?;
                declared(&mut self.table)?
            }
            _ => return Err(InvalidProgram),
        };
        Ok(vec![y])
    }
}
