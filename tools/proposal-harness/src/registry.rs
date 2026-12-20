//! Operations by name and version, read from the frozen inventory. The
//! registry of `mf-air` takes this place when it exists.
use mf_air::{Definition, Numerics, Op, Type};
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
    let mut reference = blake3::Hasher::new_derive_key("mf-inventory/1 op reference");
    for part in [name, version, fields.get("meaning")?] {
        reference.update(&(part.len() as u64).to_le_bytes());
        reference.update(part.as_bytes());
    }
    Some(Definition {
        external_outputs: None,
        name: name.into(),
        version: version.parse().ok()?,
        rule: (*fields.get("rule")?).into(),
        effect: (*fields.get("effect")?).into(),
        respects_nan: fields.get("respects_nan")?.parse().ok()?,
        reference: *reference.finalize().as_bytes(),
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
