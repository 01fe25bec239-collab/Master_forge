//! Types are static. Before any value is computed, every region that the program
//! names is checked on the declared types, also one that will never run: the body
//! of a loop without steps and the branch that is not chosen.
//!
//! The same pass follows the stored state and the keys. A program writes both as
//! arrays, so their kind comes from their use: `state_in` gives the state, and an
//! input is a key if a random operation takes it.
use super::{Element, Error::*, MAX_TYPE_DEPTH, Node, Number, Program, Region, Result, Type, ops};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
};

/// A declared type together with its kind and the parts of a tuple. Equal types
/// have equal positions in the table, so a shared nested tuple is compared once.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Full {
    Array(Type),
    /// The form of a key, read from these inputs. No use as a key is seen yet.
    Open(BTreeSet<usize>),
    /// A key and the input it comes from. None after a choice between two.
    Key(Option<usize>),
    State(Type),
    /// The state after its write.
    Stored(Type),
    Tuple(Vec<usize>),
}
struct Row {
    full: Full,
    /// The levels of the type. A tuple, a state and a shape each add one.
    depth: usize,
    state: bool,
    key: bool,
}
#[derive(Default)]
struct Table {
    rows: Vec<Row>,
    index: HashMap<Full, usize>,
    /// A type has one level too many, unless the array inside is a key.
    deep: bool,
}
fn pair() -> &'static Type {
    static PAIR: std::sync::LazyLock<Type> =
        std::sync::LazyLock::new(|| Type::Array(Element::U32, vec![2]));
    &PAIR
}
impl Table {
    fn add(&mut self, full: Full) -> Result<usize> {
        if let Some(&i) = self.index.get(&full) {
            return Ok(i);
        }
        let shape = |ty: &Type| usize::from(!matches!(ty, Type::Array(_, d) if d.is_empty()));
        let mut row = Row {
            depth: match &full {
                Full::Array(ty) => 1 + shape(ty),
                Full::Open(_) => 2,
                Full::Key(_) => 1,
                Full::State(ty) | Full::Stored(ty) => 2 + shape(ty),
                Full::Tuple(_) => 0,
            },
            state: matches!(full, Full::State(_) | Full::Stored(_)),
            key: matches!(full, Full::Key(_)),
            full,
        };
        if let Full::Tuple(parts) = &row.full {
            for part in parts.iter().map(|&i| &self.rows[i]) {
                row.depth = row.depth.max(part.depth);
                row.state |= part.state;
                row.key |= part.key;
            }
            row.depth += 1;
        }
        if row.depth > MAX_TYPE_DEPTH + 1 {
            return Err(Budget);
        }
        self.deep |= row.depth > MAX_TYPE_DEPTH;
        self.index.insert(row.full.clone(), self.rows.len());
        self.rows.push(row);
        Ok(self.rows.len() - 1)
    }
    fn array(&mut self, e: Element, d: &[usize]) -> Result<usize> {
        self.add(Full::Array(Type::Array(e, d.to_vec())))
    }
    /// The type of an ordinary value. A state and a key have no value to read.
    fn read(&self, i: usize) -> Result<&Type> {
        match &self.rows[i].full {
            Full::Array(ty) => Ok(ty),
            Full::Open(_) => Ok(pair()),
            _ => Err(ShapeMismatch),
        }
    }
    fn tracked(&self, i: usize) -> bool {
        self.rows[i].state || self.rows[i].key
    }
    /// The results of an operation that a projection can take one at a time.
    fn parts(&self, i: usize) -> Vec<usize> {
        match &self.rows[i].full {
            Full::Tuple(parts) => parts.clone(),
            _ => vec![i],
        }
    }
}

