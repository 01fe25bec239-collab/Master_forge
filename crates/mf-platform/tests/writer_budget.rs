#![forbid(unsafe_code)]
use mf_platform::ledger::{Answer::*, *};
use mf_wire::record::Meter::{Fuel, Money};
fn money(n: u64) -> Amounts {
    [(Money, n)].into()
}
fn key(op: u64) -> Key {
    Key {
        lease: 1,
        generation: 1,
        operation: op,
        attempt: 1,
    }
}
fn req(id: u64, n: u64) -> Request {
    Request {
        key: key(id),
        upper: money(n),
        covered_by: None,
        deadline: 100,
    }
}
fn post(id: u64, n: u64) -> Posting {
    Posting {
        measurement: id,
        delta: money(n),
        sequence: id,
        unit_version: 1,
        scale: 1,
        final_packet: false,
        reconciled: false,
    }
}
fn ledger() -> Ledger {
    Ledger::new(0, [(Money, 10), (Fuel, 10)].into()).unwrap()
}
#[test]
fn liability() {
    let mut l = ledger();
    assert_eq!(l.admit_op(0, req(1, 6)), Admitted);
    assert_eq!(l.settle(0, key(1), post(1, 2)), Posted);
    assert_eq!(l.settle(0, key(1), post(1, 2)), Replay);
    let m = l.balance(0, Money);
    assert_eq!((m.spent, m.reserved, m.exposure()), (2, 4, 6));
    let mut copy = l.clone();
    assert_eq!(copy.release(0, key(1), 1), Released);
    assert_eq!(copy.balance(0, Money).reserved, 0);
    for changed in [
        Posting {
            final_packet: true,
            ..post(1, 2)
        },
        post(1, 3),
    ] {
        let mut copy = l.clone();
        assert_eq!(copy.settle(0, key(1), changed), SettlementConflict);
        assert_eq!(copy.release(0, key(1), 1), Held);
        assert_eq!(copy.balance(0, Money).reserved, 4);
        assert_eq!(copy.admit_op(0, req(2, 1)), Refused);
    }
    assert_eq!(
        l.settle(
            0,
            key(1),
            Posting {
                final_packet: true,
                ..post(3, 1)
            }
        ),
        Posted
    );
    assert_eq!(l.release(0, key(1), 3), Held);
    assert_eq!(l.balance(0, Money).reserved, 3);
}
#[test]
fn nested_late() {
    for closed in [false, true] {
        for delta in [2, 4] {
            let mut l = ledger();
            assert_eq!(l.open(0, 1, [(Money, 10), (Fuel, 6)].into()), Opened);
            assert_eq!(l.open(1, 2, [(Money, 6), (Fuel, 3)].into()), Opened);
            for n in [1, 2] {
                assert_eq!(l.admit_op(n, req(n, 4)), Admitted);
                assert_eq!(l.settle(n, key(n), post(1, 4)), Posted);
                assert_eq!(l.release(n, key(n), 1), Released);
            }
            assert_eq!(l.close(2), Closed);
            if closed {
                assert_eq!(l.close(1), Closed);
            }
            let late = Posting {
                reconciled: true,
                ..post(2, delta)
            };
            assert_eq!(l.settle(2, key(2), late.clone()), Posted);
            assert_eq!(l.settle(2, key(2), late), Replay);
            let m = l.balance(0, Money);
            assert_eq!(m.inclusive, 8 + delta as u128);
            assert_eq!(m.exposure(), m.inclusive);
            assert_eq!(m.held, if closed { 0 } else { 10 });
            assert_eq!(l.balance(0, Fuel).spent, 6);
            assert_eq!(l.state(0).unwrap().frozen, delta == 4);
        }
    }
}
fn blocked() -> Ledger {
    let mut l = Ledger::new(0, money(10)).unwrap();
    assert_eq!(l.open(0, 1, money(8)), Opened);
    assert_eq!(l.admit_op(1, req(3, 2)), Admitted);
    assert_eq!(l.settle(1, key(3), post(1, 2)), Posted);
    assert_eq!(l.release(1, key(3), 1), Released);
    l
}
#[test]
fn two_waiters() {
    let base = blocked();
    let mut seed = 13u64;
    for _ in 0..10_000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let a = 1 + (seed >> 63);
        let b = 3 - a;
        let mut l = base.clone();
        assert_eq!(l.admit_op(0, req(a, 6)), Waits);
        assert_eq!(l.admit_op(0, req(b, 6)), Waits);
        assert_eq!(l.close(1), Closed);
        let s = l.state(0).unwrap();
        assert_eq!((s.ops[&key(a)], s.ops[&key(b)]), (Admitted, Waits));
        assert_eq!(l.balance(0, Money).exposure(), 8);
    }
}
#[test]
fn pending_deadline_and_nonrefundable_fuel() {
    let mut l = blocked();
    assert_eq!(l.admit_op(0, req(1, 4)), Waits);
    assert_eq!(l.admit_op(0, req(1, 1)), OpConflict);
    l.advance(100);
    assert_eq!(l.close(1), Closed);
    assert_eq!(l.admit(0, key(1)), DeadlinePassed);
    let mut l = ledger();
    let mut r = req(1, 0);
    r.upper.insert(Fuel, 8);
    assert_eq!(l.admit_op(0, r), Admitted);
    let mut r = req(2, 0);
    r.upper.insert(Fuel, 3);
    assert_eq!(l.admit_op(0, r), Stopped);
    assert_eq!(l.admit_op(0, req(2, 0)), OpConflict);
    assert_eq!(l.balance(0, Fuel).spent, 8);
}
#[test]
fn posting_units_and_large_totals() {
    let mut l = ledger();
    assert_eq!(l.admit_op(0, req(1, 6)), Admitted);
    assert_eq!(
        l.settle(
            0,
            key(1),
            Posting {
                scale: 0,
                ..post(1, 2)
            }
        ),
        Invalid
    );
    assert_eq!(l.balance(0, Money).reserved, 6);
    for n in 1..=2 {
        assert_eq!(l.settle(0, key(1), post(n, u64::MAX)), Posted);
    }
    assert_eq!(l.balance(0, Money).spent, 2 * u128::from(u64::MAX));
    assert!(l.state(0).unwrap().frozen);
}
