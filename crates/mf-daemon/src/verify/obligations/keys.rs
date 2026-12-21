use super::super::contracts::Record;
use super::*;

pub(super) fn path(parent: ObjectId, n: &Node, edge: usize) -> ObjectId {
    let mut r = Record::new("incoming-edge/1");
    r.field(parent.as_bytes());
    r.field(&n.id);
    r.field((edge as u64).to_le_bytes());
    kind(&mut r, n.kind);
    r.finish()
}

pub(super) fn subject(
    n: &Node,
    context: ObjectId,
    contract: Option<ObjectId>,
    children: &[Summary],
) -> ObjectId {
    let mut r = Record::new("ordered-subject/1");
    r.field(context.as_bytes());
    r.field(&n.id);
    r.field(n.air.as_ref().map_or(&[][..], |x| x.as_bytes()));
    r.field(contract.as_ref().map_or(&[][..], |x| x.as_bytes()));
    r.field(n.input.to_le_bytes());
    r.field(n.output.to_le_bytes());
    kind(&mut r, n.kind);
    r.field((n.rewrites.len() as u64).to_le_bytes());
    for rewrite in &n.rewrites {
        r.field(match rewrite {
            Rewrite::Insert => "insert",
            Rewrite::Elide => "elide",
        });
    }
    for child in children {
        r.field(child.subject.as_bytes());
    }
    r.finish()
}

pub(super) fn claim(
    subject: ObjectId,
    id: &str,
    o: &Obligation,
    keys: &BTreeMap<String, ObjectId>,
) -> ObjectId {
    let mut r = Record::new("template-claim/1");
    r.field(subject.as_bytes());
    r.field(id);
    r.field(o.baseline.unwrap_or("local"));
    r.field(o.diagnostic.unwrap_or(""));
    r.field([u8::from(o.failed_rule())]);
    for dep in &o.deps {
        r.field(dep);
        r.field(keys[dep].as_bytes());
    }
    r.finish()
}

fn kind(r: &mut Record, k: Kind) {
    let (tag, args): (&str, Vec<u32>) = match k {
        Kind::Token => ("token", vec![]),
        Kind::Reverse => ("reverse", vec![]),
        Kind::Unknown => ("unknown", vec![]),
        Kind::Region => ("region", vec![]),
        Kind::Compose => ("compose", vec![]),
        Kind::Cond => ("cond", vec![]),
        Kind::Residual => ("residual", vec![]),
        Kind::Call { partial } => ("call", vec![u32::from(partial)]),
        Kind::Width { factor } => ("width", vec![factor]),
        Kind::Scan {
            steps,
            width,
            start,
        } => ("scan", vec![steps, width, start]),
    };
    r.field(tag);
    for v in args {
        r.field(v.to_le_bytes());
    }
}

// AIR ordered identity covers primal semantics. Extend only claims that
// consume derivatives with the ordered closure of occurrence overrides.
pub(super) fn gradient(n: &Node, subject: ObjectId, children: &[Summary]) -> ObjectId {
    let mut r = Record::new("derivative-closure/1");
    r.field(subject.as_bytes());
    r.field(n.derivative.as_ref().map_or(&[][..], |x| x.as_bytes()));
    for child in children {
        r.field(child.gradient.as_bytes());
    }
    r.finish()
}
