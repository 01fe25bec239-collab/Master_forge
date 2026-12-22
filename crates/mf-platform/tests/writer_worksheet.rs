#![forbid(unsafe_code)]
use mf_platform::ledger::{Answer::*, Key, Ledger, Posting, Request};
use mf_wire::record::Meter::Money;
fn request(operation: u64, n: u64) -> Request {
    Request {
        key: Key {
            lease: 1,
            generation: 1,
            operation,
            attempt: 1,
        },
        upper: [(Money, n)].into(),
        deadline: 100,
        covered_by: None,
    }
}
fn child(spent: u64) -> Ledger {
    let mut l = Ledger::new(0, [(Money, 10)].into()).unwrap();
    assert_eq!(l.open(0, 1, [(Money, 8)].into()), Opened);
    let r = request(1, 8);
    let k = r.key;
    assert_eq!(l.admit_op(1, r), Admitted);
    assert_eq!(
        l.settle(
            1,
            k,
            Posting {
                measurement: 1,
                sequence: 1,
                delta: [(Money, spent)].into(),
                unit_version: 1,
                scale: 1,
                final_packet: true,
                reconciled: false
            }
        ),
        Posted
    );
    assert_eq!(l.release(1, k, 1), Released);
    let b = l.balance(0, Money);
    assert_eq!((b.exposure(), b.inclusive), (8, spent.into()));
    l
}
#[test]
fn nine_rows() {
    let mut waiting = child(2);
    let four = request(2, 4);
    assert_eq!(waiting.admit_op(0, four.clone()), Waits, "row 1");
    assert_eq!(waiting.balance(0, Money).reserved, 0);
    let mut closed = waiting.clone();
    assert_eq!(closed.close(1), Closed);
    assert_eq!(closed.state(0).unwrap().ops[&four.key], Admitted, "row 2");
    assert_eq!(child(7).admit_op(0, four.clone()), Stopped, "row 3");
    let mut two = child(2);
    for id in [2, 3] {
        assert_eq!(two.admit_op(0, request(id, 6)), Waits, "row 4");
    }
    assert_eq!(two.close(1), Closed);
    let s = two.state(0).unwrap();
    assert_eq!(s.ops[&request(2, 6).key], Admitted, "row 5");
    assert_eq!(s.ops[&request(3, 6).key], Waits, "row 6");
    let mut expired = waiting.clone();
    expired.advance(four.deadline);
    expired.close(1);
    assert_eq!(expired.admit(0, four.key), DeadlinePassed, "row 7");
    assert_eq!(waiting.clone().admit_op(0, request(3, 1)), Waits, "row 8");
    assert_eq!(
        waiting.admit_op(
            0,
            Request {
                covered_by: Some(1),
                ..request(3, 1)
            }
        ),
        Admitted,
        "row 9"
    );
}
