use mf_air::{AirBuilder, Dim, Limits, Op, Type, registry::Entry};
use mf_platform::{
    authority::{Actor, Call, Constraint, Factor, Permit, Policy, Right, Scope},
    broker::{Broker, Local, Segments},
    store::Config,
};
use mf_types::{Bytes, DomainId, ProjectId};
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

pub fn open(path: &Path, limit: Bytes) -> Segments {
    let config = Config::new(
        Some(30.),
        limit,
        Bytes::new(1 << 20),
        Bytes::new(1 << 30),
        Bytes::new(1 << 20),
    )
    .unwrap();
    let scope = Scope {
        domain: DomainId::from_raw(1),
        project: ProjectId::from_raw(1),
        incarnation: 1,
    };
    for dir in ["catalog", "control", "project", "backup"] {
        std::fs::create_dir_all(path.join(dir)).unwrap();
    }
    let catalog = path.join("catalog");
    let open = if catalog.join("catalog.sqlite").exists() {
        Broker::open
    } else {
        Broker::create
    };
    let mut broker = open(
        &catalog,
        scope,
        config,
        Local {
            control: path.join("control"),
            project: path.join("project"),
            backup: path.join("backup"),
            key: [0x17; 32],
            store_id: 1,
            generation: 1,
        },
    )
    .unwrap();
    let actor = Actor {
        principal: 1,
        session: 1,
        audience: 1,
        purpose: 1,
        recipient: 1,
        attempt: 1,
    };
    let c = Call {
        actor,
        grant: 1,
        now: 1,
    };
    let policy = Policy {
        factors: Factor::ALL
            .into_iter()
            .map(|f| (f, Constraint::Rights([Right::Read, Right::WriteNew].into())))
            .collect(),
        extension: false,
        campaign: false,
        revision: 1,
    };
    if broker.list(c).is_err() {
        broker
            .grant(
                c,
                Permit {
                    policy,
                    expires: 2,
                    parent: None,
                    objects: None,
                    quota: 1 << 20,
                },
            )
            .unwrap();
    }
    broker.segments(c)
}

pub const LIMITS: Limits = Limits {
    bytes: 4096,
    nodes: 8,
    items: 32,
    depth: 8,
};

pub fn sum(second: u32, renumber: bool) -> (AirBuilder, usize, [Entry; 2]) {
    let mut b = AirBuilder::new();
    let ty = Type::f32([Dim::Lit(1)]);
    let x = Op::builtin("input", ty.clone(), 1);
    let y = Op::builtin("input", ty.clone(), second);
    let add = Op::builtin("add", ty, 0);
    let lock = [&x, &add].map(|op| Entry::record(op.def.clone()).unwrap());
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
