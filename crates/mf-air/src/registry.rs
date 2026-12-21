//! Operations by name and version, read from the frozen inventory.
use crate::meaning::derive;
use crate::{Definition, Error, InfoFlow, Numerics, Op, Type};
use std::{collections::BTreeMap, sync::LazyLock};

const INVENTORY: &str = include_str!("../../../schemas/inventory/v1.toml");

const RULES: &str = include_str!("../../../schemas/ops/v1.tsv");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub definition: Definition,
    pub ports: &'static str,
    pub setting: &'static str,
    pub meaning: &'static str,
    pub derivative: &'static str,
    pub reference: bool,
    pub errors: &'static str,
    pub cost: &'static str,
    pub state: &'static str,
    pub flow: InfoFlow,
    pub(crate) check: &'static str,
}

pub fn entry(name: &str, version: u32) -> Option<&'static Entry> {
    TABLE
        .get(name)
        .filter(|e| u32::from(e.definition.version) == version)
}

/// This profile is closed. Only an identical declaration is idempotent.
pub fn register(candidate: &Entry) -> Result<(), Error> {
    let d = &candidate.definition;
    let original = entry(&d.name, d.version.into()).ok_or(Error::Binding)?;
    original.definition.check_registration(d)?;
    if original != candidate {
        return Err(Error::Binding);
    }
    Ok(())
}

static TABLE: LazyLock<BTreeMap<String, Entry>> =
    LazyLock::new(|| read(INVENTORY).expect("the frozen inventory keeps its form"));

pub fn lookup(name: &str, version: u32) -> Option<&'static Definition> {
    entry(name, version).map(|e| &e.definition)
}
pub fn names() -> impl Iterator<Item = &'static str> {
    TABLE.keys().map(String::as_str)
}
/// Every entry, for opening a sealed design.
pub fn lock() -> Vec<Entry> {
    TABLE.values().cloned().collect()
}

/// A recorded row of the producing lock. The segment bytes name only the
/// meaning, so any wider record is compared with this build before reuse.
pub trait Locked {
    fn checked(&self) -> Result<Definition, Error>;
}
impl Locked for Definition {
    fn checked(&self) -> Result<Definition, Error> {
        Ok(self.clone())
    }
}
impl Locked for Entry {
    fn checked(&self) -> Result<Definition, Error> {
        if self.definition.external_outputs.is_none() {
            register(self)?;
        } else if self.flow != self.definition.external_flow() {
            return Err(Error::Binding);
        }
        Ok(self.definition.clone())
    }
}

/// The inventory keeps one key on each line and no escapes in its text.
fn read(text: &'static str) -> Option<BTreeMap<String, Entry>> {
    let mut rules = BTreeMap::new();
    for line in RULES.lines() {
        let [name, version, check, flow, state, cost]: [&str; 6] =
            line.split('\t').collect::<Vec<_>>().try_into().ok()?;
        if rules
            .insert(
                (name, version.parse::<u16>().ok()?),
                (check, flow, state, cost),
            )
            .is_some()
        {
            return None;
        }
    }
    let mut table = BTreeMap::new();
    for part in text.split("\n[[op]]\n").skip(1) {
        let fields: BTreeMap<&str, &str> = part
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .map(|(k, v)| (k, v.trim_matches('"')))
            .collect();
        let name = *fields.get("name")?;
        let def = match *fields.get("since")? {
            "air-core/1" => Op::builtin(name, Type::f32([]), 0).def,
            "mf-inventory/1" => new(name, &fields)?,
            _ => return None,
        };
        let (check, flow, state, cost) = rules.remove(&(name, def.version))?;
        let flow = match flow {
            "scan" => InfoFlow::ScanState,
            "regions" => InfoFlow::DerivedFromRegions,
            "random" => InfoFlow::Stochastic,
            "global" => InfoFlow::Global,
            "tokenwise" => InfoFlow::Tokenwise,
            _ => return None,
        };
        let item = Entry {
            definition: def,
            ports: fields.get("ports")?,
            setting: fields.get("setting")?,
            meaning: fields.get("meaning")?,
            derivative: fields.get("derivative")?,
            reference: fields.get("reference")?.parse().ok()?,
            errors: fields.get("errors").copied().unwrap_or("[]"),
            cost,
            state,
            flow,
            check,
        };
        if table.insert(name.to_owned(), item).is_some() {
            return None;
        }
    }
    rules.is_empty().then_some(table)
}

fn new(name: &str, fields: &BTreeMap<&str, &str>) -> Option<Definition> {
    let version = *fields.get("version")?;
    let meaning = fields.get("meaning")?.as_bytes();
    Some(Definition {
        external_outputs: None,
        name: name.into(),
        version: version.parse().ok()?,
        rule: (*fields.get("rule")?).into(),
        effect: (*fields.get("effect")?).into(),
        respects_nan: fields.get("respects_nan")?.parse().ok()?,
        reference: derive(
            "mf-inventory/1 op reference",
            &[name.as_bytes(), version.as_bytes(), meaning],
        ),
        numerics: match *fields.get("numerics")? {
            "elementwise" => Numerics::Elementwise,
            "reduction(0)" => Numerics::Reduction(0),
            _ => return None,
        },
        commutative_operands: match *fields.get("commutative_operands")? {
            "[]" => vec![],
            _ => return None,
        },
    })
}

impl crate::AirBuilder {
    /// Projection of the lock used by this root, including child regions.
    /// Each row is the whole entry with its information flow. Keep these
    /// fields outside the historical meaning digest.
    pub fn dependencies(&self, root: usize) -> Result<BTreeMap<(String, u16), Entry>, Error> {
        let graph = self.project(root)?;
        graph.check_graph()?;
        let mut used = BTreeMap::new();
        for row in graph.rows {
            if let crate::Kind::Op(op) = row.kind {
                let flow = op.info_flow();
                let d = op.def;
                let key = (d.name.clone(), d.version);
                let row = match entry(&d.name, d.version.into()) {
                    Some(original) => {
                        original.definition.check_registration(&d)?;
                        original.clone()
                    }
                    // An external declaration has no row in the table. Its
                    // definition and derived flow are all that is known.
                    None => Entry {
                        definition: d,
                        ports: "",
                        setting: "",
                        meaning: "",
                        derivative: "",
                        reference: false,
                        errors: "[]",
                        cost: "",
                        state: "",
                        flow,
                        check: "external",
                    },
                };
                if used.insert(key, row.clone()).is_some_and(|old| old != row) {
                    return Err(Error::Binding);
                }
            }
        }
        Ok(used)
    }
}
