use super::*;
use mf_air::{AirBuilder, Dim, InfoFlow, Kind as AirKind, Reader, Row, Type, inspection};

fn width(t: &Type) -> Option<u32> {
    match t {
        Type::Tensor(_, dims) => match dims.last() {
            None => Some(1),
            Some(Dim::Lit(w)) => Some(*w),
            _ => None,
        },
        _ => None,
    }
}

/// Follow only region yields and actual data links. An ambiguous join, a
/// shared operand or a missing template has no compositional interpretation.
/// Profiles without an ordered encoding cannot supply a verification subject.
pub fn from_air(reader: &Reader) -> Result<Node, mf_air::Error> {
    inspection::validate(reader)?;
    let digest = inspection::digest(reader)?;
    let mut b = AirBuilder::new();
    for v in reader.views() {
        b.push(Row {
            kind: v.kind.clone(),
            regions: v.children.len(),
            links: v.children.iter().chain(v.operands).copied().collect(),
            derivative: v.derivative.map(|d| *d.as_bytes()),
        });
    }
    let root = b.rows().len() - 1;
    // Reader sites are already the reachable, ordered projection. Keep AIR's
    // own link IDs throughout, including two occurrences with equal meanings.
    let records = b.encode(root)?;
    let mut nodes: BTreeMap<usize, (Node, usize)> = BTreeMap::new();
    for (id, row) in b.rows().iter().enumerate() {
        let name = format!("n{id}");
        let mut parts = vec![];
        let mut depth = 0;
        for link in &row.links {
            if let Some((child, d)) = nodes.remove(link) {
                parts.push(child);
                depth = depth.max(d + 1);
            }
        }
        if depth > MAX_DEPTH {
            return Err(mf_air::Error::Limit);
        }
        let mut input = 0;
        let mut output = 0;
        let kind = match (&row.kind, parts.as_slice()) {
            (AirKind::Region(params), [body]) if params.len() <= 1 && row.links.len() == 1 => {
                input = body.input;
                output = body.output;
                Kind::Region
            }
            (AirKind::Op(op), children) if children.len() == row.links.len() && !op.external => {
                output = width(&op.ty).unwrap_or(0);
                input = children.first().map_or(output, |c| c.input);
                match (op.def.name.as_str(), children) {
                    ("call", [body]) if row.regions == 1 && body.kind == Kind::Region => {
                        Kind::Call { partial: true }
                    }
                    ("call", [body, arg]) if row.regions == 1 && body.kind == Kind::Region => {
                        input = arg.input;
                        let mut call = Node::new(
                            &format!("call{id}"),
                            Kind::Call { partial: true },
                            body.input,
                            output,
                            vec![parts.remove(0)],
                        );
                        call.air = Some(records[id].digest());
                        parts.push(call);
                        depth += 1;
                        Kind::Compose
                    }
                    (_, []) if op.info_flow() == InfoFlow::Tokenwise && output > 0 => Kind::Token,
                    (_, [child]) if op.info_flow() == InfoFlow::Tokenwise && output > 0 => {
                        let mut local = Node::new(
                            &format!("op{id}"),
                            Kind::Token,
                            child.output,
                            output,
                            vec![],
                        );
                        local.air = Some(records[id].digest());
                        parts.push(local);
                        Kind::Compose
                    }
                    _ => Kind::Unknown,
                }
            }
            _ => Kind::Unknown,
        };
        let mut n = Node::new(&name, kind, input, output, parts);
        n.air = Some(records[id].digest());
        nodes.insert(id, (n, depth));
    }
    let (node, _) = nodes.remove(&root).ok_or(mf_air::Error::Binding)?;
    if node.air != Some(digest) {
        return Err(mf_air::Error::Binding);
    }
    Ok(node)
}
