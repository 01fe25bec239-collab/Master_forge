use super::*;
use mf_air::{AirBuilder, Dim, InfoFlow, Kind as AirKind, Reader, Row, Type, inspection};

fn width(t: &Type) -> Option<u32> {
    match t {
        Type::Tensor(_, dims) => match dims.as_slice() {
            [] => Some(1),
            [Dim::Lit(w)] => Some(*w),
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
                input = match params.as_slice() {
                    [parameter] => width(parameter).unwrap_or(0),
                    _ => body.input,
                };
                output = body.output;
                if input == 0 || output == 0 || body.kind == Kind::Unknown {
                    Kind::Unknown
                } else {
                    Kind::Region
                }
            }
            (AirKind::Op(op), children) if children.len() == row.links.len() && !op.external => {
                output = width(&op.ty).unwrap_or(0);
                input = children.first().map_or(output, |c| c.input);
                let derivative = row.derivative.map(|rule| op.def.derivative_meaning(rule));
                match (op.def.name.as_str(), children) {
                    _ if output == 0 || children.iter().any(|c| c.kind == Kind::Unknown) => {
                        Kind::Unknown
                    }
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
                        call.synthetic = true;
                        call.derivative = derivative;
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
                        local.synthetic = true;
                        local.derivative = derivative;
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
        if let AirKind::Op(op) = &row.kind
            && kind != Kind::Compose
        {
            n.derivative = row.derivative.map(|rule| op.def.derivative_meaning(rule));
        }
        nodes.insert(id, (n, depth));
    }
    let (node, _) = nodes.remove(&root).ok_or(mf_air::Error::Binding)?;
    if node.air != Some(digest) {
        return Err(mf_air::Error::Binding);
    }
    Ok(node)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mf_air::{Arena, Op};
    fn read(b: &AirBuilder, root: usize) -> Node {
        let mut arena = Arena::default();
        let root = arena.intern(b, root).unwrap();
        from_air(&arena.read(root).unwrap()).unwrap()
    }
    fn vector(w: u32) -> Type {
        Type::f32([Dim::Lit(w)])
    }
    fn neg(d: u8, value: u32) -> Node {
        let mut b = AirBuilder::new();
        let x = b.op(Op::builtin("const", vector(4), value), &[]);
        let y = b.op(Op::builtin("neg", vector(4), 0), &[x]);
        b.bind(y, [d; 32]).unwrap();
        let root = b.region(&[], &[y]);
        read(&b, root)
    }
    fn contracts(n: &Node) -> Contracts {
        let mut db = Contracts::default();
        let mut work = vec![n];
        while let Some(node) = work.pop() {
            let mut c = Contract::standard(false);
            if node.id == "n1" || node.id == "n2" {
                c.clauses.insert(Clause::Gradient("out".into()));
            }
            if db.applicability(&node.subject()).is_none() {
                let key = db.put_contract(c).unwrap();
                db.attach(node.subject(), key).unwrap();
            }
            work.extend(&node.children);
        }
        db
    }
    #[test]
    fn region_and_call_use_declared_parameter() {
        let mut b = AirBuilder::new();
        let x = b.op(Op::builtin("const", vector(4), 0), &[]);
        let r = b.region(&[vector(5)], &[x]);
        let n = read(&b, r);
        assert_eq!((n.input, n.output), (5, 4));
        for width in [4, 5] {
            let mut db = contracts(&n);
            let mut c = Contract::standard(false);
            c.domain = (width, width);
            c.supersedes = db.applicability(&n.subject());
            let key = db.put_contract(c).unwrap();
            db.attach(n.subject(), key).unwrap();
            let mut g = obligations(&n, &db, Preset::Balanced).unwrap();
            let r = Receipt::test(&g, "n1/shape", State::Proven, Evidence::Replay);
            assert_eq!(g.record("n1/shape", r).is_ok(), width == 5);
        }
        let a = b.op(Op::builtin("input", vector(5), 0), &[]);
        let y = b.apply(Op::builtin("call", vector(4), 0), &[r], &[a]);
        let call = read(&b, y);
        assert_eq!((call.input, call.output), (5, 4));
        assert_eq!(
            generate(&call).unwrap().checks["n3/edge_width"].edge,
            Some((5, 5))
        );
        assert!(matches!(call.children[1].subject(), Subject::Local(_)));
    }
    #[test]
    fn refuse_lossy_widths() {
        for dims in [
            [Dim::Lit(4), Dim::Lit(5)],
            [Dim::Var("T".into()), Dim::Lit(4)],
        ] {
            let mut b = AirBuilder::new();
            let ty = Type::f32(dims);
            let x = b.op(Op::builtin("input", ty.clone(), 0), &[]);
            let y = b.op(Op::builtin("neg", ty, 0), &[x]);
            let n = read(&b, y);
            assert_eq!(n.kind, Kind::Unknown);
            assert_eq!(n.children[0].kind, Kind::Unknown);
        }
    }
    #[test]
    fn one_attachment_per_air_site() {
        let n = neg(1, 0);
        let mut db = Contracts::default();
        let mut c = Contract::standard(false);
        c.clauses.insert(Clause::Gradient("out".into()));
        let id = db.put_contract(c).unwrap();
        db.attach(n.children[0].subject(), id).unwrap();
        let g = obligations(&n, &db, Preset::Balanced).unwrap();
        assert!(g.checks.contains_key("n1.out/gradient"));
        assert!(!g.checks.contains_key("op1.out/gradient"));
    }
    #[test]
    fn derivative_edit_preserves_only_primal_claims() {
        let n = neg(1, 0);
        let db = contracts(&n);
        let mut g = obligations(&n, &db, Preset::Frontier).unwrap();
        let kernel = Evidence::Kernel {
            g1_to_g4: true,
            six_kernels: true,
            workload: false,
            numerical: false,
        };
        for id in ["n1.out/gradient", "n2.out/gradient", "n2/shape"] {
            g.record(id, Receipt::test(&g, id, State::Proven, kernel))
                .unwrap();
        }
        let same = reverify(&g, &neg(1, 0)).unwrap();
        let changed = reverify(&g, &neg(2, 0)).unwrap();
        for id in ["n1.out/gradient", "n2.out/gradient"] {
            assert_eq!(same.status(id), Some(&State::Proven));
            assert_eq!(changed.status(id), Some(&State::Unverified));
        }
        assert_eq!(changed.status("n2/shape"), Some(&State::Proven));
        assert_ne!(changed.key("n2/sign_off"), g.key("n2/sign_off"));
    }
    #[test]
    fn air_rewrites_require_a_new_design() {
        let n = neg(1, 0);
        assert!(n.clone().with_rewrites(vec![Rewrite::Insert]).is_err());
        assert!(n.with_rewrites(vec![Rewrite::Insert]).is_err());
        let local = Node::new("x", Kind::Token, 4, 4, vec![]);
        assert!(local.with_rewrites(vec![Rewrite::Insert]).is_ok());
    }
    #[test]
    fn changed_air_content_changes_keys_with_equal_local_widths() {
        let a = generate(&neg(1, 0)).unwrap();
        let b = generate(&neg(1, 1)).unwrap();
        assert_ne!(a.key("n0/shape"), b.key("n0/shape"));
        assert_ne!(a.key("n2/shape"), b.key("n2/shape"));
    }
}
