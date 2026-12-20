use mf_air::{AirBuilder, Definition, Dim, Limits, Op, Type};
use mf_platform::store::{Config, Grant, Store};
use mf_types::{Bytes, DomainId};
use std::path::{Path, PathBuf};

pub struct Fixture(pub PathBuf);

impl Fixture {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mf-{name}-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

pub fn open(path: &Path, limit: Bytes) -> Store {
    // JOIN: fixed test grant until the permission broker is available.
    let grant = Grant::fixed(DomainId::from_raw(1));
    let config = Config::new(Some(30.), limit, Bytes::new(1 << 20)).unwrap();
    Store::open(path, grant, config).unwrap()
}

pub const LIMITS: Limits = Limits {
    bytes: 4096,
    nodes: 8,
    items: 32,
    depth: 8,
};

pub fn sum(second: u32, renumber: bool) -> (AirBuilder, usize, [Definition; 2]) {
    let mut b = AirBuilder::new();
    let ty = Type::f32([Dim::Lit(1)]);
    let x = Op::builtin("input", ty.clone(), 1);
    let y = Op::builtin("input", ty.clone(), second);
    let add = Op::builtin("add", ty, 0);
    let lock = [x.def.clone(), add.def.clone()];
    // Change allocation order while preserving the ordered operand ports.
    let args = if renumber {
        let rhs = b.op(y, &[]);
        [b.op(x, &[]), rhs]
    } else {
        [b.op(x, &[]), b.op(y, &[])]
    };
    let root = b.op(add, &args);
    (b, root, lock)
}