/// What a region says to the operation that names it.
struct Summary {
    results: Vec<usize>,
    /// It holds a loop that can run past its bound.
    loops: bool,
    /// It holds an occurrence that can fail or writes the state.
    faults: bool,
}
/// One node after its type rule.
struct Info<'a> {
    node: &'a Node,
    /// The node and the result that each operand names.
    args: Vec<(usize, usize)>,
    results: Vec<usize>,
    loops: bool,
    faults: bool,
    /// A scan that starts from the stored value, not from the state itself.
    reads_state: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Main,
    Inner,
    Predicate,
}
type Done<'a> = HashMap<(&'a str, Place, Vec<usize>), Rc<Summary>>;
struct Check<'a> {
    program: &'a Program,
    table: Table,
    done: Done<'a>,
    /// The inputs that a random operation uses, by their node in main.
    keys: BTreeSet<usize>,
    /// Another input became a key. All types that depend on it are read again.
    again: bool,
    fuel: usize,
}
pub(super) fn check(program: &Program) -> Result<()> {
    // Choice of fuel, in nodes and operands.
    const FUEL: usize = 16 * mf_wire::MAX_NODES;
    let mut check = Check {
        program,
        table: Table::default(),
        done: HashMap::new(),
        keys: BTreeSet::new(),
        again: false,
        fuel: FUEL,
    };
    loop {
        let result = check.region("main", Place::Main, &[], 0);
        if !std::mem::take(&mut check.again) {
            result?;
            return if check.table.deep {
                Err(Budget)
            } else {
                Ok(())
            };
        }
        check.done.clear();
        check.table = Table::default();
    }
}
fn same(b: bool) -> Result<()> {
    if b { Ok(()) } else { Err(ShapeMismatch) }
}
fn legal(b: bool) -> Result<()> {
    if b { Ok(()) } else { Err(InvalidProgram) }
}
/// Whether the predicate is the literal false. Such a loop keeps every bound.
fn never(test: &Region) -> bool {
    let [flag] = test.returns.as_slice() else {
        return false;
    };
    test.nodes
        .iter()
        .any(|n| n.op == "const" && n.word == 0 && n.results == [flag.as_str()])
}
/// The values that something other than the start of a scan uses.
fn spent(region: &Region) -> HashSet<&str> {
    let mut live: HashSet<&str> = region.returns.iter().map(String::as_str).collect();
    let mut spent = live.clone();
    for n in region.nodes.iter().rev() {
        if n.results.iter().any(|s| live.contains(s.as_str())) {
            live.extend(n.args.iter().map(String::as_str));
            let start = usize::from(n.op == "scan");
            spent.extend(n.args.iter().skip(start).map(String::as_str));
        }
    }
    spent
}
/// Whether the operation can fail on some values of its operand types.
fn can_fail(n: &Node, args: &[&Type]) -> Result<bool> {
    let integer = |ty: &Type| Ok(!super::numbers::floating(ty.array()?.0));
    Ok(match (n.op.as_str(), args) {
        ("add" | "sub" | "mul" | "neg" | "square", [a, ..]) => integer(a)?,
        // An integer in between needs no more digits than the largest one.
        ("convert", [a]) => {
            let to = n.types[0].array()?.0;
            match super::numbers::range(a.array()?.0) {
                Some(ends) => ends.iter().any(|&x| Number::Int(x).convert(to).is_err()),
                None => integer(&n.types[0])?,
            }
        }
        ("reshape", [a]) => a.array()?.1.contains(&0) || n.types[0].array()?.1.contains(&0),
        _ => false,
    })
}

