//! Print an inactive proposal frame. No service connection is needed.
use ElementType::*;
use mf_sdk::air::sdk::*;

fn main() {
    let mut b = Builder::default();
    let two = b.literal(2);
    let v = b.tensor(F32, Some(F16), &[two]);
    let x = b.input(v, 0);
    let case = std::env::args().nth(1).unwrap();
    let mut edit = vec![v];
    match case.as_str() {
        "1" => {
            let w = b.weight(v, 7, 0);
            let y = b.op("mul", v, 0, &[x, w]);
            let z = b.op("mul", v, 0, &[y, w]);
            b.region(&[], &[z]);
        }
        "2" => {
            let s = b.tensor(F32, Some(F16), &[]);
            edit.push(s);
            let state = b.state(s);
            let prior = b.state_in(state, "sum");
            let a = b.param(s, 0);
            let item = b.param(s, 1);
            let total = b.op("add", s, 0, &[a, item]);
            let body = b.region(&[s, s], &[total, total]);
            let reset = b.constant(s, "00000000");
            let pair = b.tuple(&[s, v]);
            let run = b.scan(pair, body, two, 0, false, 1, &[reset, x]);
            let end = b.op("proj", s, 0, &[run]);
            let ys = b.op("proj", v, 1, &[run]);
            let saved = b.state_out(state, "sum", prior, end, 1);
            let kt = b.key("threefry2x32", 1);
            let key = b.input(kt, 41);
            b.region(&[], &[ys, saved, key]);
        }
        "3" => {
            let flag = b.guard(v, 2);
            let z = b.param(v, 0);
            let one = b.constant(v, "3f800000");
            let inc = b.op("add", v, 0, &[z, one]);
            let yes = b.region(&[v], &[inc]);
            let no = b.region(&[v], &[z]);
            let result = b.branch(v, yes, no, &[flag, x]);
            b.region(&[], &[result]);
        }
        "4" => {
            let w = b.weight(v, 7, 0);
            let model = b.region(&[], &[x, w]);
            let tap = b.param(v, 1);
            let rule = b.region(&[v, v], &[tap]);
            b.learning(model, None);
            let s = b.signal(SignalKind::Tap, x, 0, v);
            let p = b.part(7, 0, PartGroup::Local);
            b.update(rule, &[s], &[p], &[], None);
        }
        "5" => {
            let z = b.param(v, 0);
            let identity = b.region(&[v], &[z]);
            let first = b.call(v, identity, 1, &[x]);
            let second = b.call(v, identity, 1, &[x]);
            // Fixture bindings for identity and zero pullbacks.
            b.bind(first, [1; 32]);
            b.bind(second, [2; 32]);
            let model = b.region(&[], &[first, second]);
            b.learning(model, None);
        }
        _ => panic!("choose a design number"),
    }
    let floor = if std::env::args().any(|s| s == "--edit") {
        for ty in edit {
            b.floor(ty, F32);
        }
        F32
    } else {
        F16
    };
    if std::env::args().any(|s| s == "--verify") {
        verify(&case, &b.clone().finish().unwrap(), floor);
    }
    b.submit(&mut std::io::stdout().lock()).unwrap();
}

// Hand-specified Q5 ports. The Python tests compare both routes against the
// checked frame, including the floor change, without executing the design.
fn verify(case: &str, p: &mf_wire::record::Proposal, floor: ElementType) {
    use mf_wire::record::{DimensionKind, FlowKind, ValueKind};
    let v = &p.types[0];
    assert_eq!(
        (v.kind(), v.element(), v.dimensions.as_slice()),
        (ValueKind::Tensor, F32, &[0][..])
    );
    let d = &p.dimensions[0];
    assert_eq!((d.kind(), d.number()), (DimensionKind::Literal, 2));
    for ty in &p.types {
        if ty.element() == F32 {
            assert_eq!(ty.floor, Some(floor as i32))
        }
    }
    let nodes = &p.nodes;
    let input = &nodes[0];
    assert_eq!(
        (input.operation(), input.setting(), input.r#type()),
        ("input", 0, 0)
    );
    let outputs = &p.regions[p.root() as usize].results;
    let node = |at: usize, name: &str, setting: u64, inputs: &[u32]| {
        let n = &nodes[at];
        assert_eq!(
            (n.operation(), n.setting(), n.operands.as_slice()),
            (name, setting, inputs)
        );
    };
    match case {
        "1" => {
            node(1, "weight", 7, &[]);
            node(2, "mul", 0, &[0, 1]);
            node(3, "mul", 0, &[2, 1]);
            assert_eq!(outputs, &[3]);
        }
        "2" => {
            node(1, "state_in", 0, &[]);
            node(2, "param", 0, &[]);
            node(3, "param", 1, &[]);
            node(4, "add", 0, &[2, 3]);
            assert_eq!(p.regions[0].results, [4, 4]);
            node(5, "const", 0, &[]);
            node(6, "scan", 0, &[5, 0]);
            assert_eq!(nodes[6].regions, [0]);
            let f = nodes[6].flow.as_ref().unwrap();
            assert_eq!(
                (f.kind(), f.axis(), f.steps(), f.carry(), f.reverse()),
                (FlowKind::Scan, 0, 0, 1, false)
            );
            node(7, "proj", 0, &[6]);
            node(8, "proj", 1, &[6]);
            node(9, "state_out", 0, &[1, 7]);
            assert_eq!(nodes[9].flow.as_ref().unwrap().delay(), 1);
            node(10, "input", 41, &[]);
            assert_eq!(p.types[nodes[10].r#type() as usize].kind(), ValueKind::Key);
            assert_eq!(outputs, &[8, 9, 10]);
        }
        "3" => {
            // For positive length 2 the first region increments [2,3].
            assert_eq!(nodes.iter().filter(|n| n.operation() == "input").count(), 1);
            node(1, "const", 2, &[]);
            node(2, "const", d.number() as u64, &[]);
            node(3, "ge", 0, &[1, 2]);
            node(4, "param", 0, &[]);
            node(5, "const", 0x3f800000, &[]);
            node(6, "add", 0, &[4, 5]);
            node(7, "cond", 0, &[3, 0]);
            assert_eq!(nodes[7].regions, [0, 1]);
            assert_eq!(p.regions[0].results, [6]);
            assert_eq!(p.regions[1].results, [4]);
            assert_eq!(outputs, &[7]);
        }
        "4" => {
            node(1, "weight", 7, &[]);
            node(2, "param", 1, &[]);
            let l = p.learning.as_ref().unwrap();
            assert_eq!(
                (
                    l.signals[0].kind(),
                    l.signals[0].node(),
                    l.signals[0].port()
                ),
                (SignalKind::Tap, 0, 0)
            );
            assert_eq!(
                (l.parts[0].slot(), l.parts[0].group()),
                (7, PartGroup::Local)
            );
            assert_eq!(l.updates[0].signals, [0]);
            assert_eq!(l.updates[0].writes, [0]);
            assert_eq!(p.regions[l.updates[0].rule() as usize].results, [2]);
            assert_eq!(outputs, &[0, 1]);
        }
        "5" => {
            node(1, "param", 0, &[]);
            assert_eq!(p.regions[0].results, [1]);
            for (site, rule) in [(2, 1), (3, 2)] {
                node(site, "call", 1 << 32, &[0]);
                assert_eq!(nodes[site].regions, [0]);
                assert_eq!(nodes[site].derivative(), [rule; 32]);
            }
            assert_eq!(outputs, &[2, 3]);
        }
        _ => unreachable!(),
    }
}
