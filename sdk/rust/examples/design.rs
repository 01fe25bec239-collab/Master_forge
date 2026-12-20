//! Print an inactive proposal frame. No service connection is needed.
use ElementType::*;
use mf_sdk::air::sdk::*;

fn main() {
    let mut b = Builder::default();
    let two = b.literal(2);
    let v = b.tensor(F32, Some(F16), &[two]);
    let x = b.input(v, 0);
    match std::env::args().nth(1).as_deref() {
        Some("1") => {
            let w = b.weight(v, 7, 0);
            let y = b.op("mul", v, 0, &[x, w]);
            let z = b.op("mul", v, 0, &[y, w]);
            b.region(&[], &[z]);
        }
        Some("2") => {
            let s = b.tensor(F32, Some(F16), &[]);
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
        Some("3") => {
            b.guard(v, 2);
            let boolean = b.scalar(Bool, None);
            let flag = b.input(boolean, 1);
            let z = b.param(v, 0);
            let one = b.constant(v, "3f800000");
            let inc = b.op("add", v, 0, &[z, one]);
            let yes = b.region(&[v], &[inc]);
            let no = b.region(&[v], &[z]);
            let result = b.branch(v, yes, no, &[flag, x]);
            b.region(&[], &[result]);
        }
        _ => panic!("choose a design number"),
    }
    b.submit(&mut std::io::stdout().lock()).unwrap();
}