impl<'a> Check<'a> {
    fn spend(&mut self, n: usize) -> Result<()> {
        self.fuel = self.fuel.checked_sub(n).ok_or(Budget)?;
        Ok(())
    }
    /// Take these inputs as keys. This pass goes on to find the others, and the
    /// next one gives the answer.
    fn need(&mut self, inputs: &BTreeSet<usize>) -> Result<usize> {
        self.keys.extend(inputs);
        self.again = true;
        self.table.add(Full::Key(None))
    }
    /// The common type of two branches, or of a carry and its next value. A loop
    /// keeps the input of a key, unless a branch has made the choice.
    fn join(&mut self, a: usize, b: usize, carry: bool) -> Result<usize> {
        self.spend(1)?;
        if a == b {
            return Ok(a);
        }
        let full = match (&self.table.rows[a].full, &self.table.rows[b].full) {
            (Full::Open(x), Full::Open(y)) => Full::Open(x | y),
            (Full::Open(_), Full::Array(ty)) | (Full::Array(ty), Full::Open(_)) => {
                same(ty == pair())?;
                Full::Array(ty.clone())
            }
            (Full::Key(_), Full::Open(inputs)) | (Full::Open(inputs), Full::Key(_)) => {
                let inputs = inputs.clone();
                return self.need(&inputs);
            }
            (Full::Key(_), Full::Key(next)) => {
                legal(!carry || next.is_none())?;
                Full::Key(None)
            }
            (Full::Tuple(x), Full::Tuple(y)) if x.len() == y.len() => {
                let pairs: Vec<_> = x.iter().copied().zip(y.iter().copied()).collect();
                let parts = pairs.into_iter().map(|(x, y)| self.join(x, y, carry));
                Full::Tuple(parts.collect::<Result<_>>()?)
            }
            _ => return Err(ShapeMismatch),
        };
        self.table.add(full)
    }
    fn region(
        &mut self,
        name: &'a str,
        place: Place,
        params: &[usize],
        depth: usize,
    ) -> Result<Rc<Summary>> {
        if depth > mf_wire::MAX_DEPTH {
            return Err(Budget);
        }
        let key = (name, place, params.to_vec());
        if let Some(summary) = self.done.get(&key) {
            return Ok(summary.clone());
        }
        let region = self.program.regions.get(name).ok_or(InvalidProgram)?;
        let spent = spent(region);
        let mut env = BTreeMap::<&str, (usize, usize)>::new();
        let mut infos: Vec<Info> = vec![];
        for (at, n) in region.nodes.iter().enumerate() {
            n.setting()?;
            self.spend(1 + n.args.len())?;
            let args = n
                .args
                .iter()
                .map(|s| env.get(s.as_str()).copied().ok_or(InvalidProgram))
                .collect::<Result<Vec<_>>>()?;
            let types: Vec<_> = args.iter().map(|&(i, k)| infos[i].results[k]).collect();
            // A frozen case starts a scan from the stored value and writes the state
            // later. No rule names such a read yet, so nothing else may do it.
            let reads_state =
                place == Place::Main && n.args.first().is_some_and(|s| spent.contains(s.as_str()));
            let place = (place, at, reads_state);
            let mut info = self.node(n, place, &types, params, depth + 1)?;
            info.args = args;
            let count = info.results.len();
            same(count == n.results.len() && count == n.types.len())?;
            for (k, (name, ty)) in n.results.iter().zip(&n.types).enumerate() {
                let actual = match &self.table.rows[info.results[k]].full {
                    Full::Array(ty) | Full::State(ty) | Full::Stored(ty) => ty,
                    Full::Open(_) | Full::Key(_) => pair(),
                    Full::Tuple(_) => &Type::Tuple,
                };
                same(actual == ty)?;
                if let Type::Array(e, _) = ty {
                    super::numbers::supported(*e, &n.op)?
                }
                legal(env.insert(name, (at, k)).is_none())?;
            }
            infos.push(info);
        }
        let returns = region
            .returns
            .iter()
            .map(|s| env.get(s.as_str()).copied().ok_or(InvalidProgram))
            .collect::<Result<Vec<_>>>()?;
        let loops = self.flow(&infos, &returns, place)?;
        let summary = Rc::new(Summary {
            results: returns.iter().map(|&(i, k)| infos[i].results[k]).collect(),
            loops,
            faults: infos.iter().any(|i| i.faults),
        });
        self.done.insert(key, summary.clone());
        Ok(summary)
    }

