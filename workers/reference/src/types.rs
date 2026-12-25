//! Types are static. Before any value is computed, every region that the program
//! names is checked on the declared types, also one that will never run: the body
//! of a loop without steps and the branch that is not chosen.
//!
//! The same pass follows the stored state and the keys. A program writes both as
//! arrays, so their kind comes from their use: `state_in` gives the state, and an
//! input is a key if a random operation takes it.
//!
//! A key and a state remember where they come from. Inside a region that is a
//! field of a parameter. Each operation that runs a region puts the field of its
//! own operand in that place, so two keys never change places unseen.
use super::{
    Element,
    Error::*,
    MAX_TYPE_DEPTH, Node, Number, Program, Region, Result, Type,
    inspection::{self, DType},
    nested, ops,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
};

mod floors;
use floors::Floors;

/// Where a key or a state comes from.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    /// The parameter and the position among its keys and states.
    Formal(usize, usize),
    Input(u32),
    State,
    /// Either arm of a branch.
    Choice,
}
/// A declared type together with its kind and the parts of a tuple. Equal types
/// have equal positions in the table, so a shared nested tuple is compared once.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Full {
    Array(Type),
    /// The form of a key, read from these inputs. No use as a key is seen yet.
    Open(BTreeSet<u32>),
    Key(Source),
    State {
        ty: Type,
        source: Source,
        /// It is written.
        finished: bool,
    },
    Tuple(Vec<usize>),
}
struct Row {
    full: Full,
    /// The levels of the type. A tuple, a state and a shape each add one.
    depth: usize,
    state: bool,
    key: bool,
    /// It holds narrow floats.
    narrow: bool,
    /// Some of them have no possible size if they are kept in f32.
    wide: bool,
}
#[derive(Default)]
struct Table {
    rows: Vec<Row>,
    index: HashMap<Full, usize>,
    /// The registry has no such type: it has one level too many, unless the array
    /// inside is a key, or no possible size. Any other mistake is named first.
    beyond: bool,
    /// The size of a type depends on its floor.
    wide: bool,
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
                Full::State { ty, .. } => 2 + shape(ty),
                Full::Tuple(_) => 0,
            },
            state: matches!(full, Full::State { .. }),
            key: matches!(full, Full::Key(_)),
            narrow: false,
            wide: false,
            full,
        };
        if let Full::Tuple(parts) = &row.full {
            for part in parts.iter().map(|&i| &self.rows[i]) {
                row.depth = row.depth.max(part.depth);
                row.state |= part.state;
                row.key |= part.key;
                row.narrow |= part.narrow;
                row.wide |= part.wide;
            }
            row.depth += 1;
        }
        self.level(row.depth)?;
        // Every type comes here, also the item of a scan, which no row declares.
        if let Full::Array(ty) | Full::State { ty, .. } = &row.full
            && let Type::Array(e, d) = ty
            && let Ok(e) = dtype(*e)
        {
            let kept = inspection::floored(e);
            self.beyond |= inspection::size(e, d).is_err();
            row.narrow = kept != e;
            row.wide = row.narrow && inspection::size(kept, d).is_err();
            self.wide |= row.wide
        }
        self.index.insert(row.full.clone(), self.rows.len());
        self.rows.push(row);
        Ok(self.rows.len() - 1)
    }
    fn level(&mut self, depth: usize) -> Result<()> {
        self.beyond |= depth > MAX_TYPE_DEPTH;
        if depth > MAX_TYPE_DEPTH + 1 {
            return Err(Budget);
        }
        Ok(())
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
    /// Where each state inside comes from, and whether it is written.
    fn states(&self, i: usize, found: &mut Vec<(Source, bool)>) {
        match &self.rows[i].full {
            &Full::State {
                source, finished, ..
            } => found.push((source, finished)),
            Full::Tuple(parts) if self.rows[i].state => {
                parts.iter().for_each(|&part| self.states(part, found))
            }
            _ => (),
        }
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
    /// The parameters and the results of one use, with what ties them.
    ties: [Vec<usize>; 2],
    /// It holds a loop that can run past its bound.
    loops: bool,
    /// It holds an occurrence that can fail or writes the state.
    faults: bool,
    /// The levels of regions below it, also in operations that never run.
    height: usize,
}
/// One node after its type rule.
struct Info<'a> {
    node: &'a Node,
    /// The node and the result that each operand names.
    args: Vec<(usize, usize)>,
    results: Vec<usize>,
    /// The results in the pass on the floors.
    ties: Vec<usize>,
    loops: bool,
    faults: bool,
    height: usize,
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
    floors: Floors,
    done: Done<'a>,
    /// The input slots that a random operation uses.
    keys: BTreeSet<u32>,
    /// The type that each slot of the given values is read with.
    slots: HashMap<u32, &'a Type>,
    /// Another input became a key. All types that depend on it are read again.
    again: bool,
    fuel: usize,
}
/// Check all types. The floors draw from the fuel of the run.
pub(super) fn check(program: &Program, run: &mut usize) -> Result<()> {
    // Choice of fuel, in nodes and operands.
    const FUEL: usize = 16 * mf_wire::MAX_NODES;
    let mut check = Check {
        program,
        table: Table::default(),
        floors: Floors::new(false),
        done: HashMap::new(),
        keys: BTreeSet::new(),
        slots: HashMap::new(),
        again: false,
        fuel: FUEL,
    };
    loop {
        let result = check.region("main", Place::Main, &[], 0);
        let mut floors = check.floors.on;
        if !std::mem::take(&mut check.again) {
            result?;
            if check.table.beyond || check.floors.beyond {
                return Err(Budget);
            }
            if floors {
                *run = check.fuel;
                return Ok(());
            }
            if !check.table.wide {
                return Ok(());
            }
            // Only the floors are open. They need a pass of their own.
            floors = true;
            check.fuel = *run
        }
        check.done.clear();
        check.table = Table::default();
        check.floors = Floors::new(floors)
    }
}
fn same(b: bool) -> Result<()> {
    if b { Ok(()) } else { Err(ShapeMismatch) }
}
/// The name of the element in the registry.
fn dtype(e: Element) -> Result<DType> {
    use Element as E;
    Ok(match e {
        E::Bool => DType::Bool,
        E::U8 => DType::U8,
        E::U16 => DType::U16,
        E::U32 => DType::U32,
        E::U64 => DType::U64,
        E::I8 => DType::I8,
        E::I16 => DType::I16,
        E::I32 => DType::I32,
        E::I64 => DType::I64,
        E::F8e4m3 => DType::F8E4M3,
        E::F8e5m2 => DType::F8E5M2,
        E::F16 => DType::F16,
        E::Bf16 => DType::BF16,
        E::F32 => DType::F32,
        E::F64 => DType::F64,
        E::Unspecified => return Err(ShapeMismatch),
    })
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
/// The nodes that a result of the region depends on.
fn live(region: &Region) -> Vec<bool> {
    let mut read: HashSet<&str> = region.returns.iter().map(String::as_str).collect();
    let mut live = vec![false; region.nodes.len()];
    for (live, n) in live.iter_mut().zip(&region.nodes).rev() {
        *live = n.results.iter().any(|s| read.contains(s.as_str()));
        if *live {
            read.extend(n.args.iter().map(String::as_str))
        }
    }
    live
}
/// The only scan that starts from the stored value instead of carrying the state.
/// A frozen case has this form, and no rule names such a read yet. The state has
/// two uses, this scan and its write. What is written is the carry of the scan,
/// or of the last one in a chain where each scan starts from the carry before it.
/// Like a state, such a carry has no other use.
fn cell_linked(region: &Region, live: &[bool]) -> Option<usize> {
    let state = region.nodes.iter().find(|n| n.op == "state_in")?;
    let mut uses = HashMap::<&str, Vec<(&str, usize, usize)>>::new();
    for (at, n) in region.nodes.iter().enumerate() {
        for (port, s) in n.args.iter().enumerate() {
            uses.entry(s).or_default().push((&n.op, port, at))
        }
    }
    for s in &region.returns {
        uses.entry(s).or_default().push(("return", 0, 0))
    }
    let of = |n: &Node| uses.get(n.results.first()?.as_str()).map(Vec::as_slice);
    let (start, write) = match *of(state)? {
        [("scan", 0, at), ("state_out", 0, out)] | [("state_out", 0, out), ("scan", 0, at)] => {
            (at, out)
        }
        _ => return None,
    };
    let mut last = start;
    loop {
        match *of(&region.nodes[last])? {
            // A later node, so the walk ends in a malformed region too.
            [("scan", 0, next)] if next > last => last = next,
            [("state_out", 1, out)] if out == write && live[out] => return Some(start),
            _ => return None,
        }
    }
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
    fn need(&mut self, inputs: &BTreeSet<u32>) -> Result<usize> {
        self.keys.extend(inputs);
        self.again = true;
        self.table.add(Full::Key(Source::Choice))
    }
    /// The common type of two branches, or of a carry and its next value. A key
    /// and a state keep their source through a loop. Only a branch has chosen
    /// between two keys.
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
                legal(!carry || *next == Source::Choice)?;
                Full::Key(Source::Choice)
            }
            (Full::State { ty: x, .. }, Full::State { ty: y, .. }) if x == y => {
                return Err(InvalidProgram);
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
    /// The type with another source for each of its keys and states.
    fn sources(&mut self, at: usize, new: &mut impl FnMut(Source) -> Source) -> Result<usize> {
        if !self.table.tracked(at) {
            return Ok(at);
        }
        self.spend(1)?;
        let mut full = self.table.rows[at].full.clone();
        match &mut full {
            Full::Key(source) | Full::State { source, .. } => *source = new(*source),
            Full::Tuple(parts) => {
                for part in parts {
                    *part = self.sources(*part, new)?
                }
            }
            Full::Array(_) | Full::Open(_) => (),
        }
        self.table.add(full)
    }
    /// Run a region on these operands. Inside, each source is a field of a
    /// parameter. Outside, it is what the operand has there.
    fn enter(
        &mut self,
        inner: &mut Inner,
        name: &'a str,
        (place, depth): (Place, usize),
        (args, ties): (&[usize], &[usize]),
    ) -> Result<(Vec<usize>, Vec<usize>)> {
        let (mut params, mut actual) = (vec![], vec![]);
        for (i, &at) in args.iter().enumerate() {
            let mut found = vec![];
            params.push(self.sources(at, &mut |source| {
                found.push(source);
                Source::Formal(i, found.len() - 1)
            })?);
            actual.push(found);
        }
        let summary = self.region(name, place, &params, depth)?;
        inner.loops |= summary.loops;
        inner.faults |= summary.faults;
        inner.height = inner.height.max(1 + summary.height);
        let results = summary.results.iter().map(|&at| {
            self.sources(at, &mut |source| match source {
                Source::Formal(i, k) => actual[i][k],
                source => source,
            })
        });
        let results = results.collect::<Result<_>>()?;
        let mut copies = HashMap::new();
        let [given, gives] = &summary.ties;
        for (&formal, &actual) in given.iter().zip(ties) {
            let formal = self.floors.again(&mut copies, formal);
            self.floors.tie(actual, formal)
        }
        let gives = gives.iter().map(|&at| self.floors.again(&mut copies, at));
        let gives = gives.collect();
        Ok((results, gives))
    }
    fn region(
        &mut self,
        name: &'a str,
        place: Place,
        params: &[usize],
        depth: usize,
    ) -> Result<Rc<Summary>> {
        nested(depth)?;
        let key = (name, place, params.to_vec());
        if let Some(summary) = self.done.get(&key) {
            // It may have been on a higher level before.
            nested(depth + summary.height)?;
            return Ok(summary.clone());
        }
        let region = self.program.regions.get(name).ok_or(InvalidProgram)?;
        let live = live(region);
        let linked = match place {
            Place::Main => cell_linked(region, &live),
            _ => None,
        };
        let formals = params.iter().map(|&ty| self.floors.value(&self.table, ty));
        let formals: Vec<_> = formals.collect();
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
            let ties: Vec<_> = args.iter().map(|&(i, k)| infos[i].ties[k]).collect();
            let place = (place, linked == Some(at));
            let mut info = self.node(n, place, (&types, &ties), (params, &formals), depth + 1)?;
            info.args = args;
            let work = std::mem::take(&mut self.floors.work);
            self.spend(work)?;
            let count = info.results.len();
            same(count == n.results.len() && count == n.types.len())?;
            for (k, (name, ty)) in n.results.iter().zip(&n.types).enumerate() {
                let actual = match &self.table.rows[info.results[k]].full {
                    Full::Array(ty) | Full::State { ty, .. } => ty,
                    Full::Open(_) | Full::Key(_) => pair(),
                    Full::Tuple(_) => &Type::Tuple,
                };
                same(actual == ty)?;
                if let Type::Array(e, d) = ty {
                    super::numbers::supported(*e, &n.op)?;
                    inspection::array(dtype(*e)?, d).map_err(|_| Budget)?
                }
                // One given value has one type, wherever it is read.
                if matches!(n.op.as_str(), "input" | "weight") {
                    same(*self.slots.entry(n.word).or_insert(ty) == ty)?
                }
                legal(env.insert(name, (at, k)).is_none())?;
            }
            // Several results, or one that is a tuple, are the parts of one more.
            if !n.regions.is_empty() {
                let deepest = info.results.iter().map(|&i| self.table.rows[i].depth);
                self.table.level(1 + deepest.max().unwrap_or(0))?;
            }
            infos.push(info);
        }
        let returns = region
            .returns
            .iter()
            .map(|s| env.get(s.as_str()).copied().ok_or(InvalidProgram))
            .collect::<Result<Vec<_>>>()?;
        let loops = self.flow(&infos, &live, &returns, params, place)?;
        let summary = Rc::new(Summary {
            results: returns.iter().map(|&(i, k)| infos[i].results[k]).collect(),
            ties: [
                formals,
                returns.iter().map(|&(i, k)| infos[i].ties[k]).collect(),
            ],
            loops,
            faults: infos.iter().any(|i| i.faults),
            height: infos.iter().map(|i| i.height).max().unwrap_or(0),
        });
        self.done.insert(key, summary.clone());
        Ok(summary)
    }

    /// The rules on the use of a value. The answer says whether the region holds
    /// a loop that can run past its bound.
    fn flow(
        &self,
        infos: &[Info],
        live: &[bool],
        returns: &[(usize, usize)],
        params: &[usize],
        place: Place,
    ) -> Result<bool> {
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
        let mut read = HashSet::new();
        // The states that the region still has to give back.
        let mut open = vec![];
        params
            .iter()
            .for_each(|&ty| self.table.states(ty, &mut open));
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
                legal(read.insert((&n.op, n.word)))?
            }
            if n.op == "state_in" {
                open.push((Source::State, false))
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
        // No step drops the state.
        for (i, info) in infos.iter().enumerate().filter(|&(i, _)| live[i]) {
            for (k, &ty) in info.results.iter().enumerate() {
                for (p, &part) in self.table.parts(ty).iter().enumerate() {
                    legal(!self.table.rows[part].state || uses.contains(&(i, k, p)))?
                }
            }
        }
        // Each state comes back once, from its own source. At the end of the
        // program it is written. A program that only reads the state, and gives
        // nothing else, is the one frozen exception.
        let only_read = matches!(returns, [(i, _)] if infos[*i].node.op == "state_in");
        let mut back = vec![];
        for &(i, k) in returns {
            self.table.states(infos[i].results[k], &mut back)
        }
        for (source, finished) in back {
            legal(finished || only_read || place != Place::Main)?;
            let at = open.iter().position(|&(from, _)| from == source);
            open.swap_remove(at.ok_or(InvalidProgram)?);
        }
        legal(open.is_empty())?;
        Ok(previous.is_some())
    }

    fn node(
        &mut self,
        n: &'a Node,
        (place, reads_state): (Place, bool),
        (args, ties): (&[usize], &[usize]),
        (params, formals): (&[usize], &[usize]),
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
            ties: vec![],
            loops: false,
            faults: false,
            height: 0,
            reads_state: false,
        };
        // The written state goes to the end of the program and nowhere else.
        let stored =
            |&i: &usize| matches!(self.table.rows[i].full, Full::State { finished: true, .. });
        legal(!args.iter().any(stored))?;
        let mut inner = Inner::default();
        let y = match (n.op.as_str(), args, n.regions.as_slice()) {
            ("input", [], []) => {
                let ty = declared()?;
                self.table.add(if ty != *pair() {
                    Full::Array(ty)
                } else if self.keys.contains(&n.word) {
                    Full::Key(Source::Input(n.word))
                } else {
                    Full::Open([n.word].into())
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
                self.table.add(Full::State {
                    ty: declared()?,
                    source: Source::State,
                    finished: false,
                })?
            }
            ("state_out", &[old, next], []) => {
                legal(place == Place::Main)?;
                let mut full = self.table.rows[old].full.clone();
                let Full::State { ty, finished, .. } = &mut full else {
                    return Err(InvalidProgram);
                };
                same(self.table.read(next)? == ty)?;
                *finished = true;
                info.faults = true;
                self.table.add(full)?
            }
            ("call", _, [body]) => {
                self.closed(args, false)?;
                (info.results, info.ties) =
                    self.enter(&mut inner, body, (Place::Inner, depth), (args, ties))?;
                return Ok(inner.finish(info));
            }
            ("cond", [c, rest @ ..], [yes, no]) => {
                same(self.table.read(*c)?.array()? == (Element::Bool, &[]))?;
                self.closed(rest, false)?;
                let rest = (rest, &ties[1..]);
                let (yes, ties) = self.enter(&mut inner, yes, (Place::Inner, depth), rest)?;
                let (no, others) = self.enter(&mut inner, no, (Place::Inner, depth), rest)?;
                same(yes.len() == no.len())?;
                for (&a, b) in ties.iter().zip(others) {
                    self.floors.tie(a, b)
                }
                info.ties = ties;
                let pairs = yes.into_iter().zip(no);
                let ys = pairs.map(|(a, b)| self.join(a, b, false));
                info.results = ys.collect::<Result<_>>()?;
                return Ok(inner.finish(info));
            }
            ("while", &[carry, ref rest @ ..], [test, body]) => {
                n.bound.ok_or(SettingInvalid)?;
                self.closed(&[carry], false)?;
                self.closed(rest, true)?;
                let place = (Place::Predicate, depth);
                let (flag, _) = self.enter(&mut inner, test, place, (args, ties))?;
                let [flag] = flag[..] else {
                    return Err(ShapeMismatch);
                };
                same(self.table.read(flag)?.array()? == (Element::Bool, &[]))?;
                let (next, last) =
                    self.enter(&mut inner, body, (Place::Inner, depth), (args, ties))?;
                let [next] = next[..] else {
                    return Err(ShapeMismatch);
                };
                self.floors.tie(ties[0], last[0]);
                info.ties = vec![ties[0]];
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
                if reads_state && let Full::State { ty, .. } = self.table.rows[carry].full.clone() {
                    frame[0] = self.table.add(Full::Array(ty))?;
                    info.reads_state = true;
                }
                let mut inside = ties.to_vec();
                inside[1] = self.floors.value(&self.table, frame[1]);
                self.floors.tie(ties[1], inside[1]);
                self.floors.keep(ties[0]);
                let (ys, last) =
                    self.enter(&mut inner, body, (Place::Inner, depth), (&frame, &inside))?;
                let [next, part] = ys[..] else {
                    return Err(ShapeMismatch);
                };
                same(*self.table.read(part)? == y)?;
                let carry = self.join(frame[0], next, true)?;
                info.results = vec![carry, self.table.add(Full::Array(yt.clone()))?];
                let all = self.floors.value(&self.table, info.results[1]);
                self.floors.tie(ties[0], last[0]);
                self.floors.tie(all, last[1]);
                info.ties = vec![ties[0], all];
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
                        info.ties = vec![self.floors.value(&self.table, key); i];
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
        if info.ties.is_empty() {
            info.ties = vec![self.ties(n, y, ties, formals)]
        }
        Ok(inner.finish(info))
    }
    /// The result of an operation without regions, tied to its operands as in the
    /// registry. Only a comparison and a conversion choose another element.
    fn ties(&mut self, n: &Node, ty: usize, args: &[usize], formals: &[usize]) -> usize {
        let (floors, table) = (&mut self.floors, &self.table);
        let i = n.word as usize;
        let tied = match (n.op.as_str(), args) {
            ("param", _) => return formals[i],
            ("tuple", _) => return floors.tuple(table, ty, args),
            ("proj", &[t]) => return floors.part(table, t, i),
            ("convert", _) => &[],
            ("lt" | "ge", &[a, b]) => {
                floors.tie(a, b);
                &[]
            }
            // The condition has its own element.
            ("where", [_, values @ ..]) => values,
            _ => args,
        };
        let y = floors.value(table, ty);
        tied.iter().for_each(|&x| floors.tie(y, x));
        if n.op == "state_in" || inspection::accumulates(&n.op) {
            floors.keep(y)
        }
        y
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
    height: usize,
}
impl Inner {
    fn finish<'a>(&self, mut info: Info<'a>) -> Info<'a> {
        info.loops |= self.loops;
        info.faults |= self.faults;
        info.height = self.height;
        info
    }
}
