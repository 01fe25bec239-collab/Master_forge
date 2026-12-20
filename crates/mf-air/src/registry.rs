//! Operations by name and version, read from the frozen inventory.
use crate::meaning::derive;
use crate::{Definition, Numerics, Op, Type};
use std::{collections::BTreeMap, sync::LazyLock};

const INVENTORY: &str = include_str!("../../../schemas/inventory/v1.toml");

static TABLE: LazyLock<BTreeMap<String, Definition>> =
    LazyLock::new(|| read(INVENTORY).expect("the frozen inventory keeps its form"));

pub fn lookup(name: &str, version: u32) -> Option<&'static Definition> {
    TABLE.get(name).filter(|d| u32::from(d.version) == version)
}
pub fn names() -> impl Iterator<Item = &'static str> {
    TABLE.keys().map(String::as_str)
}
/// Every definition, for opening a sealed design.
pub fn lock() -> Vec<Definition> {
    TABLE.values().cloned().collect()
}

/// The inventory keeps one key on each line and no escapes in its text.
fn read(text: &str) -> Option<BTreeMap<String, Definition>> {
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
        if table.insert(name.to_owned(), def).is_some() {
            return None;
        }
    }
    Some(table)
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