    /// The rules on the use of a value. The answer says whether the region holds
    /// a loop that can run past its bound.
    fn flow(&self, infos: &[Info], returns: &[(usize, usize)], place: Place) -> Result<bool> {
        let mut live = vec![false; infos.len()];
        for &(i, _) in returns {
            live[i] = true
        }
        for i in (0..infos.len()).rev() {
            if live[i] {
                infos[i].args.iter().for_each(|&(j, _)| live[j] = true)
            }
        }
        // A key and a state are used once.
        let mut uses = HashSet::new();
        let mut consume = |(i, k): (usize, usize), port: Option<usize>| {
            let parts = self.table.parts(infos[i].results[k]);
            legal(parts.iter().enumerate().all(|(p, &ty)| {
                !self.table.tracked(ty)
                    || port.is_some_and(|port| port != p)
                    || uses.insert((i, k, p))
            }))
        };
        for &value in returns {
            consume(value, None)?
        }
        let mut sources = HashSet::new();
        // The last loop that each value waits for.
        let mut latest = vec![None; infos.len()];
        let mut previous = None;
        for (i, info) in infos.iter().enumerate() {
            // What nobody reads may not fail unseen.
            if !live[i] {
                legal(!info.faults)?;
                continue;
            }
            let n = info.node;
            let tracked = info.results.iter().any(|&ty| self.table.tracked(ty));
            // A region is closed. Its values come in through its parameters.
            legal(place == Place::Main || n.op != "input")?;
            // A predicate reads ordinary values only and always comes to an end.
            legal(place != Place::Predicate || !(tracked || info.loops))?;
            if tracked && matches!(n.op.as_str(), "input" | "param" | "state_in") {
                legal(sources.insert((&n.op, n.word)))?
            }
            for (at, &value) in info.args.iter().enumerate() {
                if !(info.reads_state && at == 0) {
                    consume(value, (n.op == "proj").then_some(n.word as usize))?
                }
            }
            // Two loops have an order only if one waits for the other.
            latest[i] = info.args.iter().filter_map(|&(j, _)| latest[j]).max();
            if info.loops {
                legal(latest[i] == previous)?;
                previous = Some(i);
                latest[i] = previous;
            }
        }
        // The state reaches the end of the program, on its own.
        for (i, info) in infos.iter().enumerate().filter(|&(i, _)| live[i]) {
            for (k, &ty) in info.results.iter().enumerate() {
                for (p, &part) in self.table.parts(ty).iter().enumerate() {
                    legal(!self.table.rows[part].state || uses.contains(&(i, k, p)))?
                }
            }
        }
        for &(i, k) in returns {
            let row = &self.table.rows[infos[i].results[k]];
            legal(place != Place::Main || !row.state || !matches!(row.full, Full::Tuple(_)))?
        }
        Ok(previous.is_some())
    }

