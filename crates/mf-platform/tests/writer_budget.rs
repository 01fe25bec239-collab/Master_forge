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

#[test]
fn closed_dispute() {
    let mut l = Ledger::new(0, money(10)).unwrap();
    assert_eq!(l.open(0, 1, money(2)), Opened);
    assert_eq!(l.admit_op(1, req(1, 2)), Admitted);
    assert_eq!(l.settle(1, key(1), post(1, 2)), Posted);
    assert_eq!(l.release(1, key(1), 1), Released);
    assert_eq!(l.close(1), Closed);
    for amount in [8, 8, 4] {
        assert_eq!(l.settle(1, key(1), post(1, amount)), SettlementConflict);
        assert_eq!(l.balance(0, Money).reserved, 6);
        assert!(l.state(0).unwrap().frozen);
    }
    assert_eq!(l.admit_op(0, req(2, 8)), Refused);
}
#[test]
fn fuel_dispute() {
    let mut l = Ledger::new(0, [(Fuel, 10)].into()).unwrap();
    let r = |i| Request {
        upper: Amounts::new(),
        ..req(i, 0)
    };
    assert_eq!(l.admit_op(0, r(1)), Admitted);
    let p = Posting {
        delta: Amounts::new(),
        ..post(1, 0)
    };
    assert_eq!(l.settle(0, key(1), p.clone()), Posted);
    assert_eq!(
        l.settle(
            0,
            key(1),
            Posting {
                final_packet: true,
                ..p
            }
        ),
        SettlementConflict
    );
    assert_eq!(l.admit_op(0, r(2)), Refused);
}
#[test]
fn matching_reconciliation_only() {
    let mut l = ledger();
    l.admit_op(0, req(1, 8));
    l.settle(0, key(1), post(1, 2));
    l.release(0, key(1), 1);
    for i in [2, 3] {
        assert_eq!(l.settle(0, key(1), post(i, 2)), SettlementConflict);
    }
    for i in [2, 3] {
        let p = Posting {
            reconciled: true,
            ..post(i, 2)
        };
        assert_eq!(l.settle(0, key(1), p.clone()), Posted);
        assert_eq!(l.settle(0, key(1), p), Replay);
        assert_eq!(l.state(0).unwrap().frozen, i == 2);
    }
    assert_eq!(l.balance(0, Money).reserved, 0);
    assert_eq!(l.balance(0, Money).spent, 6);
    assert_eq!(l.release(0, key(1), 1), Replay);
}
#[test]
fn coverage_lifetime() {
    let mut l = blocked();
    let covered = |id, node, amount| Request {
        covered_by: Some(node),
        ..req(id, amount)
    };
    assert_eq!(l.admit_op(0, covered(1, 99, 1)), Invalid);
    assert!(l.state(0).unwrap().ops.is_empty());
    assert_eq!(l.admit_op(0, req(1, 4)), Waits);
    assert_eq!(l.mark_uncertain(1), Held);
    assert_eq!(l.admit_op(0, covered(2, 1, 1)), Admitted);
    assert_eq!(l.admit_op(0, covered(3, 1, 3)), Waits);
    assert_eq!(l.close(1), Closed);
    assert_eq!(l.admit(0, key(3)), Admitted);
    assert_eq!(l.admit_op(0, covered(2, 1, 1)), Admitted);
    assert_eq!(l.admit_op(0, covered(4, 1, 1)), Invalid);
    assert!(!l.state(0).unwrap().ops.contains_key(&key(4)));
}
#[test]
fn open_overflow() {
    let mut l = Ledger::new(0, [(Fuel, 1), (Money, u64::MAX)].into()).unwrap();
    assert_eq!(l.admit_op(0, req(1, u64::MAX)), Admitted);
    assert_eq!(l.open(0, 1, [(Fuel, 1), (Money, 1)].into()), Overflow);
    assert!(l.state(1).is_none());
}
#[test]
fn closed_stop() {
    let mut l = blocked();
    assert_eq!(l.close(1), Closed);
    let s = l.state(1).unwrap().clone();
    assert_eq!(l.stop(1), Refused);
    assert_eq!(l.state(1), Some(&s));
}
#[test]
fn past_final_packet() {
    let mut l = ledger();
    l.admit_op(0, req(1, 8));
    l.settle(
        0,
        key(1),
        Posting {
            final_packet: true,
            ..post(1, 2)
        },
    );
    assert_eq!(l.settle(0, key(1), post(2, 1)), SettlementConflict);
}

#[test]
fn dispute_reaches_open_ancestor_as_excess() {
    let mut l = Ledger::new(0, money(10)).unwrap();
    assert_eq!(l.open(0, 1, money(4)), Opened);
    assert_eq!(l.open(1, 2, money(2)), Opened);
    assert_eq!(l.admit_op(2, req(1, 2)), Admitted);
    l.settle(2, key(1), post(1, 2));
    l.release(2, key(1), 1);
    l.close(2);
    assert_eq!(l.settle(2, key(1), post(1, 13)), SettlementConflict);
    let m = l.balance(0, Money);
    assert_eq!((m.held, m.reserved, m.excess, m.inclusive), (4, 0, 9, 2));
    assert!(l.state(0).unwrap().frozen);
}

#[test]
fn registered_cover_expires_without_invalidating_request() {
    for older in [false, true] {
        let mut l = blocked();
        if older {
            assert_eq!(l.admit_op(0, req(1, 6)), Waits);
        }
        let request = Request {
            covered_by: Some(1),
            ..req(2, 4)
        };
        assert_eq!(l.admit_op(0, request.clone()), Waits);
        assert_eq!(l.close(1), Closed);
        assert_eq!(l.admit_op(0, request), if older { Waits } else { Admitted });
        assert_eq!(l.balance(0, Money).reserved, if older { 6 } else { 4 });
    }
}
#[test]
fn retry_loses_only_the_exemption() {
    let mut l = Ledger::new(0, money(10)).unwrap();
    assert_eq!(l.open(0, 1, money(4)), Opened);
    assert_eq!(l.open(0, 2, money(5)), Opened);
    l.admit_op(1, req(1, 2));
    l.settle(1, key(1), post(1, 2));
    l.release(1, key(1), 1);
    assert_eq!(l.admit_op(0, req(2, 6)), Waits);
    assert_eq!(
        l.admit_op(
            0,
            Request {
                covered_by: Some(1),
                ..req(3, 2)
            }
        ),
        Waits
    );
    l.close(1);
    assert_eq!(l.balance(0, Money).exposure(), 7);
    assert_eq!(l.admit(0, key(3)), Waits);
    l.expire(0, key(2));
    assert_eq!(l.admit(0, key(3)), Admitted);
}