    fn node(
        &mut self,
        n: &'a Node,
        (place, at, reads_state): (Place, usize, bool),
        args: &[usize],
        params: &[usize],
        depth: usize,
    ) -> Result<Info<'a>> {
        let i = n.word as usize;
        // The run compares the given value with this declaration.
        let declared = || match n.types.as_slice() {
            [ty @ Type::Array(..)] => Ok(ty.clone()),
            _ => Err(ShapeMismatch),
        };
        let mut info = Info {
            node: n,
            args: vec![],
            results: vec![],
            loops: false,
            faults: false,
            reads_state: false,
        };
        // The written state goes to the end of the program and nowhere else.
        let stored = |&i: &usize| matches!(self.table.rows[i].full, Full::Stored(_));
        legal(!args.iter().any(stored))?;
        let mut inner = Inner::default();
        let y = match (n.op.as_str(), args, n.regions.as_slice()) {
            ("input", [], []) => {
                let ty = declared()?;
                self.table.add(if place != Place::Main || ty != *pair() {
                    Full::Array(ty)
                } else if self.keys.contains(&at) {
                    Full::Key(Some(at))
                } else {
                    Full::Open([at].into())
                })?
            }
            ("weight", [], []) => self.table.add(Full::Array(declared()?))?,
            ("param", [], []) => *params.get(i).ok_or(SettingInvalid)?,
            ("tuple", _, []) => self.table.add(Full::Tuple(args.to_vec()))?,
            ("proj", &[t], []) => match &self.table.rows[t].full {
                Full::Tuple(parts) => *parts.get(i).ok_or(SettingInvalid)?,
                _ => return Err(ShapeMismatch),
            },
            // Only the program itself holds the state. A region gets it as a carry.
            ("state_in", [], []) => {
                legal(place == Place::Main)?;
                info.faults = true;
                self.table.add(Full::State(declared()?))?
            }
            ("state_out", &[old, next], []) => {
                legal(place == Place::Main)?;
                let Full::State(ty) = self.table.rows[old].full.clone() else {
                    return Err(InvalidProgram);
                };
                same(*self.table.read(next)? == ty)?;
                info.faults = true;
                self.table.add(Full::Stored(ty))?
            }
            ("call", _, [body]) => {
                self.closed(args, false)?;
                info.results = inner.add(self.region(body, Place::Inner, args, depth)?);
                return Ok(inner.finish(info));
            }
            ("cond", [c, rest @ ..], [yes, no]) => {
                same(self.table.read(*c)?.array()? == (Element::Bool, &[]))?;
                self.closed(rest, false)?;
                let yes = inner.add(self.region(yes, Place::Inner, rest, depth)?);
                let no = inner.add(self.region(no, Place::Inner, rest, depth)?);
                same(yes.len() == no.len())?;
                let pairs = yes.into_iter().zip(no);
                let ys = pairs.map(|(a, b)| self.join(a, b, false));
                info.results = ys.collect::<Result<_>>()?;
                return Ok(inner.finish(info));
            }
            ("while", &[carry, ref rest @ ..], [test, body]) => {
                n.bound.ok_or(SettingInvalid)?;
                self.closed(&[carry], false)?;
                self.closed(rest, true)?;
                let flag = inner.add(self.region(test, Place::Predicate, args, depth)?);
                let [flag] = flag[..] else {
                    return Err(ShapeMismatch);
                };
                same(self.table.read(flag)?.array()? == (Element::Bool, &[]))?;
                let next = inner.add(self.region(body, Place::Inner, args, depth)?);
                let [next] = next[..] else {
                    return Err(ShapeMismatch);
                };
                if !never(&self.program.regions[test]) {
                    (inner.loops, inner.faults) = (true, true)
                }
                self.join(carry, next, true)?
            }
            ("scan", &[carry, xs, ref rest @ ..], [body]) => {
                self.closed(rest, true)?;
                let (xe, xd) = self.table.read(xs)?.array()?;
                let [steps, item @ ..] = xd else {
                    return Err(ShapeMismatch);
                };
                let [_, yt] = n.types.as_slice() else {
                    return Err(ShapeMismatch);
                };
                let (ye, yd) = yt.array()?;
                same(yd.first() == Some(steps))?;
                let item = item.to_vec();
                let mut frame = args.to_vec();
                frame[1] = self.table.array(xe, &item)?;
                let y = Type::Array(ye, yd[1..].to_vec());
                if reads_state && let Full::State(ty) = self.table.rows[carry].full.clone() {
                    frame[0] = self.table.add(Full::Array(ty))?;
                    info.reads_state = true;
                }
                let ys = inner.add(self.region(body, Place::Inner, &frame, depth)?);
                let [next, part] = ys[..] else {
                    return Err(ShapeMismatch);
                };
                same(*self.table.read(part)? == y)?;
                let carry = self.join(frame[0], next, true)?;
                info.results = vec![carry, self.table.add(Full::Array(yt.clone()))?];
                return Ok(inner.finish(info));
            }
            ("rng_split" | "fold_in", &[key, ref rest @ ..], []) => {
                let key = match self.table.rows[key].full.clone() {
                    Full::Key(_) => key,
                    Full::Open(inputs) => self.need(&inputs)?,
                    _ => return Err(ShapeMismatch),
                };
                match (n.op.as_str(), rest) {
                    ("rng_split", []) => {
                        same(i == n.types.len())?;
                        info.results = vec![key; i];
                        return Ok(info);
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
                let types = types.collect::<Result<Vec<_>>>()?;
                ops::check(n, &types)?;
                info.faults = can_fail(n, &types)?;
                self.table.add(Full::Array(declared()?))?
            }
            _ => return Err(InvalidProgram),
        };
        info.results = vec![y];
        Ok(inner.finish(info))
    }
    /// The state enters a region only as the carry of a scan. A value that stays
    /// the same in every step is not a key either, since each step would use it.
    fn closed(&self, args: &[usize], repeated: bool) -> Result<()> {
        let rows = args.iter().map(|&i| &self.table.rows[i]);
        legal(!rows.into_iter().any(|r| r.state || repeated && r.key))
    }
}

/// What an operation takes over from its regions.
#[derive(Default)]
struct Inner {
    loops: bool,
    faults: bool,
}
impl Inner {
    fn add(&mut self, summary: Rc<Summary>) -> Vec<usize> {
        self.loops |= summary.loops;
        self.faults |= summary.faults;
        summary.results.clone()
    }
    fn finish<'a>(&self, mut info: Info<'a>) -> Info<'a> {
        info.loops |= self.loops;
        info.faults |= self.faults;
        info
    }
}
