#![forbid(unsafe_code)]
#![cfg(any(target_os = "macos", target_os = "linux"))]
use mf_platform::{authority::*, broker::*, store::Config};
use mf_types::{Bytes, DomainId, ObjectId, ObjectType, ProjectId, RequestId};
use std::{fs, path::PathBuf};
struct Dir(PathBuf, u128);
impl Dir {
    fn new() -> Self {
        static ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("writer-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        for dir in ["control", "catalog", "project", "backup"] {
            fs::create_dir(path.join(dir)).unwrap();
        }
        // Independent installations must have distinct store identities.
        Self(path, id as u128 + 1)
    }
    fn open(&self) -> Broker {
        self.connect(!self.0.join("catalog/catalog.sqlite").exists())
            .unwrap()
    }
    fn scope(&self) -> Scope {
        Scope {
            domain: DomainId::from_raw(1),
            project: ProjectId::from_raw(2),
            incarnation: 3,
        }
    }
    fn local(&self) -> Local {
        Local {
            control: self.0.join("control"),
            project: self.0.join("project"),
            backup: self.0.join("backup"),
            key: [0x42; 32],
            store_id: self.1,
            generation: 1,
        }
    }
    fn connect(&self, create: bool) -> Result<Broker> {
        self.connect_as(create, self.scope(), self.local())
    }
    fn connect_as(&self, create: bool, scope: Scope, local: Local) -> Result<Broker> {
        self.connect_with(create, scope, local, 1 << 30, 1 << 20)
    }
    fn connect_with(
        &self,
        create: bool,
        scope: Scope,
        local: Local,
        catalog_limit: u64,
        closing_space: u64,
    ) -> Result<Broker> {
        let open = if create { Broker::create } else { Broker::open };
        // Room for every fixture where each folder takes a block as well.
        let quota = Bytes::new(1 << 18);
        let [limit, closing] = [catalog_limit, closing_space].map(Bytes::new);
        let config = Config::new(Some(30.), Bytes::new(4096), quota, limit, closing);
        open(&self.0.join("catalog"), scope, config.unwrap(), local)
    }
    /// Open the catalog with this much of its limit for ordinary writes.
    fn limited(&self, ordinary: u64, closing: u64) -> Broker {
        let limit = ordinary + closing;
        self.connect_with(false, self.scope(), self.local(), limit, closing)
            .unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}
fn call() -> Call {
    Call {
        actor: Actor {
            principal: 1,
            session: 2,
            audience: 3,
            purpose: 4,
            recipient: 5,
            attempt: 6,
        },
        grant: 7,
        now: 10,
    }
}
fn setup() -> (Dir, Broker) {
    setup_at(Dir::new())
}
fn setup_at(dir: Dir) -> (Dir, Broker) {
    let mut b = dir.open();
    b.grant(
        call(),
        permit(&[
            Right::Read,
            Right::Promote,
            Right::WriteNew,
            Right::Cancel,
            Right::Execute,
        ]),
    )
    .unwrap();
    (dir, b)
}
fn proposal(id: u64, prior: Cell, data: u8) -> Proposal {
    Proposal {
        id,
        policy: 1,
        evidence_epoch: 1,
        deadline: 90,
        cells: [(1, (prior, vec![data]))].into(),
        evidence: vec![42],
    }
}
#[test]
fn one_effect() {
    let (d, mut b) = setup();
    let p = proposal(1, Cell::default(), 42);
    let review = b.review(call(), &p).unwrap();
    let id = RequestId::from_raw(1);
    let result = b.decide(call(), id, &review, Action::Accept).unwrap();
    assert_eq!(result.cells[&1].generation, 1);
    assert_eq!(result.cells[&1].object, Some(ObjectType::BLOB.id_of(&[42])));
    drop(b);
    let mut b = d.open();
    assert_eq!(
        b.decide(call(), id, &review, Action::Accept),
        Ok(result.clone())
    );
    assert_eq!(
        b.decide(call(), id, &review, Action::Reject),
        Err(Error::Conflict)
    );
    assert_eq!(
        b.decide(call(), RequestId::from_raw(2), &review, Action::Accept),
        Err(Error::Conflict)
    );
    assert_eq!(b.cell(call(), 1), Ok(result.cells[&1]));
}

#[test]
fn withdraw_before_effect_and_replay() {
    let (_d, mut b) = setup();
    let c = call();
    let a = b.review(c, &proposal(1, Cell::default(), 1)).unwrap();
    let first = RequestId::from_raw(1);
    let prior = b.decide(c, first, &a, Action::Accept).unwrap().cells[&1];
    let p = b.review(c, &proposal(2, prior, 2)).unwrap();
    let id = RequestId::from_raw(2);
    assert_eq!(
        b.decide(Call { now: 100, ..c }, id, &p, Action::Accept),
        Err(Error::NotFound)
    );
    b.revoke(c.grant).unwrap();
    assert_eq!(b.decide(c, id, &p, Action::Accept), Err(Error::NotFound));
    assert_eq!(b.decide(c, first, &a, Action::Accept), Err(Error::NotFound));
    let other = Call { grant: 8, ..c };
    b.grant(other, permit(&[Right::Read])).unwrap();
    assert_eq!(b.cell(other, 1), Ok(prior));
}
#[test]
fn factors() {
    let (_d, mut b) = setup();
    for right in [
        Right::Read,
        Right::Execute,
        Right::WriteNew,
        Right::Transfer,
        Right::Share,
        Right::Provision,
        Right::Promote,
        Right::Cancel,
        Right::PolicyAdmin,
    ] {
        for f in Factor::ALL {
            let mut p = permit(&[right]);
            p.policy.factors.remove(&f);
            assert_eq!(
                b.grant(Call { grant: 9, ..call() }, p),
                Err(Error::NotFound)
            );
        }
    }
    let mut p = permit(&[Right::Read]);
    p.policy.factors.insert(
        Factor::Campaign,
        Constraint::Inapplicable("no campaign".into()),
    );
    p.policy.campaign = true;
    assert_eq!(
        b.grant(Call { grant: 9, ..call() }, p),
        Err(Error::NotFound)
    );
    p = permit(&[Right::PolicyAdmin]);
    p.parent = Some(7);
    assert_eq!(
        b.grant(Call { grant: 9, ..call() }, p),
        Err(Error::NotFound)
    );
}
fn permit(rights: &[Right]) -> Permit {
    let factors = Factor::ALL
        .into_iter()
        .map(|f| (f, Constraint::Rights(rights.iter().copied().collect())))
        .collect();
    Permit {
        policy: Policy {
            factors,
            extension: false,
            campaign: false,
            revision: 1,
        },
        expires: 100,
        parent: None,
        objects: None,
        quota: 4096,
    }
}
#[test]
fn filtered_access() {
    let (_d, mut b) = setup();
    let c = call();
    let empty = b.list(c).unwrap();
    let p = proposal(1, Cell::default(), 42);
    let r = b.review(c, &p).unwrap();
    let id = b
        .decide(c, RequestId::from_raw(1), &r, Action::Accept)
        .unwrap()
        .cells[&1]
        .object
        .unwrap();
    let full = b.list(c).unwrap();
    assert_ne!(empty.generation, full.generation);
    assert_eq!(full.entries, vec![id]);
    let mut grant = permit(&[Right::Read]);
    grant.parent = Some(c.grant);
    grant.objects = Some([(id, 0..1)].into());
    grant.quota = 2;
    let child = Call { grant: 9, ..c };
    b.grant(child, grant).unwrap();
    assert_eq!(b.read(child, id, 0..1), Ok(vec![42]));
    assert_eq!(b.read(child, id, 0..2), Err(Error::NotFound));
    assert_eq!(b.read(child, id, 0..1), Ok(vec![42]));
    assert_eq!(b.read(child, id, 0..1), Err(Error::NotFound));
    b.revoke(c.grant).unwrap();
    assert_eq!(b.read(c, id, 0..1), Err(Error::NotFound));
    assert_eq!(b.list(child), Err(Error::NotFound));
}

#[test]
fn rollback_is_held() {
    let (d, b) = setup();
    drop(b);
    let db = d.0.join("catalog/catalog.sqlite");
    let before = fs::read(&db).unwrap();
    let mut b = d.open();
    b.revoke(call().grant).unwrap();
    let tip = b.position().unwrap();
    drop(b);
    fs::write(db, before).unwrap();
    let b = d.open();
    assert_eq!(b.position(), Some(tip));
    assert_eq!(b.list(call()), Err(Error::RecoveryOnly));
    drop(b);
    assert!(d.connect(true).is_err());
}
#[test]
fn missing_and_damaged_control() {
    let (d, b) = setup();
    drop(b);
    let file = fs::read_dir(d.0.join("control"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&file, b"broken").unwrap();
    assert_eq!(d.open().list(call()), Err(Error::RecoveryOnly));
    fs::remove_file(file).unwrap();
    assert!(d.connect(true).is_err());
    assert_eq!(d.open().list(call()), Err(Error::RecoveryOnly));
}

#[test]
fn invalidation_preserves_running_pin() {
    let (d, mut b) = setup();
    let c = call();
    let p = b.review(c, &proposal(1, Cell::default(), 4)).unwrap();
    let head = b
        .decide(c, RequestId::from_raw(1), &p, Action::Accept)
        .unwrap()
        .cells[&1];
    let pin = b.pin_campaign(c, 11, 1, head).unwrap();
    assert_eq!(b.start_under(c, 11, 21), Ok(pin.clone()));
    b.invalidate(c, 11).unwrap();
    drop(b);
    let mut b = d.open();
    assert_eq!(b.running_pin(c, 21), Ok(pin));
    assert_eq!(b.start_under(c, 11, 22), Err(Error::Conflict));
    assert!(!b.campaign(c, 11).unwrap().valid());
    assert_eq!(b.pin_campaign(c, 11, 1, head), Err(Error::Conflict));
}

use mf_platform::ledger::{Amounts, Answer, Key, Request};
use mf_wire::{
    Codec, Message,
    record::{Certainty, Fact, FactKind, Meter},
};
fn key() -> Key {
    Key {
        lease: 4,
        operation: 7,
        generation: 3,
        attempt: 41,
    }
}
fn budget(n: u64) -> Amounts {
    [
        (Meter::Money, n),
        (Meter::WallNanoseconds, 3_000_000_000),
        (Meter::Fuel, 5),
    ]
    .into()
}
fn running() -> (Dir, Broker) {
    running_at(Dir::new())
}
fn running_at(dir: Dir) -> (Dir, Broker) {
    let (d, mut b) = setup_at(dir);
    b.fund(call(), budget(10)).unwrap();
    let mut upper = budget(8);
    upper.insert(Meter::Fuel, 1);
    let req = Request {
        key: key(),
        upper,
        deadline: 80,
        covered_by: None,
    };
    let hold = Occupancy {
        cpu: 1,
        plain: 200,
        shared: 80,
    };
    assert_eq!(
        b.reserve(call(), 0, req.clone(), hold),
        Ok(Answer::Admitted)
    );
    assert_eq!(b.reserve(call(), 0, req, hold), Ok(Answer::Replay));
    (d, b)
}
// JOIN: recorded supervisor reports, synthetic callers.
fn fact(bytes: &[u8]) -> Fact {
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL).unwrap();
    let Message::Fact(f) = codec.receive(&mut &bytes[..]).unwrap().unwrap().body else {
        panic!()
    };
    f
}
const GONE: &[u8] = include_bytes!("../../../schemas/recorded/tree-gone.bin");
const QUIET: &[u8] = include_bytes!("../../../schemas/recorded/device-quiet.bin");
const BILL: &[u8] = include_bytes!("../../../schemas/recorded/bill-final.bin");
const UNKNOWN: &[u8] = include_bytes!("../../../schemas/recorded/tree-not-confirmed.bin");
#[test]
fn late_bill() {
    let (d, mut b) = running();
    let c = call();
    let stop = Fact {
        kind: Some(FactKind::StopAsked as i32),
        ..fact(GONE)
    };
    b.ack_quiesced(c, stop).unwrap();
    let late = Call { now: 99, ..c };
    let held = b.resolve(late, key()).unwrap();
    assert_eq!(
        (held.occupancy.plain, held.occupancy.shared, held.money),
        (200, 80, 8)
    );
    let idle = b.ack_quiesced(late, fact(GONE)).unwrap();
    assert_eq!(
        (
            idle.occupancy.cpu,
            idle.occupancy.plain,
            idle.occupancy.shared,
            idle.money
        ),
        (0, 0, 80, 8)
    );
    drop(b);
    let mut b = d.open();
    let quiet = b.ack_quiesced(late, fact(QUIET)).unwrap();
    assert_eq!((quiet.occupancy.shared, quiet.money), (0, 8));
    let done = b.ack_quiesced(late, fact(BILL)).unwrap();
    assert_eq!(done.money, 0);
    assert_eq!(b.ack_quiesced(late, fact(BILL)), Ok(done));
    assert_eq!(
        b.budget_state(late, 0).unwrap().meters[&Meter::Money].spent,
        2
    );
}
#[test]
fn uncertain_and_changed_bills() {
    for first in [
        fact(UNKNOWN),
        Fact {
            certainty: Some(Certainty::Unknown as i32),
            ..fact(GONE)
        },
    ] {
        let (_d, mut b) = running();
        assert!(b.ack_quiesced(call(), first).unwrap().quarantined);
        let held = b.ack_quiesced(call(), fact(GONE)).unwrap();
        assert_eq!((held.occupancy.plain, held.money), (200, 8));
    }
    let (_d, mut b) = running();
    let mut bill = fact(BILL);
    let done = b.ack_quiesced(call(), bill.clone()).unwrap();
    assert_eq!(done.occupancy.shared, 80);
    bill.used
        .iter_mut()
        .find(|v| v.meter() == Meter::Money)
        .unwrap()
        .amount = Some(3);
    assert!(b.ack_quiesced(call(), bill).unwrap().quarantined);
    assert!(b.budget_state(call(), 0).unwrap().frozen);
}

fn capture(data: &[u8]) -> Fact {
    let mut f = fact(include_bytes!(
        "../../../schemas/recorded/capture-ready.bin"
    ));
    f.object = Some(ObjectType::BLOB.id_of(data).as_bytes().to_vec());
    f
}
#[test]
fn publication() {
    let (d, mut b) = running();
    let c = call();
    let k = key();
    let data = b"validated result";
    let request = RequestId::from_raw(42);
    b.submit(c, 5, k).unwrap();
    assert_eq!(b.publish(c, 5, k, request, data), Err(Error::Conflict));
    b.ack_quiesced(c, capture(data)).unwrap();
    assert_eq!(b.publish(c, 5, k, request, data), Err(Error::Conflict));
    b.ack_quiesced(c, fact(BILL)).unwrap();
    assert_eq!(b.publish(c, 5, k, request, b"wrong"), Err(Error::Conflict));
    let result = b.publish(c, 5, k, request, data).unwrap();
    drop(b);
    let mut b = d.open();
    assert_eq!(b.publish(c, 5, k, request, data), Ok(result));
    assert_eq!(
        b.publish(c, 5, k, RequestId::from_raw(43), data),
        Err(Error::Conflict)
    );
    assert_eq!(b.read(c, result, 0..data.len() as u64), Ok(data.to_vec()));
}
#[test]
fn latest_only() {
    let (_d, mut b) = running();
    let c = call();
    let k = key();
    b.submit(c, 5, k).unwrap();
    b.ack_quiesced(c, capture(b"x")).unwrap();
    b.ack_quiesced(c, fact(BILL)).unwrap();
    let next = Key {
        generation: 4,
        attempt: 42,
        ..k
    };
    let r = Request {
        key: next,
        upper: [(Meter::Money, 3), (Meter::Fuel, 1)].into(),
        covered_by: None,
        deadline: 80,
    };
    assert_eq!(
        b.reserve(c, 0, r, Occupancy::default()),
        Ok(Answer::Admitted)
    );
    b.submit(c, 5, next).unwrap();
    assert_eq!(
        b.publish(c, 5, k, RequestId::from_raw(42), b"x"),
        Err(Error::Conflict)
    );
}
#[test]
fn stale_approval_and_old_generation() {
    let (_d, mut b) = setup();
    let c = call();
    let mut head = Cell::default();
    let mut old = Cell::default();
    for (id, value) in [(1, 1), (2, 2), (3, 1)] {
        let p = b.review(c, &proposal(id, head, value)).unwrap();
        head = b
            .decide(c, RequestId::from_raw(id.into()), &p, Action::Accept)
            .unwrap()
            .cells[&1];
        if id == 1 {
            old = head;
        }
    }
    assert_eq!(old.object, head.object);
    assert!(matches!(
        b.review(c, &proposal(4, old, 3)),
        Err(Error::Conflict)
    ));
    let p = proposal(4, head, 3);
    let review = b.review(c, &p).unwrap();
    b.advance_evidence(c, 2).unwrap();
    assert_eq!(
        b.decide(c, RequestId::from_raw(4), &review, Action::Accept),
        Err(Error::Conflict)
    );
}
#[test]
fn no_control_inside_backups() {
    use std::os::unix::fs::symlink;
    for name in ["catalog", "backup", "project"] {
        let d = Dir::new();
        fs::remove_dir(d.0.join("control")).unwrap();
        symlink(d.0.join(name), d.0.join("control")).unwrap();
        assert!(matches!(d.connect(true), Err(Error::RecoveryOnly)));
    }
}
#[test]
fn changed_identity_and_each_right() {
    let (d, mut b) = setup();
    let c = call();
    let mut wrong = c;
    wrong.actor.recipient += 1;
    assert_eq!(b.list(wrong), Err(Error::NotFound));
    let rights = [
        Right::Read,
        Right::Execute,
        Right::WriteNew,
        Right::Transfer,
        Right::Share,
        Right::Provision,
        Right::Promote,
        Right::Cancel,
        Right::PolicyAdmin,
    ];
    for (i, &right) in rights.iter().enumerate() {
        let child = Call {
            grant: 100 + i as u128,
            ..c
        };
        b.grant(child, permit(&[right])).unwrap();
        for &required in &rights {
            assert_eq!(b.authorize(child, required).is_ok(), required == right)
        }
    }
    drop(b);
    drop(d);
}
#[test]
fn orders_and_retransmission() {
    let mut schedules = 0;
    for seed in [13, 29, 43] {
        for opponent in ["reject", "modify", "cancel", "revoke", "expire", "edit"] {
            for first in [true, false] {
                for cut in 0..4 {
                    let (d, mut b) = setup();
                    let c = call();
                    let observer = Call { grant: 8, ..c };
                    b.grant(observer, permit(&[Right::Read])).unwrap();
                    let a = b.review(c, &proposal(1, Cell::default(), seed)).unwrap();
                    let other = b
                        .review(c, &proposal(2, Cell::default(), seed + 1))
                        .unwrap();
                    let db = d.0.join("catalog/catalog.sqlite");
                    drop(b);
                    let before = fs::read(&db).unwrap();
                    let mut b = d.open();
                    for (i, accept) in [first, !first].into_iter().enumerate() {
                        if cut == i * 2 {
                            drop(b);
                            b = d.open();
                        }
                        let id = RequestId::from_raw(1 + i as u128);
                        if accept {
                            let result = b.decide(c, id, &a, Action::Accept);
                            assert_eq!(result.is_ok(), first, "{seed} {opponent} {first} {cut}");
                            if cut == i * 2 + 1 {
                                drop(b);
                                b = d.open();
                            }
                            assert_eq!(b.decide(c, id, &a, Action::Accept), result);
                        } else {
                            match opponent {
                                "revoke" => b.revoke(c.grant).unwrap(),
                                "expire" => b.expire_reviews(90).unwrap(),
                                _ => {
                                    let (review, action) = match opponent {
                                        "reject" => (&a, Action::Reject),
                                        "modify" => (&a, Action::Modify),
                                        "cancel" => (&a, Action::Cancel),
                                        "edit" => (&other, Action::Accept),
                                        _ => unreachable!(),
                                    };
                                    let result = b.decide(c, id, review, action);
                                    assert_eq!(result.is_ok(), !first);
                                    if cut == i * 2 + 1 {
                                        drop(b);
                                        b = d.open();
                                    }
                                    assert_eq!(b.decide(c, id, review, action), result);
                                }
                            }
                            if matches!(opponent, "revoke" | "expire") && cut == i * 2 + 1 {
                                drop(b);
                                b = d.open();
                            }
                        }
                    }
                    let final_head = b.cell(observer, 1).unwrap();
                    let expected = if first {
                        Some(seed)
                    } else if opponent == "edit" {
                        Some(seed + 1)
                    } else {
                        None
                    };
                    assert_eq!(final_head.generation, u64::from(expected.is_some()));
                    assert_eq!(
                        final_head.object,
                        expected.map(|value| ObjectType::BLOB.id_of(&[value]))
                    );
                    drop(b);
                    let after = fs::read(&db).unwrap();
                    fs::write(&db, before).unwrap();
                    assert_eq!(d.open().cell(observer, 1), Err(Error::RecoveryOnly));
                    fs::write(&db, after).unwrap();
                    let mut b = d.open();
                    assert_eq!(b.cell(observer, 1), Ok(final_head));
                    let replay = b.decide(
                        c,
                        RequestId::from_raw(if first { 1 } else { 2 }),
                        &a,
                        Action::Accept,
                    );
                    assert_eq!(replay.is_ok(), first && opponent != "revoke");
                    schedules += 1;
                }
            }
        }
    }
    assert_eq!(schedules, 144);
}

#[test]
fn reinitialize_same_scope() {
    let (d, b) = setup();
    let pos = b.position();
    drop(b);
    assert!(matches!(d.connect(true), Err(Error::Conflict)));
    assert_eq!(d.open().position(), pos);
}
#[test]
fn direct_and_cached_after_withdrawal() {
    let (_d, mut b) = setup();
    let c = call();
    let p = b.review(c, &proposal(1, Cell::default(), 9)).unwrap();
    let id = b
        .decide(c, RequestId::from_raw(1), &p, Action::Accept)
        .unwrap()
        .cells[&1]
        .object
        .unwrap();
    let other = Call { grant: 10, ..c };
    let mut grant = permit(&[Right::Read]);
    grant.objects = Some([(id, 0..1)].into());
    b.grant(other, grant).unwrap();
    assert_eq!(b.read(other, id, 0..1), Ok(vec![9]));
    b.revoke(other.grant).unwrap();
    assert_eq!(b.read(other, id, 0..1), Err(Error::NotFound));
    assert_eq!(b.read(other, id, 0..0), Err(Error::NotFound));
}
#[test]
fn pending_grant_fence() {
    let (d, mut b) = running();
    let c = call();
    let child = Call { grant: 14, ..c };
    let mut grant = permit(&[Right::Read, Right::Execute]);
    grant.parent = Some(c.grant);
    b.grant(child, grant).unwrap();
    let k = Key {
        attempt: 42,
        ..key()
    };
    let request = Request {
        key: k,
        deadline: 60,
        covered_by: None,
        upper: [(Meter::Money, 5)].into(),
    };
    assert_eq!(
        b.reserve(child, 0, request.clone(), Occupancy::default()),
        Ok(Answer::Waits)
    );
    assert_eq!(
        b.reserve(child, 0, request, Occupancy::default()),
        Ok(Answer::Waits)
    );
    b.revoke(child.grant).unwrap();
    drop(b);
    let mut b = d.open();
    b.ack_quiesced(c, fact(BILL)).unwrap();
    let state = b.budget_state(c, 0).unwrap();
    assert_eq!(state.ops[&k], Answer::Refused);
    assert_eq!(state.meters[&Meter::Fuel].spent, 1);
}
#[test]
fn new_bill_does_not_mask_a_dispute() {
    let (_d, mut b) = running();
    let c = call();
    let k = key();
    b.submit(c, 5, k).unwrap();
    b.ack_quiesced(c, capture(b"x")).unwrap();
    b.ack_quiesced(c, fact(BILL)).unwrap();
    let post = mf_platform::ledger::Posting {
        measurement: 9,
        sequence: 2,
        delta: [(Meter::Money, 2)].into(),
        final_packet: false,
        reconciled: false,
        unit_version: 1,
        scale: 1,
    };
    assert_eq!(b.settle(c, k, post), Ok(Answer::SettlementConflict));
    assert_eq!(
        b.publish(c, 5, k, RequestId::from_raw(1), b"x"),
        Err(Error::Conflict)
    );
}
#[test]
fn deadline_fences_dispatch() {
    let (_d, mut b) = running();
    assert_eq!(
        b.submit(Call { now: 80, ..call() }, 3, key()),
        Err(Error::Conflict)
    );
}
#[test]
fn approval_needs_pinned_bytes() {
    let (d, mut b) = setup();
    let p = proposal(3, Cell::default(), 5);
    let c = call();
    let review = b.review(c, &p).unwrap();
    let digest = ObjectType::BLOB.id_of(&p.evidence).to_hex();
    let path =
        d.0.join("catalog/domains/1/b3-v1/objects")
            .join(&digest[..2])
            .join(&digest);
    fs::remove_file(path).unwrap();
    assert!(
        b.decide(c, RequestId::from_raw(3), &review, Action::Accept)
            .is_err()
    );
}

#[test]
fn all_cells_recovered_by_request() {
    let (d, mut b) = setup();
    let mut p = proposal(1, Cell::default(), 42);
    p.cells.insert(91, (Cell::default(), vec![3]));
    let original = b.review(call(), &p).unwrap();
    let id = RequestId::from_raw(12);
    let receipt = b.decide(call(), id, &original, Action::Accept).unwrap();
    drop(original);
    drop(b);
    let mut b = d.open();
    let again = b.review(call(), &p).unwrap();
    assert_eq!(receipt.cells[&91], b.cell(call(), 91).unwrap());
    assert_eq!(receipt.cells[&1], b.cell(call(), 1).unwrap());
    assert_eq!(
        receipt,
        b.decide(call(), id, &again, Action::Accept).unwrap()
    );
    p.evidence.push(42);
    assert!(matches!(b.review(call(), &p), Err(Error::Conflict)));
}

#[test]
fn stale_and_forked_files() {
    let (d, mut b) = setup();
    let file = fs::read_dir(d.0.join("control"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let old = fs::read(&file).unwrap();
    let tip = b.position();
    b.revoke(7).unwrap();
    drop(b);
    fs::write(&file, old).unwrap();
    let b = d.open();
    assert_eq!(b.position(), tip);
    assert_eq!(b.list(call()), Err(Error::RecoveryOnly));
    drop(b);
    let mut fork_dir = Dir::new();
    fork_dir.1 = d.1;
    let (other, mut second) = setup_at(fork_dir);
    second
        .grant(
            Call {
                grant: 10,
                ..call()
            },
            permit(&[Right::Read]),
        )
        .unwrap();
    drop(second);
    let fork = fs::read_dir(other.0.join("control"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::copy(fork, file).unwrap();
    assert_eq!(d.open().list(call()), Err(Error::RecoveryOnly));
}
#[test]
fn pre_effect_policy_and_epoch() {
    let (_d, mut b) = setup();
    let c = call();
    let admin = Call { grant: 18, ..c };
    b.grant(admin, permit(&[Right::PolicyAdmin])).unwrap();
    let r = b.review(c, &proposal(1, Cell::default(), 42)).unwrap();
    b.advance_policy(admin, 2).unwrap();
    assert_eq!(
        b.decide(c, RequestId::from_raw(1), &r, Action::Accept),
        Err(Error::NotFound)
    );
    assert_eq!(b.list(c), Err(Error::NotFound));
}
#[test]
fn stopped_lease_stays_fenced() {
    let (d, mut b) = running();
    let c = call();
    let k = key();
    b.stop(c, 0).unwrap();
    drop(b);
    let mut b = d.open();
    assert_eq!(b.submit(c, 1, k), Err(Error::Conflict));
    assert_eq!(b.resolve(c, k).unwrap().money, 8);
    b.ack_quiesced(c, fact(BILL)).unwrap();
    assert!(b.resolve(c, k).unwrap().stopped);
    assert_eq!(b.resolve(c, k).unwrap().occupancy.plain, 200);
}
#[test]
fn changed_epoch_is_a_request_conflict() {
    let (_d, mut b) = running();
    let r = Request {
        key: Key {
            generation: 4,
            ..key()
        },
        upper: budget(8),
        deadline: 80,
        covered_by: None,
    };
    assert_eq!(
        b.reserve(call(), 0, r, Occupancy::default()),
        Ok(Answer::OpConflict)
    );
}

use mf_platform::ledger::Posting;
fn packet(measurement: u64, amount: u64) -> Posting {
    Posting {
        measurement,
        sequence: measurement,
        unit_version: 1,
        scale: 1,
        final_packet: false,
        reconciled: false,
        delta: [(Meter::Money, amount)].into(),
    }
}
fn changed_bill(amount: u64) -> Fact {
    let mut bill = fact(BILL);
    bill.used
        .iter_mut()
        .find(|x| x.meter() == Meter::Money)
        .unwrap()
        .amount = Some(amount);
    bill
}
#[test]
fn disputed_bill_exposure() {
    let (d, mut b) = running();
    b.ack_quiesced(call(), fact(BILL)).unwrap();
    b.ack_quiesced(call(), changed_bill(17)).unwrap();
    drop(b);
    let mut b = d.open();
    let s = b.budget_state(call(), 0).unwrap();
    let m = s.meters[&Meter::Money];
    assert_eq!((m.spent, m.reserved), (2, 15));
    assert!(s.frozen);
}
#[test]
fn stop_rechecks_issuer() {
    let (_d, mut b) = setup();
    let c = call();
    let other = Call { grant: 8, ..c };
    b.grant(other, permit(&[Right::Execute])).unwrap();
    b.fund(c, budget(10)).unwrap();
    let mut limits = budget(8);
    limits.insert(Meter::Fuel, 1);
    assert_eq!(b.delegate(c, 0, 1, limits), Ok(Answer::Opened));
    for (caller, attempt, amount, deadline) in [(c, 41, 4, 20), (other, 42, 1, 70)] {
        let request = Request {
            key: Key { attempt, ..key() },
            upper: [(Meter::Money, amount)].into(),
            deadline,
            covered_by: None,
        };
        assert_eq!(
            b.reserve(caller, 0, request, Occupancy::default()),
            Ok(Answer::Waits)
        );
    }
    b.revoke(other.grant).unwrap();
    let now = Call { now: 21, ..c };
    assert_eq!(b.stop(now, 1), Ok(Answer::Stopped));
    let s = b.budget_state(now, 0).unwrap();
    assert_eq!(
        s.ops[&Key {
            attempt: 42,
            ..key()
        }],
        Answer::Refused
    );
    assert_eq!(s.meters[&Meter::Fuel].spent, 1);
    assert_eq!(s.meters[&Meter::Money].reserved, 0);
}
#[test]
fn verified_bill_in_quarantine() {
    let mut states = Vec::new();
    for first in [false, true] {
        let (d, mut b) = running();
        if first {
            b.ack_quiesced(call(), fact(UNKNOWN)).unwrap();
        }
        b.ack_quiesced(call(), changed_bill(12)).unwrap();
        if !first {
            b.ack_quiesced(call(), fact(UNKNOWN)).unwrap();
        }
        drop(b);
        let mut b = d.open();
        // The repeat gives the holds of its first time. The quarantine stays.
        let first_holds = b.ack_quiesced(call(), changed_bill(12)).unwrap();
        assert_eq!(first_holds.quarantined, first);
        let h = b.resolve(call(), key()).unwrap();
        assert!(h.quarantined);
        assert_eq!(h.occupancy.plain, 200);
        let m = b.budget_state(call(), 0).unwrap().meters[&Meter::Money];
        assert_eq!((m.spent, m.reserved), (12, 0));
        states.push((h, b.budget_state(call(), 0).unwrap()));
    }
    assert_eq!(states[0], states[1]);
}
#[test]
fn verified_watermark() {
    let (_d, mut b) = running();
    let mut p = packet(1, 2);
    p.final_packet = true;
    p.delta.insert(Meter::WallNanoseconds, 2_000_000_000);
    assert_eq!(b.settle(call(), key(), p), Ok(Answer::Posted));
    let h = b.ack_quiesced(call(), fact(BILL)).unwrap();
    assert!(h.billed && !h.quarantined);
    assert_eq!(h.money, 0);
}
#[test]
fn conflicts_bind_prefix() {
    let identity = Dir::new().1;
    let position = |value| {
        let mut dir = Dir::new();
        dir.1 = identity;
        let (d, mut b) = running_at(dir);
        b.settle(call(), key(), packet(1, 2)).unwrap();
        assert_eq!(
            b.settle(call(), key(), packet(1, value)),
            Ok(Answer::SettlementConflict)
        );
        drop(b);
        d.open().position().unwrap()
    };
    assert_ne!(position(4), position(17));
}
#[test]
fn reconcile_after_reopen() {
    let (d, mut b) = running();
    b.ack_quiesced(call(), fact(BILL)).unwrap();
    let mut p = packet(2, 2);
    assert_eq!(
        b.settle(call(), key(), p.clone()),
        Ok(Answer::SettlementConflict)
    );
    drop(b);
    let mut b = d.open();
    p.reconciled = true;
    assert_eq!(b.settle(call(), key(), p), Ok(Answer::Posted));
    let h = b.resolve(call(), key()).unwrap();
    assert_eq!((h.money, h.quarantined), (0, false));
}
#[test]
fn invalid_cover_never_registers() {
    let (_d, mut b) = setup();
    b.fund(call(), budget(10)).unwrap();
    let mut r = Request {
        key: key(),
        upper: [(Meter::Money, 1)].into(),
        deadline: 50,
        covered_by: Some(99),
    };
    assert_eq!(
        b.reserve(call(), 0, r.clone(), Occupancy::default()),
        Ok(Answer::Invalid)
    );
    assert!(b.budget_state(call(), 0).unwrap().ops.is_empty());
    r.covered_by = None;
    assert_eq!(
        b.reserve(call(), 0, r, Occupancy::default()),
        Ok(Answer::Admitted)
    );
}
fn log_rows(d: &Dir) -> Vec<(String, bool)> {
    let db = rusqlite::Connection::open_with_flags(
        d.0.join("catalog/catalog.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    db.prepare("SELECT operation,allowed FROM access_log ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}
#[test]
fn budget_access_outcomes() {
    let (d, mut b) = running();
    b.budget_state(call(), 0).unwrap();
    assert_eq!(
        b.budget_state(Call { now: 100, ..call() }, 0),
        Err(Error::NotFound)
    );
    assert_eq!(
        log_rows(&d),
        vec![("budget".into(), true), ("budget".into(), false)]
    );
}
#[test]
fn segment_access_outcomes() {
    use mf_types::segment::{SealRequest, SegmentStore};
    let (d, mut b) = setup();
    let other = Call { grant: 8, ..call() };
    let mut p = permit(&[Right::Read, Right::WriteNew]);
    p.quota = 1;
    b.grant(other, p).unwrap();
    let mut s = b.segments(other);
    let request = SealRequest {
        request: RequestId::from_raw(48),
        bytes: b"ab",
        expected: ObjectType::AIR_SEGMENT.id_of(b"ab"),
    };
    let handle = s.seal(request).unwrap();
    assert!(s.read(&handle).is_err());
    assert_eq!(log_rows(&d).last(), Some(&("segment".into(), false)));
    assert!(
        s.seal(SealRequest {
            bytes: b"ba",
            ..request
        })
        .is_err()
    );
    assert_eq!(log_rows(&d).last(), Some(&("seal replay".into(), false)));
}
fn control_file(d: &Dir) -> PathBuf {
    fs::read_dir(d.0.join("control"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
}
#[test]
fn recovery_stop_only() {
    let (d, b) = running();
    drop(b);
    let original = control_file(&d);
    fs::remove_file(&original).unwrap();
    let mut b = d.open();
    assert_eq!(b.list(call()), Err(Error::RecoveryOnly));
    assert_eq!(b.stop(Call { now: 100, ..call() }, 0), Err(Error::NotFound));
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    assert_eq!(
        b.recovery_stops().map(|(_, node)| node).collect::<Vec<_>>(),
        [0]
    );
    assert_eq!(b.ack_quiesced(call(), fact(BILL)), Err(Error::RecoveryOnly));
    assert_eq!(b.submit(call(), 1, key()), Err(Error::RecoveryOnly));
    assert_eq!(b.position(), None);
    assert!(!original.exists());
    drop(b);
    assert_eq!(fs::read_dir(d.0.join("control")).unwrap().count(), 0);
    let mut held = d.open();
    assert_eq!(held.submit(call(), 5, key()), Err(Error::RecoveryOnly));
    assert_eq!(held.stop(call(), 0), Ok(Answer::Stopped));
}
#[test]
fn stale_control_temp() {
    let (d, b) = setup();
    drop(b);
    let path = control_file(&d);
    let stale = path.with_extension(format!("{}.next", std::process::id()));
    fs::hard_link(&path, &stale).unwrap();
    let interrupted = path.with_extension("a548bee8-4b67-4f30-aece-000000000001.next");
    fs::write(&interrupted, b"partial").unwrap();
    let unrelated = path.with_extension("other.next");
    fs::write(&unrelated, b"unrelated").unwrap();
    let b = d.open();
    assert!(b.list(call()).is_ok());
    assert!(!stale.exists() && !interrupted.exists() && unrelated.exists());
}
#[test]
fn foreign_review() {
    let (_d, mut b) = setup();
    let p = proposal(1, Cell::default(), 42);
    b.review(call(), &p).unwrap();
    let c = Call { grant: 8, ..call() };
    b.grant(c, permit(&[Right::Read, Right::WriteNew])).unwrap();
    assert!(matches!(b.review(c, &p), Err(Error::NotFound)));
}
#[test]
fn parent_cannot_pass_policy_admin() {
    let (_d, mut b) = setup();
    let parent = Call { grant: 8, ..call() };
    b.grant(parent, permit(&[Right::PolicyAdmin])).unwrap();
    let mut child = permit(&[Right::PolicyAdmin]);
    child.parent = Some(parent.grant);
    assert_eq!(
        b.grant(Call { grant: 9, ..call() }, child),
        Err(Error::NotFound)
    );
}
#[test]
fn stopped_before_publication() {
    let (_d, mut b) = running();
    b.submit(call(), 5, key()).unwrap();
    b.ack_quiesced(call(), capture(b"x")).unwrap();
    b.ack_quiesced(call(), fact(BILL)).unwrap();
    b.stop(call(), 0).unwrap();
    assert_eq!(
        b.publish(call(), 5, key(), RequestId::from_raw(42), b"x"),
        Err(Error::Conflict)
    );
}
#[test]
fn resolve_current_fence() {
    let (_d, mut b) = running();
    let reader = Call { grant: 8, ..call() };
    b.grant(reader, permit(&[Right::Read])).unwrap();
    b.revoke(call().grant).unwrap();
    assert!(b.resolve(reader, key()).unwrap().stopped);
}

fn stop_fact(attempt: u32) -> Fact {
    Fact {
        attempt: Some(attempt.into()),
        kind: Some(FactKind::StopAsked as i32),
        ..fact(GONE)
    }
}

fn pinned_path(d: &Dir, b: &mut Broker) -> PathBuf {
    let p = proposal(1, Cell::default(), 9);
    b.review(call(), &p).unwrap();
    let digest = ObjectType::BLOB.id_of(&p.evidence).to_hex();
    d.0.join("catalog/domains/1/b3-v1/objects")
        .join(&digest[..2])
        .join(&digest)
}
#[test]
fn recovery_stop_survives_restart() {
    let (d, mut b) = running();
    let path = pinned_path(&d, &mut b);
    let before = b.position().unwrap();
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    assert_eq!(b.position().unwrap().sequence, before.sequence + 1);
    assert_eq!(fs::read_dir(d.0.join("control")).unwrap().count(), 1);
    drop(b);
    assert!(!path.exists());
    fs::write(&path, bytes).unwrap();
    for _ in 0..2 {
        let mut b = d.open();
        assert_eq!(
            b.recovery_stops().map(|(_, node)| node).collect::<Vec<_>>(),
            [0]
        );
        assert!(b.submit(call(), 5, key()).is_err());
    }
    let mut b = d.open();
    let held = b.ack_quiesced(call(), stop_fact(key().attempt)).unwrap();
    assert!(held.stopped);
    assert_eq!((held.money, held.occupancy.plain), (8, 200));
    drop(b);
    let mut b = d.open();
    assert_eq!(b.recovery_stops().count(), 0);
    assert!(b.submit(call(), 5, key()).is_err());
    assert!(b.budget_state(call(), 0).unwrap().stopped);
}
#[test]
fn cancel_pending_before_admission() {
    let (d, mut b) = running();
    let k = Key {
        attempt: 42,
        ..key()
    };
    let r = Request {
        key: k,
        deadline: 60,
        covered_by: None,
        upper: [(Meter::Money, 5)].into(),
    };
    assert_eq!(
        b.reserve(
            call(),
            0,
            r.clone(),
            Occupancy {
                cpu: 1,
                plain: 100,
                shared: 50
            }
        ),
        Ok(Answer::Waits)
    );
    let stop = stop_fact(k.attempt);
    let h = b.ack_quiesced(call(), stop.clone()).unwrap();
    assert_eq!(
        (h.money, h.stopped, h.occupancy),
        (0, true, Occupancy::default())
    );
    drop(b);
    let mut b = d.open();
    b.ack_quiesced(call(), fact(BILL)).unwrap();
    assert_eq!(b.ack_quiesced(call(), stop), Ok(h));
    assert_eq!(b.resolve(call(), k), Ok(h));
    assert_eq!(b.submit(call(), 5, k), Err(Error::Conflict));
    let state = b.budget_state(call(), 0).unwrap();
    assert!(matches!(state.ops[&k], Answer::Refused | Answer::Stopped));
    assert_eq!(
        (
            state.meters[&Meter::Money].reserved,
            state.meters[&Meter::Fuel].spent
        ),
        (0, 1)
    );
}
#[test]
fn cumulative_does_not_consume_packet_identity() {
    for prior in [true, false] {
        let (d, mut b) = running();
        if prior {
            assert_eq!(
                b.settle(
                    call(),
                    key(),
                    Posting {
                        measurement: 0,
                        ..packet(1, 1)
                    }
                ),
                Ok(Answer::Posted)
            );
        }
        assert!(b.ack_quiesced(call(), fact(BILL)).unwrap().billed);
        drop(b);
        let mut b = d.open();
        let late = Posting {
            measurement: if prior { 1 } else { 7 },
            reconciled: true,
            ..packet(if prior { 3 } else { 1 }, 4)
        };
        assert_eq!(b.settle(call(), key(), late.clone()), Ok(Answer::Posted));
        drop(b);
        let mut b = d.open();
        assert_eq!(b.settle(call(), key(), late.clone()), Ok(Answer::Replay));
        assert!(b.ack_quiesced(call(), fact(BILL)).unwrap().billed);
        let m = b.budget_state(call(), 0).unwrap().meters[&Meter::Money];
        assert_eq!((m.spent, m.reserved), (6, 0));
        assert_eq!(
            b.settle(
                call(),
                key(),
                Posting {
                    delta: [(Meter::Money, 9)].into(),
                    ..late
                }
            ),
            Ok(Answer::SettlementConflict)
        );
    }
}
fn final_second() -> Posting {
    let mut p = packet(2, 1);
    p.final_packet = true;
    p.delta.insert(Meter::WallNanoseconds, 2_000_000_000);
    p
}
#[test]
fn bill_waits_for_gap() {
    for uncertain in [false, true] {
        let mut outcomes = Vec::new();
        for early in [false, true] {
            let (d, mut b) = running();
            if uncertain {
                b.ack_quiesced(call(), fact(UNKNOWN)).unwrap();
            }
            b.settle(call(), key(), final_second()).unwrap();
            if early {
                let h = b.ack_quiesced(call(), fact(BILL)).unwrap();
                assert!(!h.billed);
                assert_eq!(h.money, 7);
                assert!(b.budget_state(call(), 0).unwrap().frozen);
            }
            drop(b);
            let mut b = d.open();
            assert_eq!(b.settle(call(), key(), packet(1, 1)), Ok(Answer::Posted));
            if !early {
                b.ack_quiesced(call(), fact(BILL)).unwrap();
            }
            drop(b);
            let mut b = d.open();
            let h = b.resolve(call(), key()).unwrap();
            let mut again = fact(BILL);
            again.sequence = Some(again.sequence() + 1);
            assert_eq!(b.ack_quiesced(call(), again), Ok(h));
            let s = b.budget_state(call(), 0).unwrap();
            let m = s.meters[&Meter::Money];
            assert_eq!(
                (m.spent, m.reserved, s.frozen, h.billed),
                (2, if uncertain { 6 } else { 0 }, uncertain, !uncertain)
            );
            outcomes.push((h, s));
        }
        assert_eq!(outcomes[0], outcomes[1]);
    }
}

#[test]
fn delivery_waits_for_each_attempt() {
    let (d, mut b) = running();
    let second = Key {
        attempt: 42,
        ..key()
    };
    let request = Request {
        key: second,
        upper: [(Meter::Money, 1)].into(),
        deadline: 80,
        covered_by: None,
    };
    assert_eq!(
        b.reserve(call(), 0, request, Occupancy::default()),
        Ok(Answer::Admitted)
    );
    let path = pinned_path(&d, &mut b);
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    drop(b);
    fs::write(path, bytes).unwrap();
    let mut b = d.open();
    for _ in 0..2 {
        assert!(
            b.ack_quiesced(call(), stop_fact(key().attempt))
                .unwrap()
                .stopped
        );
    }
    drop(b);
    let mut b = d.open();
    assert_eq!(b.recovery_stops().count(), 1);
    let h = b.resolve(call(), second).unwrap();
    assert!(h.stopped);
    assert_eq!(h.money, 1);
    let mut uncertain = stop_fact(second.attempt);
    uncertain.certainty = Some(Certainty::Unknown as i32);
    b.ack_quiesced(call(), uncertain).unwrap();
    drop(b);
    let mut b = d.open();
    assert_eq!(b.recovery_stops().count(), 1);
    // Replaying a confirmed sibling must not count uncertain evidence.
    b.ack_quiesced(call(), stop_fact(key().attempt)).unwrap();
    assert_eq!(b.recovery_stops().count(), 1);
    let h = b.ack_quiesced(call(), stop_fact(second.attempt)).unwrap();
    assert!(h.stopped && h.quarantined);
    assert_eq!(h.money, 1);
    drop(b);
    assert_eq!(d.open().recovery_stops().count(), 0);
}
#[test]
fn invalid_delivery_never_allows_issue() {
    for cut in [true, false] {
        let (d, b) = running();
        let path = control_file(&d);
        drop(b);
        let mut bytes = fs::read(&path).unwrap();
        if cut {
            bytes.truncate(10);
        } else {
            *bytes.last_mut().unwrap() ^= 1;
        }
        fs::write(&path, &bytes).unwrap();
        let mut held = d.open();
        assert_eq!(held.submit(call(), 5, key()), Err(Error::RecoveryOnly));
        assert_eq!(held.stop(call(), 0), Ok(Answer::Stopped));
        assert_eq!(held.recovery_stops().count(), 1);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(d.0.join("control")).unwrap().count(), 1);
        drop(held);
        assert_eq!(d.open().list(call()), Err(Error::RecoveryOnly));
    }
}
#[test]
fn conflicting_total_survives_gap_closure() {
    let (d, mut b) = running();
    b.settle(call(), key(), final_second()).unwrap();
    b.ack_quiesced(call(), fact(BILL)).unwrap();
    b.ack_quiesced(call(), changed_bill(17)).unwrap();
    drop(b);
    let mut b = d.open();
    b.settle(call(), key(), packet(1, 1)).unwrap();
    let h = b.resolve(call(), key()).unwrap();
    assert!(h.quarantined && !h.billed);
    let s = b.budget_state(call(), 0).unwrap();
    let m = s.meters[&Meter::Money];
    assert_eq!((m.spent, m.reserved, s.frozen), (2, 15, true));
}

fn with_child() -> (Dir, Broker) {
    let (d, mut b) = running();
    assert_eq!(
        b.delegate(
            call(),
            0,
            1,
            [
                (Meter::Money, 1),
                (Meter::Fuel, 1),
                (Meter::WallNanoseconds, 0)
            ]
            .into()
        ),
        Ok(Answer::Opened)
    );
    (d, b)
}
fn pending(b: &Broker) -> Vec<u64> {
    b.recovery_stops().map(|(_, n)| n).collect()
}

/// The nodes and the attempts whose stop holds in this process.
fn fences(b: &Broker) -> (Vec<u64>, Vec<(u32, u64)>) {
    let attempts = b.recovery_attempts().map(|(_, n, epoch)| (n, epoch));
    (pending(b), attempts.collect())
}
fn with_active_child() -> (Dir, Broker) {
    let (d, mut first) = with_child();
    let k = Key {
        attempt: 42,
        ..key()
    };
    let r = Request {
        key: k,
        upper: [(Meter::Money, 1)].into(),
        deadline: 70,
        covered_by: None,
    };
    assert_eq!(
        first.reserve(call(), 1, r, Occupancy::default()),
        Ok(Answer::Admitted)
    );
    (d, first)
}
#[test]
fn two_brokers_merge_deliveries() {
    let (d, mut first) = with_active_child();
    let path = pinned_path(&d, &mut first);
    let bytes = fs::read(&path).unwrap();
    let mut second = d.open();
    fs::remove_file(&path).unwrap();
    assert_eq!(first.stop(call(), 1), Ok(Answer::Stopped));
    assert_eq!(second.stop(call(), 0), Ok(Answer::Stopped));
    assert_eq!(pending(&first), [0, 1]);
    assert_eq!(pending(&second), [0, 1]);
    fs::write(path, bytes).unwrap();
    assert!(first.submit(call(), 5, key()).is_err());
    first.ack_quiesced(call(), stop_fact(42)).unwrap();
    assert_eq!(pending(&second), [0]);
    drop(first);
    drop(second);
    let mut b = d.open();
    assert_eq!(pending(&b), [0]);
    b.ack_quiesced(call(), stop_fact(41)).unwrap();
    assert!(pending(&b).is_empty());
    drop(b);
    assert!(pending(&d.open()).is_empty());
}
#[test]
fn damaged_stop_prefix_holds_issue() {
    for remove in [true, false] {
        let (d, mut b) = running();
        let pin = pinned_path(&d, &mut b);
        let bytes = fs::read(&pin).unwrap();
        let path = control_file(&d);
        let earlier = fs::read(&path).unwrap();
        fs::remove_file(&pin).unwrap();
        assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
        drop(b);
        fs::write(pin, bytes).unwrap();
        if remove {
            let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
            db.execute(
                "DELETE FROM chain WHERE seq=(SELECT max(seq) FROM chain)",
                [],
            )
            .unwrap();
        } else {
            fs::write(path, earlier).unwrap();
        }
        let mut b = d.open();
        assert_eq!(b.submit(call(), 5, key()), Err(Error::RecoveryOnly));
        assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    }
}
#[test]
fn closed_child_keeps_stop_path() {
    let (d, mut b) = with_child();
    assert_eq!(b.close_budget(call(), 1, true), Ok(Answer::Closed));
    let pin = pinned_path(&d, &mut b);
    fs::remove_file(pin).unwrap();
    let pos = b.position().unwrap();
    assert_eq!(b.stop(call(), 1), Ok(Answer::Stopped));
    assert_eq!(b.position().unwrap().sequence, pos.sequence + 1);
    drop(b);
    let mut b = d.open();
    assert_eq!(b.list(call()), Err(Error::RecoveryOnly));
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    assert!(pending(&b).contains(&0));
}

#[test]
fn simultaneous_stop_requests() {
    let (d, mut first) = with_active_child();
    let mut second = d.open();
    assert_eq!(second.list(call()), Err(Error::RecoveryOnly));
    let before = first.position().unwrap();
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            start.wait();
            assert_eq!(first.stop(call(), 0), Ok(Answer::Stopped));
        });
        start.wait();
        assert_eq!(second.stop(call(), 1), Ok(Answer::Stopped));
    });
    assert_eq!(pending(&first), [0, 1]);
    assert_eq!(pending(&second), [0, 1]);
    assert_eq!(first.position().unwrap().sequence, before.sequence + 2);
}

#[test]
fn confirmed_delivery_stays_empty() {
    let (d, mut b) = running();
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    b.ack_quiesced(call(), stop_fact(key().attempt)).unwrap();
    assert!(pending(&b).is_empty());
    drop(b);
    let mut b = d.open();
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    assert!(pending(&b).is_empty());
}

#[test]
fn delivery_set_is_bound_to_position() {
    for confirmed in [true, false] {
        let (d, mut b) = running();
        assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
        if confirmed {
            b.ack_quiesced(call(), stop_fact(key().attempt)).unwrap();
        }
        let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
        let edit = if confirmed {
            "UPDATE stop_delivery SET outcome='Pending' WHERE node=0"
        } else {
            "DELETE FROM stop_delivery"
        };
        assert_eq!(db.execute(edit, []).unwrap(), 1);
        assert_eq!(b.list(call()), Err(Error::RecoveryOnly));
        drop(b);
        assert_eq!(d.open().list(call()), Err(Error::RecoveryOnly));
    }
}

#[test]
fn local_fence_is_shared_by_open_handles() {
    let (d, mut first) = running();
    let mut second = d.open();
    let path = control_file(&d);
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(second.stop(call(), 0), Ok(Answer::Stopped));
    drop(second);
    fs::write(&path, original).unwrap();
    assert_eq!(pending(&first), [0]);
    assert_eq!(first.list(call()), Err(Error::RecoveryOnly));
    assert_eq!(first.submit(call(), 5, key()), Err(Error::RecoveryOnly));
}

fn wait_for_capacity(b: &mut Broker) -> Key {
    let k = Key {
        attempt: 42,
        ..key()
    };
    let r = Request {
        key: k,
        deadline: 60,
        covered_by: None,
        upper: [(Meter::Money, 5)].into(),
    };
    assert_eq!(
        b.reserve(call(), 0, r, Occupancy::default()),
        Ok(Answer::Waits)
    );
    k
}

#[test]
fn local_stop_survives_last_handle() {
    let (d, mut b) = running();
    let path = control_file(&d);
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    drop(b);
    fs::write(&path, original).unwrap();
    let mut b = d.open();
    assert_eq!(pending(&b), [0]);
    assert_eq!(b.submit(call(), 5, key()), Err(Error::RecoveryOnly));
    assert_eq!(
        b.ack_quiesced(Call { now: 100, ..call() }, stop_fact(41)),
        Err(Error::NotFound)
    );
    assert_eq!(pending(&b), [0]);
    b.ack_quiesced(call(), stop_fact(41)).unwrap();
    assert!(pending(&b).is_empty());
    drop(b);
    let mut b = d.open();
    assert!(b.budget_state(call(), 0).unwrap().stopped);
    assert_eq!(b.submit(call(), 5, key()), Err(Error::Conflict));
}

#[test]
fn durable_confirmation_retires_local_stop() {
    let (d, mut first) = running();
    let mut second = d.open();
    let path = control_file(&d);
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(second.stop(call(), 0), Ok(Answer::Stopped));
    fs::write(&path, original).unwrap();
    assert_eq!(first.stop(call(), 0), Ok(Answer::Stopped));
    assert_eq!(pending(&first), [0]);
    let h = first.ack_quiesced(call(), stop_fact(41)).unwrap();
    assert_eq!((h.money, h.occupancy.plain), (8, 200));
    assert!(pending(&first).is_empty());
    assert!(pending(&second).is_empty());
}

fn assert_delivery(d: &Dir, node: u64, expected: &str) {
    let b = d.open();
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    let outcome: String = db
        .query_row(
            "SELECT outcome FROM stop_delivery WHERE node=?",
            [node as i64],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(outcome, expected);
    assert_eq!(pending(&b).contains(&node), expected == "Pending");
}

#[test]
fn waiting_stop_has_an_outcome() {
    for confirmed_first in [false, true] {
        let (d, mut b) = setup();
        b.fund(call(), budget(10)).unwrap();
        let mut child = budget(8);
        child.insert(Meter::Fuel, 1);
        assert_eq!(b.delegate(call(), 0, 1, child), Ok(Answer::Opened));
        let k = wait_for_capacity(&mut b);
        if confirmed_first {
            b.ack_quiesced(call(), stop_fact(k.attempt)).unwrap();
            drop(b);
            b = d.open();
        }
        assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
        drop(b);
        if !confirmed_first {
            assert_delivery(&d, 0, "Pending");
            let mut b = d.open();
            let h = b.ack_quiesced(call(), stop_fact(k.attempt)).unwrap();
            assert_eq!((h.money, h.occupancy), (0, Occupancy::default()));
        }
        assert_delivery(&d, 0, "Confirmed");
    }
}

#[test]
fn empty_stop_has_an_outcome() {
    let (d, mut b) = with_child();
    assert_eq!(b.stop(call(), 1), Ok(Answer::Stopped));
    assert_eq!(b.close_budget(call(), 1, true), Ok(Answer::Closed));
    drop(b);
    assert_delivery(&d, 1, "NoWork");
}

#[test]
fn stop_counts_prior_confirmation() {
    let (d, mut b) = running();
    b.ack_quiesced(call(), stop_fact(41)).unwrap();
    drop(b);
    let mut b = d.open();
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    assert!(pending(&b).is_empty());
    let h = b.resolve(call(), key()).unwrap();
    assert!(h.stopped);
    assert_eq!((h.money, h.occupancy.plain), (8, 200));
    drop(b);
    assert_delivery(&d, 0, "Confirmed");
}

#[test]
fn deadline_precedes_stop_fact() {
    for target in [41, 42] {
        let (d, mut b) = running();
        let k = wait_for_capacity(&mut b);
        b.ack_quiesced(Call { now: 60, ..call() }, stop_fact(target))
            .unwrap();
        drop(b);
        let mut b = d.open();
        let state = b.budget_state(call(), 0).unwrap();
        assert_eq!(state.ops[&k], Answer::DeadlinePassed);
        assert_eq!(state.meters[&Meter::Fuel].spent, 1);
    }
}

#[test]
fn deadline_precedes_node_stop() {
    for recovery in [false, true] {
        let (d, mut b) = running();
        let k = wait_for_capacity(&mut b);
        let path = pinned_path(&d, &mut b);
        let bytes = fs::read(&path).unwrap();
        if recovery {
            fs::remove_file(&path).unwrap();
        }
        assert_eq!(b.stop(Call { now: 60, ..call() }, 0), Ok(Answer::Stopped));
        drop(b);
        if recovery {
            fs::write(path, bytes).unwrap();
        }
        assert_eq!(
            d.open().budget_state(call(), 0).unwrap().ops[&k],
            Answer::DeadlinePassed
        );
    }
}

#[test]
fn local_delivery_waits_for_each_target() {
    let (d, mut b) = with_active_child();
    let path = control_file(&d);
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    for node in [0, 1] {
        assert_eq!(b.stop(call(), node), Ok(Answer::Stopped));
    }
    drop(b);
    fs::write(path, original).unwrap();
    let mut b = d.open();
    let mut unknown = stop_fact(42);
    unknown.certainty = Some(Certainty::Unknown as i32);
    b.ack_quiesced(call(), unknown).unwrap();
    assert_eq!(pending(&b), [0, 1]);
    b.ack_quiesced(call(), stop_fact(42)).unwrap();
    assert_eq!(pending(&b), [0]);
    drop(b);
    let mut b = d.open();
    assert_eq!(b.submit(call(), 5, key()), Err(Error::RecoveryOnly));
    b.ack_quiesced(call(), stop_fact(41)).unwrap();
    assert!(pending(&b).is_empty());
    assert_eq!(b.resolve(call(), key()).unwrap().money, 8);
}

#[test]
fn local_no_work_commits_before_unfencing() {
    let (d, mut b) = with_child();
    let path = control_file(&d);
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(b.stop(call(), 1), Ok(Answer::Stopped));
    drop(b);
    fs::write(path, original).unwrap();
    let mut b = d.open();
    assert_eq!(b.submit(call(), 5, key()), Err(Error::RecoveryOnly));
    assert_eq!(b.stop(call(), 1), Ok(Answer::Stopped));
    assert!(pending(&b).is_empty());
    assert!(b.budget_state(call(), 1).unwrap().stopped);
    b.submit(call(), 5, key()).unwrap();
    drop(b);
    assert_delivery(&d, 1, "NoWork");
}

#[test]
fn reused_catalog_path_does_not_transfer_stops() {
    for (project, incarnation, new_store, generation) in [
        (4, 3, false, 1),
        (2, 4, false, 1),
        (2, 3, true, 1),
        (2, 3, false, 2),
    ] {
        let (d, mut b) = running();
        let path = control_file(&d);
        let record = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
        drop(b);
        let catalog = d.0.join("catalog");
        let prior = d.0.join("prior");
        fs::rename(&catalog, &prior).unwrap();
        fs::create_dir(&catalog).unwrap();
        let mut local = d.local();
        if new_store {
            local.store_id = u128::MAX;
        }
        local.generation = generation;
        let scope = Scope {
            project: ProjectId::from_raw(project),
            incarnation,
            ..d.scope()
        };
        let mut fresh = d.connect_as(true, scope, local).unwrap();
        assert!(pending(&fresh).is_empty());
        fresh.grant(call(), permit(&[Right::Read])).unwrap();
        drop(fresh);
        fs::rename(&catalog, d.0.join("replacement")).unwrap();
        fs::rename(prior, catalog).unwrap();
        fs::write(&path, record).unwrap();
        let mut original = d.open();
        assert_eq!(pending(&original), [0]);
        assert_eq!(original.submit(call(), 5, key()), Err(Error::RecoveryOnly));
    }
}

#[test]
fn wrong_store_does_not_share_fence() {
    let (d, mut b) = running();
    fs::remove_file(control_file(&d)).unwrap();
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    for (store_id, generation) in [(u128::MAX, 1), (d.1, 2)] {
        let local = Local {
            store_id,
            generation,
            ..d.local()
        };
        assert!(matches!(
            d.connect_as(false, d.scope(), local),
            Err(Error::NotFound)
        ));
    }
    assert_eq!(pending(&d.open()), [0]);
}

#[test]
fn budget_refusal_needs_no_cancellation() {
    for local in [false, true] {
        let (d, mut b) = setup();
        b.fund(call(), budget(10)).unwrap();
        let request = Request {
            key: key(),
            upper: [(Meter::Money, 11)].into(),
            deadline: 80,
            covered_by: None,
        };
        assert_eq!(
            b.reserve(call(), 0, request, Occupancy::default()),
            Ok(Answer::Stopped)
        );
        drop(b);
        let mut b = d.open();
        if local {
            let path = control_file(&d);
            let record = fs::read(&path).unwrap();
            fs::remove_file(&path).unwrap();
            assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
            drop(b);
            fs::write(&path, record).unwrap();
            b = d.open();
            assert_eq!(pending(&b), [0]);
        }
        assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
        drop(b);
        assert_delivery(&d, 0, "NoWork");
        let s = d.open().budget_state(call(), 0).unwrap();
        assert_eq!(s.ops[&key()], Answer::Stopped);
        assert_eq!(s.meters[&Meter::Fuel].spent, 0);
        assert_eq!(s.meters[&Meter::Money].reserved, 0);
    }
}

#[test]
fn delivery_tracks_cancelled_work_beside_a_refusal() {
    let (d, mut b) = running();
    let waiter = wait_for_capacity(&mut b);
    let refused = Key {
        attempt: 43,
        ..key()
    };
    let request = Request {
        key: refused,
        upper: [(Meter::Money, 11)].into(),
        deadline: 80,
        covered_by: None,
    };
    assert_eq!(
        b.reserve(call(), 0, request, Occupancy::default()),
        Ok(Answer::Stopped)
    );
    drop(b);
    let mut b = d.open();
    let state = b.budget_state(call(), 0).unwrap();
    assert_eq!(state.ops[&waiter], Answer::Stopped);
    assert_eq!(state.ops[&refused], Answer::Stopped);
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    b.ack_quiesced(call(), stop_fact(key().attempt)).unwrap();
    drop(b);
    assert_delivery(&d, 0, "Pending");
    let mut b = d.open();
    b.ack_quiesced(call(), stop_fact(waiter.attempt)).unwrap();
    drop(b);
    assert_delivery(&d, 0, "Confirmed");
    let h = d.open().resolve(call(), key()).unwrap();
    assert_eq!((h.money, h.occupancy.plain), (8, 200));
}

#[test]
fn fence_follows_identity_when_control_directory_moves() {
    let (d, mut b) = running();
    let original = d.0.join("control");
    let moved = d.0.join("moved-control");
    fs::rename(&original, &moved).unwrap();
    assert_eq!(b.stop(call(), 0), Ok(Answer::Stopped));
    drop(b);
    let local = Local {
        control: moved,
        ..d.local()
    };
    let mut b = d.connect_as(false, d.scope(), local).unwrap();
    assert_eq!(pending(&b), [0]);
    assert_eq!(b.submit(call(), 5, key()), Err(Error::RecoveryOnly));
}

type Entry = (Vec<u8>, Vec<u8>, String, [u8; 32]);
fn entries(d: &Dir) -> Vec<Entry> {
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    let mut query = db
        .prepare("SELECT request,body,outcome,state FROM chain ORDER BY seq")
        .unwrap();
    let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)));
    rows.unwrap().map(|row| row.unwrap()).collect()
}
#[test]
fn unchanged_answers_keep_their_request() {
    let identity = Dir::new().1;
    let settle = |posting: Posting, answer| {
        let mut dir = Dir::new();
        dir.1 = identity;
        let (d, mut b) = running_at(dir);
        b.settle(call(), key(), packet(1, 2)).unwrap();
        let before = b.position().unwrap();
        assert_eq!(b.settle(call(), key(), posting), Ok(answer));
        drop(b);
        (before, d.open().position().unwrap(), d)
    };
    let replayed = settle(packet(1, 2), Answer::Replay);
    let refused = settle(
        Posting {
            scale: 0,
            ..packet(1, 2)
        },
        Answer::Invalid,
    );
    assert_eq!(replayed.0, refused.0);
    assert_eq!(replayed.1.sequence, refused.1.sequence);
    assert_ne!(replayed.1.digest, refused.1.digest);
    let [a, b] = [&replayed.2, &refused.2].map(|d| entries(d).pop().unwrap());
    // The state is the same. Only the request's body and its answer differ.
    assert_eq!((&a.0, a.3), (&b.0, b.3));
    assert_ne!(a.1, b.1);
    assert_eq!((a.2.as_str(), b.2.as_str()), ("Replay", "Invalid"));
}
#[test]
fn aborted_requests_take_a_position() {
    let (d, mut b) = running();
    let before = b.position().unwrap();
    let state = entries(&d).pop().unwrap().3;
    let foreign = Key {
        attempt: 99,
        ..key()
    };
    assert_eq!(
        b.settle(call(), foreign, packet(1, 2)),
        Err(Error::NotFound)
    );
    assert_eq!(b.position().unwrap().sequence, before.sequence + 1);
    let last = entries(&d).pop().unwrap();
    assert_eq!((last.2.as_str(), last.3), ("Aborted.NotFound", state));
    let review = b.review(call(), &proposal(1, Cell::default(), 1)).unwrap();
    let id = RequestId::from_raw(9);
    for (action, outcome) in [
        (Action::Accept, "Accepted"),
        (Action::Accept, "Accepted"),
        (Action::Reject, "Aborted.Conflict"),
    ] {
        let _ = b.decide(call(), id, &review, action);
        let last = entries(&d).pop().unwrap();
        assert!(last.0.ends_with(&id.raw().to_le_bytes()));
        assert_eq!(last.2, outcome);
    }
    // An unauthorized caller cannot extend the chain.
    let before = b.position();
    let stranger = Call {
        grant: 99,
        ..call()
    };
    assert_eq!(
        b.settle(stranger, key(), packet(1, 2)),
        Err(Error::NotFound)
    );
    assert_eq!(b.position(), before);
    drop(b);
    assert!(d.open().list(call()).is_ok());
}
#[test]
fn a_changed_entry_holds_the_scope() {
    for column in ["request", "body", "outcome", "result"] {
        let (d, mut b) = running();
        b.settle(call(), key(), packet(1, 2)).unwrap();
        drop(b);
        let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
        let value = if column == "outcome" {
            "'Replay'"
        } else {
            "x'00'"
        };
        let edit =
            format!("UPDATE chain SET {column}={value} WHERE seq=(SELECT max(seq) FROM chain)");
        assert_eq!(db.execute(&edit, []).unwrap(), 1);
        drop(db);
        assert_eq!(d.open().list(call()), Err(Error::RecoveryOnly));
    }
}

/// The ID which ends the request of an entry.
fn request_id(request: &[u8]) -> &[u8] {
    let (length, rest) = request.split_first_chunk::<8>().unwrap();
    let rest = &rest[u64::from_le_bytes(*length) as usize..];
    let caller = if rest[0] == 1 { 6 * 8 + 16 } else { 0 };
    &rest[1 + caller..]
}
#[test]
fn a_retry_keeps_its_request_and_adds_no_effect() {
    let (d, mut b) = setup();
    let c = call();
    b.fund(c, budget(10)).unwrap();
    let first = entries(&d).pop().unwrap();
    // The answer was lost, and the caller asks again at a later time.
    drop(b);
    let mut b = d.open();
    b.fund(Call { now: 11, ..c }, budget(10)).unwrap();
    let retry = entries(&d).pop().unwrap();
    assert_eq!((&retry.0, &retry.2, retry.3), (&first.0, &first.2, first.3));
    assert_eq!(b.budget_state(c, 0).unwrap().meters.len(), 3);
    // Another request for the same root changes nothing.
    assert_eq!(b.fund(c, budget(9)), Err(Error::Conflict));
    let other = entries(&d).pop().unwrap();
    assert_eq!((&other.0, other.2.as_str()), (&first.0, "Aborted.Conflict"));
    assert_ne!(other.1, first.1);
    let next = Call { grant: 8, ..c };
    b.grant(next, permit(&[Right::Execute])).unwrap();
    assert_eq!(b.fund(next, budget(10)), Err(Error::Conflict));
    assert_ne!(entries(&d).pop().unwrap().0, first.0);
}
#[test]
fn every_entry_carries_a_request_id() {
    let (d, mut b) = running();
    let c = call();
    let review = b.review(c, &proposal(1, Cell::default(), 42)).unwrap();
    let id = RequestId::from_raw(1);
    let cell = b.decide(c, id, &review, Action::Accept).unwrap().cells[&1];
    for _ in 0..2 {
        b.list(c).unwrap();
        b.cell(c, 1).unwrap();
        b.authorize(c, Right::Read).unwrap();
        b.resolve(c, key()).unwrap();
        b.budget_state(c, 0).unwrap();
        b.read(c, cell.object.unwrap(), 0..1).unwrap();
    }
    b.expire_reviews(5).unwrap();
    b.advance_evidence(c, 2).unwrap();
    b.revoke(c.grant).unwrap();
    let rows = entries(&d);
    assert!(rows.iter().all(|row| !request_id(&row.0).is_empty()));
    // Two equal reads are two accesses, and each access is one entry.
    let last: Vec<_> = rows.iter().rev().skip(3).take(12).collect();
    let mut ids: Vec<_> = last.iter().map(|row| request_id(&row.0)).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 12);
}
#[test]
fn every_result_comes_back_from_the_chain() {
    use mf_types::segment::{SealRequest, SegmentHandle, SegmentStore};
    let (d, mut b) = running();
    let (c, k) = (call(), key());
    macro_rules! kept {
        ($value:expr) => {{
            let value = $value.unwrap();
            let position = b.position().unwrap().sequence;
            drop(b);
            b = d.open();
            let read = b.recorded(position);
            assert_eq!(read, Ok(Ok(value.clone())));
            value
        }};
    }
    kept!(b.grant(Call { grant: 9, ..c }, permit(&[Right::Read])));
    kept!(b.authorize(c, Right::Read));
    kept!(b.revoke(9));
    kept!(b.expire_reviews(5));
    kept!(b.submit(c, 5, k));
    let first = kept!(b.review(c, &proposal(1, Cell::default(), 42)));
    let id = RequestId::from_raw(1);
    let receipt = kept!(b.decide(c, id, &first, Action::Accept));
    let cell = kept!(b.cell(c, 1));
    assert_eq!(receipt.cells[&1], cell);
    let next = b.review(c, &proposal(2, cell, 43)).unwrap();
    for (n, action) in [(2, Action::Reject), (3, Action::Cancel)] {
        let review = if n == 2 {
            next.clone()
        } else {
            b.review(c, &proposal(3, cell, 44)).unwrap()
        };
        kept!(b.decide(c, RequestId::from_raw(n), &review, action));
    }
    assert_eq!(kept!(b.list(c)).entries.len(), 1);
    kept!(b.pin_campaign(c, 11, 1, cell));
    kept!(b.start_under(c, 11, 21));
    kept!(b.invalidate(c, 11));
    assert!(!kept!(b.campaign(c, 11)).valid());
    kept!(b.running_pin(c, 21));
    kept!(b.delegate(c, 0, 1, [(Meter::Money, 1)].into()));
    kept!(b.settle(c, k, packet(1, 2)));
    kept!(b.resolve(c, k));
    kept!(b.ack_quiesced(c, capture(b"x")));
    // A state with a running and a waiting operation.
    let request = Request {
        key: Key { attempt: 42, ..k },
        upper: [(Meter::Money, 4), (Meter::Fuel, 1)].into(),
        covered_by: None,
        deadline: 80,
    };
    let given = kept!(b.reserve(c, 0, request, Occupancy::default()));
    assert_eq!(given, Answer::Waits);
    let state = kept!(b.budget_state(c, 0));
    assert_eq!((state.waiting.len(), state.ops.len()), (1, 2));
    kept!(b.stop(c, 1));
    let bill = kept!(b.ack_quiesced(c, fact(BILL)));
    assert!(bill.quarantined || bill.billed);
    assert_eq!(
        b.publish(c, 6, k, RequestId::from_raw(42), b"x"),
        Err(Error::Conflict)
    );
    let refused = b.position().unwrap().sequence;
    let conflict = Ok(Err(Refusal::Broker(Error::Conflict)));
    assert_eq!(b.recorded::<ObjectId>(refused), conflict);
    // An access that finds nothing keeps its real reason.
    assert_eq!(b.campaign(c, 99), Err(Error::NotFound));
    let refused = b.position().unwrap().sequence;
    let missing = Ok(Err(Refusal::Broker(Error::NotFound)));
    assert_eq!(b.recorded::<mf_wire::record::Pin>(refused), missing);
    // The refusal belongs to its operation. It is no refusal of another one.
    assert_eq!(b.recorded::<Cell>(refused), Err(Error::RecoveryOnly));
    // The bytes of `create` fit every empty answer, and only one operation.
    assert_eq!(b.recorded::<()>(0), Ok(Ok(())));
    assert_eq!(b.recorded::<bool>(0), Err(Error::RecoveryOnly));
    kept!(b.advance_evidence(c, 2));

    let bytes = b"ab";
    let request = SealRequest {
        request: RequestId::from_raw(48),
        bytes,
        expected: ObjectType::AIR_SEGMENT.id_of(bytes),
    };
    let mut s = b.segments(c);
    let handle = s.seal(request).unwrap();
    s.read(&handle).unwrap();
    drop(s);
    let b = d.open();
    let last = b.position().unwrap().sequence;
    let shown = Disclosed {
        object: ObjectType::BLOB.id_of(bytes),
        length: 2,
    };
    assert_eq!(b.recorded(last), Ok(Ok(shown)));
    assert_eq!(b.recorded::<SegmentHandle>(last - 1), Ok(Ok(handle)));
}
#[test]
fn a_published_object_comes_back_from_the_chain() {
    let (d, mut b) = running();
    let (c, k) = (call(), key());
    b.submit(c, 5, k).unwrap();
    b.ack_quiesced(c, capture(b"x")).unwrap();
    let holds = b.ack_quiesced(c, fact(BILL)).unwrap();
    let at = b.position().unwrap().sequence;
    let id = b.publish(c, 5, k, RequestId::from_raw(42), b"x").unwrap();
    drop(b);
    let b = d.open();
    assert_eq!(b.recorded::<Holds>(at), Ok(Ok(holds)));
    assert_eq!(b.recorded::<ObjectId>(at + 1), Ok(Ok(id)));
}
#[test]
fn each_epoch_of_a_run_is_another_submission() {
    let (d, mut b) = running();
    let (c, k) = (call(), key());
    b.submit(c, 5, k).unwrap();
    let first = entries(&d).pop().unwrap();
    b.ack_quiesced(c, capture(b"x")).unwrap();
    b.ack_quiesced(c, fact(BILL)).unwrap();
    let next = Key {
        generation: 4,
        attempt: 42,
        ..k
    };
    let request = Request {
        key: next,
        upper: [(Meter::Money, 3), (Meter::Fuel, 1)].into(),
        covered_by: None,
        deadline: 80,
    };
    b.reserve(c, 0, request, Occupancy::default()).unwrap();
    b.submit(c, 5, next).unwrap();
    let second = entries(&d).pop().unwrap();
    assert_eq!((first.2.as_str(), second.2.as_str()), ("Done", "Done"));
    assert_ne!(request_id(&first.0), request_id(&second.0));
    // A repeat of one submission keeps its ID.
    b.submit(c, 5, next).unwrap();
    assert_eq!(entries(&d).pop().unwrap().0, second.0);
}
#[test]
fn a_repeated_submission_returns_its_receipt_and_issues_nothing() {
    let (d, mut b) = running();
    let (c, k) = (call(), key());
    b.submit(c, 5, k).unwrap();
    let first = entries(&d).pop().unwrap();
    // The answer was lost, and the caller asks again at a later time.
    drop(b);
    let mut b = d.open();
    b.submit(Call { now: 11, ..c }, 5, k).unwrap();
    // The attempt is over. Its receipt stays, and nothing is issued.
    b.ack_quiesced(c, capture(b"x")).unwrap();
    b.ack_quiesced(c, fact(BILL)).unwrap();
    let state = entries(&d).pop().unwrap().3;
    b.submit(c, 5, k).unwrap();
    let last = entries(&d).pop().unwrap();
    assert_eq!(
        (&last.0, &last.1, last.2.as_str()),
        (&first.0, &first.1, "Done")
    );
    assert_eq!(last.3, state);
    // Another attempt in the same epoch of this run is another submission.
    let other = Key {
        attempt: 42,
        operation: 8,
        ..k
    };
    let request = Request {
        key: other,
        upper: [(Meter::Money, 3), (Meter::Fuel, 1)].into(),
        covered_by: None,
        deadline: 80,
    };
    b.reserve(c, 0, request, Occupancy::default()).unwrap();
    assert_eq!(b.submit(c, 5, other), Err(Error::Conflict));
    // The receipt needs the rights of today.
    b.revoke(c.grant).unwrap();
    assert_eq!(b.submit(c, 5, k), Err(Error::NotFound));
}
#[test]
fn a_repeated_publication_needs_no_room() {
    use mf_types::segment::{SealRequest, SegmentError, SegmentStore};
    let (d, mut b) = running();
    let (c, k, id) = (call(), key(), RequestId::from_raw(42));
    b.submit(c, 5, k).unwrap();
    b.ack_quiesced(c, capture(b"x")).unwrap();
    b.ack_quiesced(c, fact(BILL)).unwrap();
    let first = b.publish(c, 5, k, id, b"x").unwrap();
    let mut s = b.segments(c);
    let refused = (0..1000u128).find_map(|n| {
        let bytes = n.to_le_bytes();
        let request = SealRequest {
            request: RequestId::from_raw(n),
            bytes: &bytes,
            expected: ObjectType::AIR_SEGMENT.id_of(&bytes),
        };
        s.seal(request).err()
    });
    let Some(SegmentError::Unavailable(why)) = refused else {
        panic!("the quota never ran out: {refused:?}");
    };
    assert!(why.contains("quota"), "{why}");
    drop(s);
    let mut b = d.open();
    assert_eq!(b.publish(c, 5, k, id, b"x"), Ok(first));
    assert_eq!(b.publish(c, 5, k, id, b"y"), Err(Error::Conflict));
    assert_eq!(entries(&d).pop().unwrap().2, "Aborted.Conflict");
    // The caller may still see only what it can see today.
    b.revoke(c.grant).unwrap();
    assert_eq!(b.publish(c, 5, k, id, b"x"), Err(Error::NotFound));
}
#[test]
fn a_review_comes_back_whole_after_reopening() {
    let (d, mut b) = setup();
    let c = call();
    let mut p = proposal(1, Cell::default(), 42);
    p.cells.insert(91, (Cell::default(), vec![3]));
    let review = b.review(c, &p).unwrap();
    let at = b.position().unwrap().sequence;
    drop((b, p));
    let mut b = d.open();
    let kept: Review = b.recorded(at).unwrap().unwrap();
    assert_eq!(kept, review);
    // The kept review alone carries the decision and every new cell.
    let id = RequestId::from_raw(1);
    let receipt = b.decide(c, id, &kept, Action::Accept).unwrap();
    for (cell, bytes) in [(1, vec![42]), (91, vec![3])] {
        let object = receipt.cells[&cell].object.unwrap();
        assert_eq!(b.read(c, object, 0..1), Ok(bytes));
    }
}
/// Let every write of this kind to one table fail.
fn deny(d: &Dir, write: &str) {
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    db.execute_batch(&format!(
        "CREATE TRIGGER deny BEFORE {write} BEGIN SELECT RAISE(ABORT,'denied'); END;"
    ))
    .unwrap();
}
fn permit_again(d: &Dir) {
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    db.execute_batch("DROP TRIGGER deny").unwrap();
}
#[test]
fn a_failed_log_row_is_an_abort_and_not_allowed() {
    let (d, b) = setup();
    let c = call();
    b.list(c).unwrap();
    let rows = log_rows(&d);
    deny(&d, "INSERT ON access_log");
    assert_eq!(b.cell(c, 1), Err(Error::Unavailable));
    let at = b.position().unwrap().sequence;
    permit_again(&d);
    assert_eq!(entries(&d).pop().unwrap().2, "Aborted.Unavailable");
    assert_eq!(log_rows(&d), rows);
    drop(b);
    let b = d.open();
    let aborted = Ok(Err(Refusal::Broker(Error::Unavailable)));
    assert_eq!(b.recorded::<Cell>(at), aborted);
    // The position is settled, so the next access works.
    assert_eq!(b.cell(c, 1), Ok(Cell::default()));
}
#[test]
fn an_unnamed_right_is_refused_before_the_chain() {
    let (d, b) = setup();
    let (before, rows) = (b.position(), log_rows(&d));
    let refused = b.authorize(call(), Right::Unspecified);
    assert_eq!(refused, Err(Error::NotFound));
    assert_eq!((b.position(), log_rows(&d)), (before, rows));
}
#[test]
fn a_store_refusal_keeps_its_code_and_words() {
    use mf_types::segment::{SealRequest, SegmentError, SegmentStore};
    let (d, b) = setup();
    let mut s = b.segments(call());
    let request = SealRequest {
        request: RequestId::from_raw(48),
        bytes: b"ab",
        expected: ObjectType::AIR_SEGMENT.id_of(b"ab"),
    };
    let handle = s.seal(request).unwrap();
    deny(&d, "DELETE ON pin");
    let refused = s.release(handle).unwrap_err();
    permit_again(&d);
    drop(s);
    let b = d.open();
    let last = b.position().unwrap().sequence;
    let shown = b.recorded::<()>(last).unwrap().unwrap_err();
    assert_eq!(shown, Refusal::Segment(refused.clone()));
    let SegmentError::Unavailable(words) = refused else {
        panic!("not a refusal of the store: {refused:?}");
    };
    assert!(words.contains("MF60"), "{words}");
    // The refused release keeps its row in the log and the pin.
    assert_eq!(log_rows(&d).last(), Some(&("release".into(), false)));
    assert_eq!(pins(&d), 1);
}
#[test]
fn a_refused_seal_binds_the_submitted_bytes() {
    use mf_types::segment::{SealRequest, SegmentError, SegmentHandle, SegmentStore};
    let (d, b) = setup();
    let mut s = b.segments(call());
    let id = |bytes: &[u8]| ObjectType::AIR_SEGMENT.id_of(bytes);
    let mut seal = |bytes: &[u8], expected| {
        let request = RequestId::from_raw(48);
        let answer = s.seal(SealRequest {
            request,
            bytes,
            expected,
        });
        let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
        let result: Vec<u8> = db
            .query_row(
                "SELECT result FROM chain ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let (request, body, outcome, _) = entries(&d).pop().unwrap();
        assert_eq!(request_id(&request), 48u128.to_le_bytes());
        for part in [
            expected.as_bytes().as_slice(),
            id(bytes).as_bytes(),
            &(bytes.len() as u64).to_le_bytes(),
        ] {
            assert!(body.windows(part.len()).any(|held| held == part));
        }
        (answer.is_ok(), outcome, result, body)
    };
    let mismatch = [id(b"ab"), id(b"ba")].map(|id| *id.as_bytes()).concat();
    let wrong = seal(b"ba", id(b"ab"));
    assert_eq!(wrong.1, "Refused.DigestMismatch");
    assert_eq!(wrong.2, mismatch);
    // Other bytes under the same request ID and expectation are another body.
    assert_ne!(seal(b"bb", id(b"ab")).3, wrong.3);
    let big = vec![0; 4097];
    let large = seal(&big, id(&big));
    assert_eq!(large.1, "Refused.TooLarge");
    assert_eq!(large.2, [4096u64, 4097].map(u64::to_le_bytes).concat());
    assert_eq!(seal(b"ab", id(b"ab")).1, "Allowed");
    let conflict = seal(b"ba", id(b"ba"));
    assert_eq!(conflict.1, "Refused.Conflict");
    assert_eq!(conflict.2, 48u128.to_le_bytes());
    drop(s);
    let b = d.open();
    let last = b.position().unwrap().sequence;
    let request = RequestId::from_raw(48);
    let refused = Refusal::Segment(SegmentError::Conflict { request });
    assert_eq!(b.recorded::<SegmentHandle>(last), Ok(Err(refused)));
}

const FIRST_CONTROL: &str = concat!(
    "61ce0cf2d2a4e1019cd437ededae9adfef126e4f214c372ce464fd57ddbb2a3b",
    "0c00000000000000d65a25ba8e934c1eab6aea6ab222b2bed255050281cde23a",
    "c2a5fa7cf10101c0000000000000000000000000000000000000000000000000",
    "000000000000000000ecba18f9f4816619ecbfde11ab541970c0ddc6de215193",
    "55cf416da08d7735eb"
);
/// The files of a scope as the first managed version left them.
fn first_version() -> Dir {
    let mut d = Dir::new();
    d.1 = 77;
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    db.execute_batch(include_str!("data/first_catalog.sql"))
        .unwrap();
    for (kind, bytes) in [
        (ObjectType::BLOB, &[42][..]),
        (ObjectType::BLOB, &[43]),
        (ObjectType::AIR_SEGMENT, b"ab"),
    ] {
        let hex = kind.id_of(bytes).to_hex();
        let folder = "catalog/domains/1/b3-v1/objects";
        let folder = d.0.join(folder).join(&hex[..2]);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(hex), bytes).unwrap();
    }
    let control: Vec<u8> = (0..FIRST_CONTROL.len() / 2)
        .map(|i| u8::from_str_radix(&FIRST_CONTROL[2 * i..2 * i + 2], 16).unwrap())
        .collect();
    let name = "011c4c020a55ac191c3a43d1b2c86d048f079f8d972244373cb5ba6c265b3caa";
    fs::write(d.0.join("control").join(name), control).unwrap();
    d
}
type First = (i64, Vec<u8>, [u8; 32], [u8; 32]);
fn first_entries(d: &Dir) -> (Vec<First>, i64) {
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    let mut query = db
        .prepare("SELECT seq,command,state,digest FROM prefix ORDER BY seq")
        .unwrap();
    let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)));
    let rows = rows.unwrap().map(|row| row.unwrap()).collect();
    let pins = db.query_row("SELECT count(*) FROM pin", [], |r| r.get(0));
    (rows, pins.unwrap())
}
#[test]
fn a_catalog_of_the_first_version_keeps_its_chain_and_pins() {
    use mf_types::segment::{SegmentHandle, SegmentStore};
    let d = first_version();
    let before = first_entries(&d);
    assert_eq!((before.0.len(), before.1), (13, 6));
    let tip = before.0.last().unwrap();
    let c = call();
    let mut b = d.open();
    let position = b.position().unwrap();
    assert_eq!((position.sequence, position.digest), (tip.0, tip.3));
    let cell = b.cell(c, 1).unwrap();
    assert_eq!(cell.object, Some(ObjectType::BLOB.id_of(&[42])));
    // The present chain takes the next position. The old entries stay.
    assert_eq!(b.position().unwrap().sequence, tip.0 + 1);
    assert_eq!(b.recorded(tip.0 + 1), Ok(Ok(cell)));
    assert_eq!(b.recorded::<Cell>(tip.0), Err(Error::NotFound));
    assert_eq!(first_entries(&d), before);
    assert!(b.running_pin(c, 21).unwrap().valid());
    assert_eq!(b.resolve(c, key()).unwrap().money, 8);
    let review = b.review(c, &proposal(2, cell, 43)).unwrap();
    let id = RequestId::from_raw(2);
    b.decide(c, id, &review, Action::Accept).unwrap();
    let handle = SegmentHandle::new(ObjectType::AIR_SEGMENT.id_of(b"ab"), 1725301766010804217);
    assert_eq!(b.segments(c).read(&handle), Ok(b"ab".to_vec()));
    let b = d.open();
    assert_eq!(b.cell(c, 1).unwrap().generation, 2);
    assert_eq!(first_entries(&d).0, before.0);
    drop(b);

    // A changed old entry holds the scope like a changed new one.
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    db.execute("UPDATE prefix SET command=x'00' WHERE seq=4", [])
        .unwrap();
    assert_eq!(d.open().list(c), Err(Error::RecoveryOnly));
}
#[test]
fn an_unverified_first_version_stays_held_and_complete() {
    for case in ["pending", "missing", "older"] {
        let d = first_version();
        let before = first_entries(&d);
        let file = control_file(&d);
        let mut control = fs::read(&file).unwrap();
        control.truncate(105);
        match case {
            "pending" => control[72] = 1,
            "older" => {
                control[32] = 11;
                control[40..72].copy_from_slice(&before.0[11].3);
            }
            _ => {}
        }
        let tag = blake3::keyed_hash(&[0x42; 32], &control);
        control.extend(tag.as_bytes());
        fs::write(&file, control).unwrap();
        if case == "missing" {
            fs::remove_file(&file).unwrap();
        }
        assert_eq!(d.open().list(call()), Err(Error::RecoveryOnly), "{case}");
        assert_eq!(first_entries(&d), before, "{case}");
        assert!(entries(&d).is_empty(), "{case}");
    }
}

/// What the chain keeps for the last request: its ID, body, outcome and state.
fn last(d: &Dir) -> Entry {
    entries(d).pop().unwrap()
}
/// Ask again after a lost answer: a new handle and a later time. The answer is
/// the first one, and only the chain grows.
macro_rules! again {
    ($d:ident, $b:ident, $c:ident => $call:expr) => {{
        let first = $call;
        let kept = last(&$d);
        drop($b);
        $b = $d.open();
        $c.now += 1;
        assert_eq!($call, first, "{}", stringify!($call));
        let repeated = last(&$d);
        assert_eq!((&repeated.0, repeated.3), (&kept.0, kept.3));
        first.unwrap()
    }};
}
#[test]
fn an_identical_retry_gives_back_the_first_receipt() {
    let (d, mut b) = setup();
    let mut c = call();
    let full = [Right::Read, Right::Execute, Right::Cancel, Right::Promote];
    again!(d, b, c => b.grant(Call { grant: 20, ..c }, permit(&full)));
    let a = again!(d, b, c => b.review(c, &proposal(1, Cell::default(), 1)));
    let id = RequestId::from_raw(1);
    let made = again!(d, b, c => b.decide(c, id, &a, Action::Accept)).cells[&1];
    // A decided proposal still gives back its review.
    assert_eq!(b.review(c, &proposal(1, Cell::default(), 1)), Ok(a));
    let pin = again!(d, b, c => b.pin_campaign(c, 11, 1, made));
    again!(d, b, c => b.start_under(c, 11, 21));
    // The cell moved on. The pin and its receipt stay.
    let next = b.review(c, &proposal(2, made, 2)).unwrap();
    b.decide(c, RequestId::from_raw(2), &next, Action::Accept)
        .unwrap();
    again!(d, b, c => b.pin_campaign(c, 11, 1, made));
    again!(d, b, c => b.fund(c, budget(10)));
    let child: Amounts = [
        (Meter::Money, 1),
        (Meter::Fuel, 1),
        (Meter::WallNanoseconds, 0),
    ]
    .into();
    for node in [1, 2] {
        let opened = again!(d, b, c => b.delegate(c, 0, node, child.clone()));
        assert_eq!(opened, Answer::Opened);
    }
    again!(d, b, c => b.stop(c, 1));
    let closed = again!(d, b, c => b.close_budget(c, 1, true));
    assert_eq!(closed, Answer::Closed);
    // The node is closed now. The receipt of its stop stays the first one.
    again!(d, b, c => b.stop(c, 1));
    let held = again!(d, b, c => b.close_budget(c, 2, false));
    assert_eq!(held, Answer::Held);
    b.close_budget(c, 2, true).unwrap();
    assert_eq!(b.close_budget(c, 2, false), Ok(Answer::Held));
    again!(d, b, c => b.invalidate(c, 11));
    again!(d, b, c => b.expire_reviews(5));
    // The running work keeps its pin. The invalid pin itself is not renewed.
    assert_eq!(b.start_under(c, 11, 21), Ok(pin));
    assert_eq!(b.pin_campaign(c, 11, 1, made), Err(Error::Conflict));
    again!(d, b, c => b.advance_evidence(c, 2));
    again!(d, b, c => b.revoke(20));
    // After a revoke the repeat gives nothing back.
    let gone = b.grant(Call { grant: 20, ..c }, permit(&full));
    assert_eq!(gone, Err(Error::NotFound));
    b.revoke(c.grant).unwrap();
    let before = last(&d);
    assert_eq!(b.fund(c, budget(10)), Err(Error::NotFound));
    assert_eq!(b.start_under(c, 11, 21), Err(Error::NotFound));
    assert_eq!(b.delegate(c, 0, 1, child), Err(Error::NotFound));
    assert_eq!(last(&d), before);
}
#[test]
fn a_changed_body_under_a_used_id_is_a_conflict() {
    let (d, mut b) = setup();
    let c = call();
    let other = Call { grant: 20, ..c };
    b.grant(other, permit(&[Right::Read])).unwrap();
    let a = b.review(c, &proposal(1, Cell::default(), 1)).unwrap();
    let id = RequestId::from_raw(1);
    let head = b.decide(c, id, &a, Action::Accept).unwrap().cells[&1];
    for campaign in [11, 12] {
        b.pin_campaign(c, campaign, 1, head).unwrap();
    }
    b.start_under(c, 11, 21).unwrap();
    b.fund(c, budget(10)).unwrap();
    let child = |money| -> Amounts {
        [
            (Meter::Money, money),
            (Meter::Fuel, 1),
            (Meter::WallNanoseconds, 0),
        ]
        .into()
    };
    b.delegate(c, 0, 1, child(1)).unwrap();
    let state = last(&d).3;
    type Changed<'a> = &'a dyn Fn(&mut Broker) -> Result<()>;
    let calls: [Changed; 7] = [
        &|b| b.grant(other, permit(&[Right::Read, Right::Promote])),
        &|b| b.review(c, &proposal(1, Cell::default(), 2)).map(drop),
        &|b| b.pin_campaign(c, 11, 2, head).map(drop),
        &|b| b.start_under(c, 12, 21).map(drop),
        &|b| b.fund(c, budget(9)),
        &|b| b.delegate(c, 0, 1, child(2)).map(drop),
        &|b| b.delegate(c, 1, 1, child(1)).map(drop),
    ];
    for (i, call) in calls.iter().enumerate() {
        assert_eq!(call(&mut b), Err(Error::Conflict), "{i}");
        let kept = last(&d);
        assert_eq!((kept.2.as_str(), kept.3), ("Aborted.Conflict", state));
    }
}
#[test]
fn a_receipt_needs_the_read_right_of_today() {
    let (d, mut b) = setup();
    let c = call();
    // These callers may act and may not read.
    let (run, lead) = (Call { grant: 20, ..c }, Call { grant: 21, ..c });
    b.grant(run, permit(&[Right::Execute])).unwrap();
    b.grant(lead, permit(&[Right::Promote])).unwrap();
    let k = key();
    let request = Request {
        key: k,
        upper: [(Meter::Money, 3), (Meter::Fuel, 1)].into(),
        covered_by: None,
        deadline: 80,
    };
    let child: Amounts = [
        (Meter::Money, 1),
        (Meter::Fuel, 1),
        (Meter::WallNanoseconds, 0),
    ]
    .into();
    type Act<'a> = &'a dyn Fn(&mut Broker) -> Result<()>;
    let hold = Occupancy::default();
    let acts: [Act; 9] = [
        &|b| b.fund(run, budget(10)),
        &|b| b.delegate(run, 0, 1, child.clone()).map(drop),
        &|b| b.reserve(run, 0, request.clone(), hold).map(drop),
        &|b| b.submit(run, 5, k),
        &|b| b.settle(run, k, packet(1, 2)).map(drop),
        &|b| b.ack_quiesced(run, fact(GONE)).map(drop),
        &|b| b.close_budget(run, 1, true).map(drop),
        &|b| b.ack_quiesced(run, fact(BILL)).map(drop),
        &|b| b.advance_evidence(lead, 2),
    ];
    for (i, act) in acts.iter().enumerate() {
        assert_eq!(act(&mut b), Ok(()), "{i}");
        let first = last(&d);
        assert_eq!(act(&mut b), Err(Error::NotFound), "{i}");
        // The refusal takes its position and changes nothing.
        let kept = last(&d);
        assert_eq!((&kept.0, &kept.1), (&first.0, &first.1), "{i}");
        assert_eq!((kept.2.as_str(), kept.3), ("Aborted.NotFound", first.3));
    }
}
#[test]
fn a_node_closed_by_another_caller_is_shown_only_to_a_reader() {
    let (d, mut b) = with_child();
    let run = Call {
        grant: 20,
        ..call()
    };
    b.grant(run, permit(&[Right::Execute])).unwrap();
    b.close_budget(run, 1, true).unwrap();
    assert_eq!(b.close_budget(call(), 1, true), Ok(Answer::Replay));
    let other = Call { grant: 21, ..run };
    b.grant(other, permit(&[Right::Execute])).unwrap();
    assert_eq!(b.close_budget(other, 1, true), Err(Error::NotFound));
    assert_eq!(last(&d).2, "Aborted.NotFound");
}
/// The child runs one attempt, and other work waits in the root until 30.
fn with_waiter() -> (Dir, Broker, Key) {
    let (d, mut b) = with_active_child();
    let waiter = Key {
        attempt: 43,
        ..key()
    };
    let request = Request {
        key: waiter,
        upper: [(Meter::Money, 4)].into(),
        deadline: 30,
        covered_by: None,
    };
    let waits = b.reserve(call(), 0, request, Occupancy::default());
    assert_eq!(waits, Ok(Answer::Waits));
    (d, b, waiter)
}
#[test]
fn a_repeated_report_never_shows_what_a_local_stop_changed() {
    let c = call();
    let halt = Call { grant: 20, ..c };
    // Who reports first, who repeats it, and which stop has no record yet.
    for (first, again, node) in [
        (c, c, 1),
        (c, c, 0),
        (halt, halt, 1),
        (c, halt, 1),
        (halt, halt, 0),
    ] {
        let case = (first.grant, again.grant, node);
        let (d, mut b, waiter) = with_waiter();
        b.grant(halt, permit(&[Right::Cancel])).unwrap();
        let holds = b.ack_quiesced(first, stop_fact(42)).unwrap();
        assert_eq!((holds.money, holds.billed), (1, false));
        let bill = Fact {
            attempt: Some(42),
            ..fact(BILL)
        };
        let billed = b.ack_quiesced(c, bill).unwrap();
        assert_eq!((billed.money, billed.billed), (0, true));
        stop_locally(&d, &mut b, node);
        drop(b);
        let mut b = d.open();
        assert_eq!(pending(&b), [node]);
        // The repeat records the stop. Its own answer is the first one, and
        // only for a reader.
        let expected = if again.grant == c.grant {
            Ok(holds)
        } else {
            Err(Error::NotFound)
        };
        let late = Call { now: 40, ..again };
        assert_eq!(b.ack_quiesced(late, stop_fact(42)), expected, "{case:?}");
        let state = durable(&d);
        assert_eq!(b.ack_quiesced(late, stop_fact(42)), expected, "{case:?}");
        assert_eq!(durable(&d), state, "{case:?}");
        if node == 1 {
            // This attempt was all the work below, so the stop is confirmed.
            assert!(pending(&b).is_empty());
            // Work outside the stopped node did not move, and neither did time.
            let s = b.budget_state(c, 0).unwrap();
            assert_eq!(s.ops[&waiter], Answer::Waits, "{case:?}");
        } else {
            assert_eq!(pending(&b), [0]);
        }
        drop(b);
        let outcome = if node == 1 { "Confirmed" } else { "Pending" };
        assert_delivery(&d, node, outcome);
    }
}
#[test]
fn recording_a_local_stop_moves_only_that_stop() {
    let (d, mut b, waiter) = with_waiter();
    let halt = Call {
        grant: 20,
        ..call()
    };
    b.grant(halt, permit(&[Right::Cancel])).unwrap();
    stop_locally(&d, &mut b, 1);
    drop(b);
    let mut b = d.open();
    let late = Call { now: 40, ..halt };
    let before = b.position().unwrap().sequence;
    assert_eq!(b.stop(late, 1), Ok(Answer::Stopped));
    assert_eq!(pending(&b), [1]);
    // The record of the local stop comes first, then the request of today.
    assert_eq!(b.recorded::<()>(before + 1), Ok(Ok(())));
    let answer = b.recorded::<Answer>(before + 2);
    assert_eq!(answer, Ok(Ok(Answer::Stopped)));
    b.ack_quiesced(halt, stop_fact(42)).unwrap();
    assert!(pending(&b).is_empty());
    let s = b.budget_state(call(), 0).unwrap();
    assert_eq!(s.ops[&waiter], Answer::Waits);
}
#[test]
fn a_new_policy_ends_the_grant_that_set_it() {
    let (d, mut b) = setup();
    let admin = Call {
        grant: 18,
        ..call()
    };
    b.grant(admin, permit(&[Right::Read, Right::PolicyAdmin]))
        .unwrap();
    b.advance_policy(admin, 2).unwrap();
    let kept = last(&d);
    // Every grant of the old policy is over, so its repeat gives nothing back.
    assert_eq!(b.advance_policy(admin, 2), Err(Error::NotFound));
    let again = b.grant(admin, permit(&[Right::Read, Right::PolicyAdmin]));
    assert_eq!(again, Err(Error::NotFound));
    assert_eq!(last(&d).3, kept.3);
}
#[test]
fn a_missing_work_is_recorded_as_missing() {
    let (d, b) = setup();
    assert_eq!(b.running_pin(call(), 21), Err(Error::NotFound));
    assert_eq!(last(&d).2, "Refused.NotFound");
}
/// The storage which the volume holds below one folder.
fn storage(folder: &std::path::Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let info = folder.symlink_metadata().unwrap();
    let below = if info.is_dir() {
        let entries = fs::read_dir(folder).unwrap();
        entries.map(|entry| storage(&entry.unwrap().path())).sum()
    } else {
        0
    };
    info.blocks() * 512 + below
}
#[test]
fn a_review_of_many_cells_stays_in_the_quota() {
    let (d, mut b) = setup();
    let c = call();
    let mut p = proposal(1, Cell::default(), 0);
    let first = b.review(c, &p).unwrap();
    p.id = 2;
    p.cells = (0..255)
        .map(|n| (n, (Cell::default(), vec![n as u8; 4096])))
        .collect();
    assert_eq!(b.review(c, &p), Err(Error::Unavailable));
    assert!(storage(&d.0.join("catalog/domains/1")) <= 1 << 18);
    // The bytes that came first are no proposal. A known review needs no room.
    drop(b);
    let mut b = d.open();
    let repeated = b.review(c, &proposal(1, Cell::default(), 0));
    assert_eq!(repeated, Ok(first));
    let id = RequestId::from_raw(1);
    let kept = b.position();
    assert_eq!(b.review(c, &p), Err(Error::Unavailable));
    assert_eq!(b.position(), kept);
    assert_eq!(
        b.decide(c, id, &repeated.unwrap(), Action::Reject)
            .unwrap()
            .action,
        Action::Reject
    );
}

fn pins(d: &Dir) -> i64 {
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    db.query_row("SELECT count(*) FROM pin", [], |r| r.get(0))
        .unwrap()
}
#[test]
fn a_pin_changes_only_together_with_its_record() {
    use mf_types::segment::{SealRequest, SegmentError, SegmentStore};
    let (d, b) = setup();
    let mut s = b.segments(call());
    let request = SealRequest {
        request: RequestId::from_raw(48),
        bytes: b"ab",
        expected: ObjectType::AIR_SEGMENT.id_of(b"ab"),
    };
    let hex = request.expected.to_hex();
    let folder = format!("catalog/domains/1/b3-v1/objects/{}", &hex[..2]);
    let file = d.0.join(folder).join(&hex);
    let first = last(&d);
    deny(&d, "INSERT ON access_log");
    assert_eq!(s.seal(request), Err(SegmentError::UnknownHandle));
    permit_again(&d);
    // One position holds the request and its abort. Nothing was pinned.
    let kept = last(&d);
    assert_eq!((kept.2.as_str(), kept.3), ("Aborted.Unavailable", first.3));
    assert_eq!((pins(&d), file.exists()), (0, false));
    let count = entries(&d).len();
    let handle = s.seal(request).unwrap();
    assert_eq!((entries(&d).len(), pins(&d)), (count + 1, 1));
    let sealed = last(&d);
    deny(&d, "INSERT ON access_log");
    assert_eq!(s.release(handle), Err(SegmentError::UnknownHandle));
    permit_again(&d);
    let kept = last(&d);
    assert_eq!((kept.2.as_str(), kept.3), ("Aborted.Unavailable", sealed.3));
    assert_eq!(pins(&d), 1);
    assert_eq!(s.read(&handle), Ok(b"ab".to_vec()));
    let count = entries(&d).len();
    s.release(handle).unwrap();
    assert_eq!((entries(&d).len(), pins(&d)), (count + 1, 0));
}
#[test]
fn an_access_uses_its_allowance_only_together_with_its_record() {
    use mf_types::segment::{SealRequest, SegmentError, SegmentStore};
    let (d, mut b) = running();
    let c = call();
    let a = b.review(c, &proposal(1, Cell::default(), 42)).unwrap();
    let receipt = b.decide(c, RequestId::from_raw(1), &a, Action::Accept);
    let object = receipt.unwrap().cells[&1].object.unwrap();
    let state = last(&d).3;
    deny(&d, "INSERT ON access_log");
    // A later time, so a budget state would move the clock of the ledger.
    let late = Call { now: 12, ..c };
    assert_eq!(b.read(c, object, 0..1), Err(Error::Unavailable));
    assert_eq!(b.budget_state(late, 0), Err(Error::Unavailable));
    permit_again(&d);
    for kept in entries(&d).iter().rev().take(2) {
        assert_eq!((kept.2.as_str(), kept.3), ("Aborted.Unavailable", state));
    }
    let mut s = b.segments(c);
    let bytes = b"ab";
    let expected = ObjectType::AIR_SEGMENT.id_of(bytes);
    let request = RequestId::from_raw(48);
    let handle = s
        .seal(SealRequest {
            request,
            bytes,
            expected,
        })
        .unwrap();
    let state = last(&d).3;
    deny(&d, "INSERT ON access_log");
    assert_eq!(s.read(&handle), Err(SegmentError::UnknownHandle));
    permit_again(&d);
    let kept = last(&d);
    assert_eq!((kept.2.as_str(), kept.3), ("Aborted.Unavailable", state));
}
/// The digest of every durable record outside the chain.
fn durable(d: &Dir) -> [u8; 32] {
    last(d).3
}
#[test]
fn a_repeated_report_gives_back_its_first_holds() {
    let (d, mut b) = running();
    let c = call();
    b.submit(c, 5, key()).unwrap();
    let mut first = Vec::new();
    for report in [GONE, QUIET, BILL] {
        first.push(b.ack_quiesced(c, fact(report)).unwrap());
    }
    // Another amount under the same identity is still a dispute.
    first.push(b.ack_quiesced(c, changed_bill(5)).unwrap());
    assert!(first[3].quarantined);
    assert_ne!(first[0], first[1]);
    let state = durable(&d);
    drop(b);
    let mut b = d.open();
    let reports = [fact(GONE), fact(QUIET), fact(BILL), changed_bill(5)];
    for (report, holds) in reports.into_iter().zip(first) {
        let late = Call { now: 60, ..c };
        assert_eq!(b.ack_quiesced(late, report), Ok(holds));
        assert_eq!(durable(&d), state);
    }
    // The holds of now come from their own request.
    assert!(b.resolve(c, key()).unwrap().quarantined);
}
#[test]
fn a_later_retry_leaves_unrelated_work_alone() {
    let (d, mut b) = with_child();
    let c = call();
    let k = key();
    let other = Call { grant: 20, ..c };
    b.grant(other, permit(&[Right::Read, Right::Execute]))
        .unwrap();
    // It waits for room and its deadline comes before the retries.
    let waiter = Key { attempt: 42, ..k };
    let pending = Request {
        key: waiter,
        upper: [(Meter::Money, 4)].into(),
        deadline: 30,
        covered_by: None,
    };
    let hold = Occupancy::default();
    let waits = Ok(Answer::Waits);
    assert_eq!(b.reserve(c, 0, pending.clone(), hold), waits);
    let mut upper = budget(8);
    upper.insert(Meter::Fuel, 1);
    let admitted = Request {
        key: k,
        upper,
        deadline: 80,
        covered_by: None,
    };
    let held = Occupancy {
        cpu: 1,
        plain: 200,
        shared: 80,
    };
    let conflict = Ok(Answer::SettlementConflict);
    assert_eq!(b.settle(c, k, packet(1, 2)), Ok(Answer::Posted));
    assert_eq!(b.settle(c, k, packet(1, 3)), conflict);
    let holds = b.ack_quiesced(c, fact(GONE)).unwrap();
    assert_eq!(b.stop(c, 1), Ok(Answer::Stopped));
    let asked = b.ack_quiesced(c, stop_fact(k.attempt)).unwrap();
    assert_eq!(b.close_budget(c, 1, true), Ok(Answer::Closed));
    let state = durable(&d);
    drop(b);
    let mut b = d.open();
    for now in [11, 40] {
        let c = Call { now, ..c };
        let other = Call { now, ..other };
        assert_eq!(b.reserve(c, 0, pending.clone(), hold), waits);
        let running = b.reserve(c, 0, admitted.clone(), held);
        assert_eq!(running, Ok(Answer::CancelRequested));
        for caller in [c, other] {
            assert_eq!(b.settle(caller, k, packet(1, 2)), Ok(Answer::Replay));
            assert_eq!(b.settle(caller, k, packet(1, 3)), conflict);
        }
        assert_eq!(b.ack_quiesced(c, fact(GONE)), Ok(holds));
        assert_eq!(b.ack_quiesced(c, stop_fact(k.attempt)), Ok(asked));
        assert_eq!(b.stop(c, 1), Ok(Answer::Stopped));
        assert_eq!(b.close_budget(c, 1, true), Ok(Answer::Closed));
        // The same record sent by another caller changes nothing either.
        assert_eq!(b.close_budget(other, 1, true), Ok(Answer::Replay));
        b.ack_quiesced(other, fact(GONE)).unwrap();
        assert_eq!(durable(&d), state, "{now}");
    }
    let s = b.budget_state(Call { now: 40, ..c }, 0).unwrap();
    assert_eq!(s.ops[&waiter], Answer::DeadlinePassed);
}
#[test]
fn an_old_request_does_not_reach_a_newer_record() {
    let (d, mut b) = setup();
    let c = call();
    b.expire_reviews(90).unwrap();
    let review = b.review(c, &proposal(1, Cell::default(), 1)).unwrap();
    let state = durable(&d);
    drop(b);
    let mut b = d.open();
    b.expire_reviews(90).unwrap();
    assert_eq!(durable(&d), state);
    b.decide(c, RequestId::from_raw(1), &review, Action::Accept)
        .unwrap();
    // Nothing was withdrawn, so no receipt says so and none can hide a
    // later withdrawal of a real grant.
    assert_eq!(b.revoke(20), Err(Error::NotFound));
    let other = Call { grant: 20, ..c };
    b.grant(other, permit(&[Right::Read])).unwrap();
    b.list(other).unwrap();
    b.revoke(20).unwrap();
    assert_eq!(b.list(other), Err(Error::NotFound));
    let state = durable(&d);
    b.revoke(20).unwrap();
    assert_eq!(durable(&d), state);
}
#[test]
fn a_policy_change_comes_back_from_the_chain() {
    let (d, mut b) = setup();
    let admin = Call {
        grant: 18,
        ..call()
    };
    b.grant(admin, permit(&[Right::PolicyAdmin])).unwrap();
    b.advance_policy(admin, 2).unwrap();
    let at = b.position().unwrap().sequence;
    drop(b);
    let b = d.open();
    assert_eq!(b.recorded::<()>(at), Ok(Ok(())));
    let (request, body, outcome, _) = last(&d);
    let name = b"advance policy";
    assert_eq!(&request[8..8 + name.len()], name);
    // The epoch is the ID, and the time is the whole body.
    assert_eq!(request_id(&request), 2u64.to_le_bytes());
    assert_eq!(body[8..], admin.now.to_le_bytes());
    assert_eq!(outcome, "Done");
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    let query = "SELECT policy,evidence FROM writer_scope";
    let epochs = db.query_row(query, [], |r| Ok((r.get(0)?, r.get(1)?)));
    assert_eq!(epochs, Ok((2i64, 1i64)));
}
/// Record a stop which only this process holds, as if the control file were away.
fn stop_locally(d: &Dir, b: &mut Broker, node: u64) {
    let path = control_file(d);
    let record = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(b.stop(call(), node), Ok(Answer::Stopped));
    fs::write(&path, record).unwrap();
}
#[test]
fn a_local_stop_elsewhere_leaves_a_repeat_alone() {
    let (d, mut b) = with_active_child();
    let c = call();
    let child = [
        (Meter::Money, 0),
        (Meter::Fuel, 1),
        (Meter::WallNanoseconds, 0),
    ];
    assert_eq!(b.delegate(c, 0, 2, child.into()), Ok(Answer::Opened));
    let halt = Call { grant: 20, ..c };
    let reader = Call { grant: 21, ..c };
    b.grant(halt, permit(&[Right::Cancel])).unwrap();
    b.grant(reader, permit(&[Right::Read, Right::Cancel]))
        .unwrap();
    // It waits for room and its deadline comes before the retries.
    let waiter = Key {
        attempt: 43,
        ..key()
    };
    let request = Request {
        key: waiter,
        upper: [(Meter::Money, 4)].into(),
        deadline: 30,
        covered_by: None,
    };
    let waits = b.reserve(c, 0, request, Occupancy::default());
    assert_eq!(waits, Ok(Answer::Waits));
    for caller in [c, halt] {
        assert_eq!(b.stop(caller, 1), Ok(Answer::Stopped));
    }
    let first = b.ack_quiesced(c, stop_fact(42)).unwrap();
    // A later report changes the holds of now.
    let bill = Fact {
        attempt: Some(42),
        ..fact(BILL)
    };
    assert_ne!(b.ack_quiesced(c, bill), Ok(first));
    let mut halted = stop_fact(42);
    halted.sequence = Some(halted.sequence() + 1);
    b.ack_quiesced(halt, halted.clone()).unwrap();
    stop_locally(&d, &mut b, 2);
    let state = durable(&d);
    drop(b);
    let mut b = d.open();
    assert_eq!(pending(&b), [2]);
    let late = |c| Call { now: 40, ..c };
    assert_eq!(b.stop(late(c), 1), Ok(Answer::Stopped));
    assert_eq!(b.ack_quiesced(late(c), stop_fact(42)), Ok(first));
    // The same report from another caller changes nothing either.
    b.ack_quiesced(late(reader), stop_fact(42)).unwrap();
    // A receipt needs Read, whatever waits elsewhere.
    assert_eq!(b.stop(late(halt), 1), Err(Error::NotFound));
    let repeated = b.ack_quiesced(late(halt), halted);
    assert_eq!(repeated, Err(Error::NotFound));
    assert_eq!((durable(&d), pending(&b)), (state, vec![2]));
    // The stop that waits is still recorded without Read.
    assert_eq!(b.stop(late(halt), 2), Ok(Answer::Stopped));
    assert!(pending(&b).is_empty());
    drop(b);
    assert_delivery(&d, 2, "NoWork");
}
/// A process that made a local stop, and another that recorded it. The fence
/// stays until the supervisor confirms the stop.
fn record_local_stop(d: &Dir, mut b: Broker, node: u64) -> Broker {
    stop_locally(d, &mut b, node);
    drop(b);
    let mut b = d.open();
    assert_eq!(b.stop(call(), node), Ok(Answer::Stopped));
    assert_eq!(last(d).2, "Stopped");
    assert_eq!(pending(&b), [node]);
    drop(b);
    assert_delivery(d, node, "Pending");
    d.open()
}
#[test]
fn a_recorded_local_stop_is_not_recorded_again() {
    let (d, mut b, waiter) = with_waiter();
    let c = call();
    let halt = Call { grant: 20, ..c };
    let other = Call { grant: 21, ..c };
    for caller in [halt, other] {
        b.grant(caller, permit(&[Right::Cancel])).unwrap();
    }
    // Both callers have a receipt, and then the same stop comes in locally.
    assert_eq!(b.stop(halt, 1), Ok(Answer::Stopped));
    let mut b = record_local_stop(&d, b, 1);
    let state = durable(&d);
    let late = |c| Call { now: 40, ..c };
    assert_eq!(b.stop(late(c), 1), Ok(Answer::Stopped));
    assert_eq!(durable(&d), state);
    assert_eq!(b.stop(late(halt), 1), Err(Error::NotFound));
    // Another caller finds the node stopped. That moves nothing either.
    assert_eq!(b.stop(late(other), 1), Ok(Answer::Stopped));
    assert_eq!((durable(&d), pending(&b)), (state, vec![1]));
    // The fence holds, and the first confirmation still ends it.
    assert_eq!(b.submit(c, 5, key()), Err(Error::RecoveryOnly));
    b.ack_quiesced(halt, stop_fact(42)).unwrap();
    assert!(pending(&b).is_empty());
    let s = b.budget_state(c, 0).unwrap();
    assert_eq!(s.ops[&waiter], Answer::Waits);
    drop(b);
    assert_delivery(&d, 1, "Confirmed");
}
#[test]
fn a_repeated_report_below_a_recorded_local_stop_keeps_its_holds() {
    let (d, mut b) = with_active_child();
    let c = call();
    let halt = Call { grant: 20, ..c };
    let reader = Call { grant: 21, ..c };
    b.grant(halt, permit(&[Right::Cancel])).unwrap();
    b.grant(reader, permit(&[Right::Read, Right::Cancel]))
        .unwrap();
    let first = b.ack_quiesced(c, stop_fact(42)).unwrap();
    let bill = Fact {
        attempt: Some(42),
        ..fact(BILL)
    };
    let billed = b.ack_quiesced(c, bill).unwrap();
    assert_eq!((first.money, first.billed), (1, false));
    assert_eq!((billed.money, billed.billed), (0, true));
    // The root also needs the confirmation of the other attempt.
    let mut b = record_local_stop(&d, b, 0);
    let state = durable(&d);
    let late = |c| Call { now: 40, ..c };
    assert_eq!(b.ack_quiesced(late(c), stop_fact(42)), Ok(first));
    assert_eq!(durable(&d), state);
    // The same report from another caller shows the holds of now.
    let other = b.ack_quiesced(late(reader), stop_fact(42)).unwrap();
    assert_eq!((other.money, other.billed), (0, true));
    let repeated = b.ack_quiesced(late(halt), stop_fact(42));
    assert_eq!(repeated, Err(Error::NotFound));
    assert_eq!((durable(&d), pending(&b)), (state, vec![0]));
    b.ack_quiesced(halt, stop_fact(41)).unwrap();
    assert!(pending(&b).is_empty());
    drop(b);
    assert_delivery(&d, 0, "Confirmed");
}
#[test]
fn a_local_stop_of_a_confirmed_node_ends_with_any_repeat() {
    for report in [false, true] {
        let (d, mut b) = running();
        let halt = Call {
            grant: 20,
            ..call()
        };
        b.grant(halt, permit(&[Right::Cancel])).unwrap();
        let confirmed = stop_fact(key().attempt);
        assert_eq!(b.stop(halt, 0), Ok(Answer::Stopped));
        b.ack_quiesced(halt, confirmed.clone()).unwrap();
        let state = durable(&d);
        stop_locally(&d, &mut b, 0);
        drop(b);
        let mut b = d.open();
        assert_eq!(pending(&b), [0]);
        // The catalog already keeps this stop and its confirmation. The repeat
        // shows nothing without Read, and no fence stays behind.
        let repeated = if report {
            b.ack_quiesced(halt, confirmed).map(drop)
        } else {
            b.stop(halt, 0).map(drop)
        };
        assert_eq!(repeated, Err(Error::NotFound));
        assert!(pending(&b).is_empty());
        assert_eq!(durable(&d), state);
        b.list(call()).unwrap();
    }
}
#[test]
fn a_deadline_below_a_local_stop_is_recorded_before_the_stop() {
    for way in ["stop", "report", "repeat"] {
        let (d, mut b) = running();
        let c = call();
        let child = [
            (Meter::Money, 1),
            (Meter::Fuel, 3),
            (Meter::WallNanoseconds, 0),
        ];
        assert_eq!(b.delegate(c, 0, 1, child.into()), Ok(Answer::Opened));
        let mut reserve = |attempt, node, money, deadline| {
            let request = Request {
                key: Key { attempt, ..key() },
                upper: [(Meter::Money, money)].into(),
                deadline,
                covered_by: None,
            };
            b.reserve(c, node, request, Occupancy::default()).unwrap()
        };
        assert_eq!(reserve(42, 1, 1, 70), Answer::Admitted);
        // Below the stop one request is too late by now, and one is not.
        assert_eq!(reserve(43, 1, 1, 30), Answer::Waits);
        assert_eq!(reserve(44, 1, 1, 60), Answer::Waits);
        // This one is elsewhere, so the stop is none of its business.
        assert_eq!(reserve(45, 0, 4, 30), Answer::Waits);
        if way == "repeat" {
            b.ack_quiesced(c, stop_fact(42)).unwrap();
        }
        stop_locally(&d, &mut b, 1);
        drop(b);
        let mut b = d.open();
        let late = Call { now: 40, ..c };
        if way == "stop" {
            assert_eq!(b.stop(late, 1), Ok(Answer::Stopped));
        } else {
            b.ack_quiesced(late, stop_fact(42)).unwrap();
        }
        assert_eq!(op_status(&d, 43), "DeadlinePassed", "{way}");
        assert_eq!(op_status(&d, 44), "Stopped", "{way}");
        // A first report is a request of today and moves the time itself.
        if way != "report" {
            assert_eq!(op_status(&d, 45), "Waits", "{way}");
        }
        // Only the running and the cancelled attempt need a confirmation.
        assert_eq!(pending(&b), [1], "{way}");
        for attempt in [42, 44] {
            b.ack_quiesced(c, stop_fact(attempt)).unwrap();
        }
        assert!(pending(&b).is_empty(), "{way}");
        drop(b);
        assert_delivery(&d, 1, "Confirmed");
    }
}
/// The state of one operation as the catalog keeps it.
fn op_status(d: &Dir, attempt: u32) -> String {
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    let query = "SELECT status FROM ledger_op WHERE attempt=?";
    db.query_row(query, [attempt], |r| r.get(0)).unwrap()
}
#[test]
fn a_report_for_an_unknown_attempt_takes_a_position() {
    for local in [false, true] {
        let (d, mut b) = running();
        if local {
            stop_locally(&d, &mut b, 0);
            drop(b);
            b = d.open();
        }
        // The second number is larger than any attempt can be.
        for attempt in [99, u64::from(u32::MAX) + 1] {
            let unknown = Fact {
                attempt: Some(attempt),
                ..stop_fact(41)
            };
            let (count, state) = (entries(&d).len(), durable(&d));
            let refused = b.ack_quiesced(call(), unknown);
            assert_eq!(refused, Err(Error::NotFound), "{local} {attempt}");
            assert_eq!(entries(&d).len(), count + 1, "{local} {attempt}");
            let kept = last(&d);
            assert_eq!((kept.2.as_str(), kept.3), ("Aborted.NotFound", state));
        }
        // The local stop has nothing to do with it and stays.
        assert_eq!(pending(&b), if local { vec![0] } else { vec![] });
    }
}
#[test]
fn a_publication_for_an_unknown_attempt_takes_a_position() {
    let (d, mut b) = running();
    let unknown = Key {
        attempt: 99,
        ..key()
    };
    let (count, state) = (entries(&d).len(), durable(&d));
    let refused = b.publish(call(), 5, unknown, RequestId::from_raw(42), b"x");
    assert_eq!(refused, Err(Error::NotFound));
    assert_eq!(entries(&d).len(), count + 1);
    let kept = last(&d);
    assert_eq!((kept.2.as_str(), kept.3), ("Aborted.NotFound", state));
}

const NEW: Error = Error::CatalogFull(Purpose::New);
const READ: Error = Error::CatalogFull(Purpose::Read);
const CLOSE: Error = Error::CatalogFull(Purpose::Closing);
/// The least space for closing work.
const SPACE: u64 = Config::LEAST_CLOSING_SPACE;
/// The catalog file and the part of it in use, both in bytes.
fn catalog_size(d: &Dir) -> (u64, u64) {
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    let read = |name: &str| {
        let query = format!("PRAGMA {name}");
        db.query_row(&query, [], |r| r.get::<_, i64>(0)).unwrap() as u64
    };
    let (file, page) = (read("page_count"), read("page_size"));
    (file * page, (file - read("freelist_count")) * page)
}
/// All that a refusal before the reservation must leave alone: the control
/// record, the chain and the staged and published bytes.
fn at_rest(d: &Dir) -> (Vec<u8>, usize, Vec<PathBuf>) {
    let mut files = vec![];
    let mut folders = vec![d.0.join("catalog/domains")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => folders.push(path),
                false => files.push(path),
            }
        }
    }
    files.sort();
    (fs::read(control_file(d)).unwrap(), entries(d).len(), files)
}
fn operation(entry: &Entry) -> String {
    let length = u64::from_le_bytes(entry.0[..8].try_into().unwrap()) as usize;
    String::from_utf8(entry.0[8..8 + length].to_vec()).unwrap()
}
fn sealed(n: u128, bytes: &[u8]) -> mf_types::segment::SealRequest<'_> {
    mf_types::segment::SealRequest {
        request: RequestId::from_raw(n),
        bytes,
        expected: ObjectType::AIR_SEGMENT.id_of(bytes),
    }
}
/// A scope with one of everything that can be open.
struct Busy {
    d: Dir,
    waiting: Review,
    cell: Cell,
    handle: mf_types::segment::SegmentHandle,
}
fn busy() -> Busy {
    use mf_types::segment::SegmentStore;
    let c = call();
    let (d, mut b) = with_child();
    b.submit(c, 5, key()).unwrap();
    b.grant(Call { grant: 8, ..c }, permit(&[Right::Read]))
        .unwrap();
    b.grant(Call { grant: 10, ..c }, permit(&[Right::PolicyAdmin]))
        .unwrap();
    let first = b.review(c, &proposal(1, Cell::default(), 42)).unwrap();
    let accepted = b.decide(c, RequestId::from_raw(1), &first, Action::Accept);
    let cell = accepted.unwrap().cells[&1];
    b.pin_campaign(c, 11, 1, cell).unwrap();
    b.start_under(c, 11, 21).unwrap();
    let waiting = b.review(c, &proposal(2, cell, 43)).unwrap();
    let handle = b.segments(c).seal(sealed(48, b"ab")).unwrap();
    Busy {
        d,
        waiting,
        cell,
        handle,
    }
}
type Try<'a> = (&'a str, Box<dyn Fn(&mut Broker) -> Result<()> + 'a>);
fn ordinary(busy: &Busy) -> Vec<Try<'_>> {
    let c = call();
    fn way<'a>(name: &'a str, run: impl Fn(&mut Broker) -> Result<()> + 'a) -> Try<'a> {
        (name, Box::new(run))
    }
    let mut all = vec![
        way("grant", move |b| {
            b.grant(Call { grant: 9, ..c }, permit(&[Right::Read]))
        }),
        way("review", move |b| {
            b.review(c, &proposal(3, busy.cell, 77)).map(drop)
        }),
        way("decide", move |b| {
            b.decide(c, RequestId::from_raw(2), &busy.waiting, Action::Accept)
                .map(drop)
        }),
        way("expire reviews", |b| b.expire_reviews(5)),
        way("pin campaign", move |b| {
            b.pin_campaign(c, 12, 1, busy.cell).map(drop)
        }),
        way("start work", move |b| b.start_under(c, 11, 22).map(drop)),
        way("fund", move |b| b.fund(c, budget(10))),
        way("delegate", move |b| {
            b.delegate(c, 0, 2, [(Meter::Fuel, 1)].into()).map(drop)
        }),
        way("reserve", move |b| {
            let request = Request {
                key: Key {
                    attempt: 43,
                    ..key()
                },
                upper: [(Meter::Money, 1)].into(),
                deadline: 70,
                covered_by: None,
            };
            b.reserve(c, 1, request, Occupancy::default()).map(drop)
        }),
        way("submit", move |b| b.submit(c, 6, key())),
        way("publish", move |b| {
            b.publish(c, 5, key(), RequestId::from_raw(3), b"new")
                .map(drop)
        }),
        way("list", move |b| b.list(c).map(drop)),
        way("cell", move |b| b.cell(c, 1).map(drop)),
        way("read", move |b| {
            b.read(c, busy.cell.object.unwrap(), 0..1).map(drop)
        }),
        way("campaign", move |b| b.campaign(c, 11).map(drop)),
        way("running pin", move |b| b.running_pin(c, 21).map(drop)),
        way("budget", move |b| b.budget_state(c, 0).map(drop)),
        way("holds", move |b| b.resolve(c, key()).map(drop)),
    ];
    for right in (1..=9).filter_map(|n| Right::try_from(n).ok()) {
        all.push(way(right.as_str_name(), move |b| b.authorize(c, right)));
    }
    all
}
/// The refusal of one of these requests by a full catalog.
fn full(name: &str) -> Error {
    match name {
        "list" | "cell" | "read" | "campaign" | "running pin" | "budget" | "holds" => READ,
        name if name.starts_with("RIGHT_") => READ,
        _ => NEW,
    }
}
fn cancel_only(revision: u64, expires: u64) -> Permit {
    let mut permit = permit(&[Right::Cancel]);
    (permit.policy.revision, permit.expires) = (revision, expires);
    permit
}
/// Close everything that [`busy`] opened and take back every right. No step
/// needs a read of a budget or of the holds: each report gives back its own.
fn close_all(busy: &Busy, ordinary: u64, closing: u64) -> Vec<String> {
    use mf_types::segment::SegmentStore;
    let (d, c) = (&busy.d, call());
    let before = entries(d).len();
    let mut b = d.limited(ordinary, closing);
    assert_eq!(b.settle(c, key(), packet(1, 2)), Ok(Answer::Posted));
    // One stop which only this process holds, and one with its record.
    stop_locally(d, &mut b, 1);
    drop(b);
    let mut b = d.limited(ordinary, closing);
    assert_eq!(b.stop(c, 1), Ok(Answer::Stopped));
    assert_eq!(b.stop(c, 0), Ok(Answer::Stopped));
    b.ack_quiesced(c, stop_fact(41)).unwrap();
    b.ack_quiesced(c, fact(GONE)).unwrap();
    b.ack_quiesced(c, fact(QUIET)).unwrap();
    let held = b.ack_quiesced(c, fact(BILL)).unwrap();
    assert_eq!(held.occupancy, Occupancy::default());
    assert!(b.recovery_stops().next().is_none());
    assert_eq!(b.close_budget(c, 1, true), Ok(Answer::Closed));
    assert_eq!(b.close_budget(c, 0, true), Ok(Answer::Closed));
    b.invalidate(c, 11).unwrap();
    b.revoke(8).unwrap();
    b.segments(c).release(busy.handle).unwrap();
    // Also after a restart. The new policy ends every grant, and then somebody
    // still gets the right to stop.
    let mut b = d.limited(ordinary, closing);
    b.advance_evidence(c, 2).unwrap();
    b.advance_policy(Call { grant: 10, ..c }, 2).unwrap();
    assert_eq!(b.stop(c, 0), Err(Error::NotFound));
    let last = Call { grant: 12, ..c };
    b.grant(last, cancel_only(2, 100)).unwrap();
    assert_eq!(b.stop(last, 0), Ok(Answer::Stopped));
    let all = entries(d);
    let mut names: Vec<_> = all[before..].iter().map(operation).collect();
    names.sort();
    names.dedup();
    names
}
const CLOSING: [&str; 11] = [
    "advance evidence",
    "advance policy",
    "close",
    "fact",
    "grant",
    "invalidate campaign",
    "record stop",
    "release",
    "revoke",
    "settle",
    "stop",
];
#[test]
fn a_full_catalog_refuses_new_work_and_closes_all_open_work() {
    use mf_types::segment::{SegmentError, SegmentStore};
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let used = catalog_size(d).1;
    let kept = at_rest(d);
    let mut b = d.limited(used, SPACE);
    let position = b.position();
    for (name, run) in ordinary(&busy) {
        assert_eq!(run(&mut b), Err(full(name)), "{name}");
        assert_eq!(at_rest(d), kept, "{name}");
        assert_eq!(b.position(), position, "{name}");
    }
    let mut s = b.segments(c);
    let refused = |why: Error| SegmentError::Unavailable(why.to_string());
    assert_eq!(s.seal(sealed(49, b"new")), Err(refused(NEW)));
    assert_eq!(s.seal(sealed(48, b"ab")), Err(refused(NEW)));
    assert_eq!(s.read(&busy.handle), Err(refused(READ)));
    assert_eq!(at_rest(d), kept);
    drop(s);

    assert_eq!(close_all(&busy, used, SPACE), CLOSING);
    // The scope never waits for recovery, and more room lets new work in.
    let mut b = d.open();
    let reader = Call { grant: 13, ..c };
    let mut read = permit(&[Right::Read]);
    read.policy.revision = 2;
    b.grant(reader, read).unwrap();
    assert_eq!(b.cell(reader, 1), Ok(busy.cell));
}
#[test]
fn each_refusal_says_what_happened_and_what_to_do() {
    let texts = [NEW, READ, CLOSE].map(|e| e.to_string());
    for text in &texts {
        assert!(
            text.contains("open the store again with a larger catalog limit")
                || text.contains("Open the store again with a larger catalog limit")
        );
    }
    let [new, read, close] = texts;
    assert!(new.contains("no room for new work") && new.contains("had no effect"));
    assert!(read.contains("adds a line to the log") && read.contains("nothing was given out"));
    // Only this one means the whole limit. It promises no room for closing work.
    assert!(close.contains("used its whole limit") && close.contains("send it again"));
    assert!(!close.contains("is kept for") && !close.contains("new work"));
}
/// Whoever holds no right leaves the closing space alone, also with a thousand
/// requests, and so does a caller who only looks.
#[test]
fn only_a_right_can_use_the_closing_space() {
    use mf_types::segment::{SegmentError, SegmentStore};
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let used = catalog_size(d).1;
    let kept = at_rest(d);
    // One grant does not exist, one has ended, and one holds other rights.
    let strangers = [
        Call { grant: 99, ..c },
        Call { now: 100, ..c },
        Call { grant: 8, ..c },
        Call {
            actor: Actor {
                session: 9,
                ..c.actor
            },
            ..c
        },
    ];
    for x in strangers {
        let mut b = d.limited(used, SPACE);
        for _ in 0..3 {
            let answers = [
                b.stop(x, 0).map(drop),
                b.ack_quiesced(x, stop_fact(41)).map(drop),
                b.ack_quiesced(x, fact(GONE)).map(drop),
                b.settle(x, key(), packet(1, 2)).map(drop),
                b.close_budget(x, 1, true).map(drop),
                b.close_budget(x, 1, false).map(drop),
                b.invalidate(x, 11),
                b.advance_evidence(x, 2),
                b.advance_policy(x, 2),
                b.authorize(x, Right::Cancel),
                b.budget_state(x, 0).map(drop),
                b.resolve(x, key()).map(drop),
            ];
            for (n, answer) in answers.into_iter().enumerate() {
                // The last three are refused before anybody looks at the right.
                let expected = if n < 9 { Error::NotFound } else { READ };
                assert_eq!(answer, Err(expected), "{n}");
            }
        }
        let mut s = b.segments(x);
        for _ in 0..3 {
            assert_eq!(s.release(busy.handle), Err(SegmentError::UnknownHandle));
        }
        assert_eq!(at_rest(d), kept);
    }
    // The owner of a right cannot release what is not there either.
    let mut s = d.limited(used, SPACE).segments(c);
    let unknown = mf_types::segment::SegmentHandle::new(busy.handle.id(), 7);
    assert_eq!(s.release(unknown), Err(SegmentError::UnknownHandle));
    assert_eq!(at_rest(d), kept);
    drop(s);
    let mut b = d.limited(used, SPACE);
    for _ in 0..300 {
        assert_eq!(b.budget_state(c, 0).map(drop), Err(READ));
    }
    assert_eq!(at_rest(d), kept);
    assert_eq!(b.stop(c, 0), Ok(Answer::Stopped));
    drop(b);
    // With room, a refused release still has its row.
    let rows = entries(d).len();
    let mut s = d.open().segments(strangers[0]);
    assert_eq!(s.release(busy.handle), Err(SegmentError::UnknownHandle));
    assert_eq!(entries(d).len(), rows + 1);
}
/// A stop needs a grant that still holds. At a full catalog a new one is possible
/// for the right to cancel alone.
#[test]
fn somebody_can_still_get_the_right_to_stop() {
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let used = catalog_size(d).1;
    let late = Call { now: 100, ..c };
    let mut revision = 1;
    for (n, how) in ["ended by time", "ended by a new policy"]
        .into_iter()
        .enumerate()
    {
        let n = n as u128;
        let old = match n {
            0 => late,
            _ => {
                let mut b = d.limited(used, SPACE);
                b.advance_policy(Call { grant: 10, ..c }, 2).unwrap();
                revision = 2;
                c
            }
        };
        let mut b = d.limited(used, SPACE);
        assert_eq!(b.stop(old, 1), Err(Error::NotFound), "{how}");
        let new = Call {
            grant: 30 + n,
            ..old
        };
        for rights in [
            &[Right::Cancel, Right::Read][..],
            &[Right::Read],
            &[Right::Execute],
            &[Right::Cancel, Right::PolicyAdmin],
        ] {
            let mut more = permit(rights);
            (more.policy.revision, more.expires) = (revision, 200);
            let kept = at_rest(d);
            assert_eq!(b.grant(new, more), Err(NEW), "{how}");
            assert_eq!(at_rest(d), kept);
        }
        b.grant(new, cancel_only(revision, 200)).unwrap();
        assert_eq!(operation(&last(d)), "grant");
        drop(b);
        let mut b = d.limited(used, SPACE);
        assert_eq!(b.stop(new, n as u64), Ok(Answer::Stopped), "{how}");
    }
}
#[test]
fn new_work_is_possible_again_with_more_room() {
    let busy = busy();
    let used = catalog_size(&busy.d).1;
    for (name, run) in ordinary(&busy) {
        // A retry of the refused request, in the order in which they depend on
        // each other.
        let mut b = busy.d.limited(used, SPACE);
        let refused = run(&mut b);
        drop(b);
        assert_eq!(refused, Err(full(name)), "{name}");
        let mut b = busy.d.open();
        let before = entries(&busy.d).len();
        assert_ne!(run(&mut b), Err(full(name)), "{name}");
        assert_eq!(entries(&busy.d).len(), before + 1, "{name}");
    }
}
#[test]
fn a_write_that_crosses_the_line_is_one_abort_without_an_effect() {
    let (d, b) = setup();
    drop(b);
    let other = Call { grant: 9, ..call() };
    // It stages nothing. The row of its abort takes four pages, and its effect
    // several more.
    let wide = || {
        let mut wide = permit(&[Right::Read]);
        let objects = (0..200u64).map(|n| (ObjectType::BLOB.id_of(&n.to_le_bytes()), 0..1));
        wide.objects = Some(objects.collect());
        wide
    };
    let line = catalog_size(&d).1 + 8 * 4096;
    let (_, chain, files) = at_rest(&d);
    let state = last(&d).3;
    let mut b = d.limited(line, SPACE);
    let at = b.position().unwrap().sequence;
    assert_eq!(b.grant(other, wide()), Err(NEW));
    assert_eq!(b.position().unwrap().sequence, at + 1);
    let kept = last(&d);
    assert_eq!((kept.2.as_str(), kept.3), ("Aborted.CatalogFull", state));
    let (_, now, after) = at_rest(&d);
    assert_eq!((now, after), (chain + 1, files));
    assert!(catalog_size(&d).1 <= line);
    let refused = Ok(Err(Refusal::Broker(NEW)));
    assert_eq!(b.recorded::<()>(at + 1), refused);
    // The scope is not held, also not after a restart.
    drop(b);
    let mut b = d.open();
    assert_eq!(b.recorded::<()>(at + 1), refused);
    // The same request ID succeeds with more room.
    b.grant(other, wide()).unwrap();
    assert_eq!(last(&d).2, "Done");
}
/// Another scope with the same content and the same identity.
fn copy(d: &Dir) -> Dir {
    fn below(from: &std::path::Path, to: &std::path::Path) {
        for entry in fs::read_dir(from).unwrap() {
            let from = entry.unwrap().path();
            let to = to.join(from.file_name().unwrap());
            if from.is_dir() {
                fs::create_dir_all(&to).unwrap();
                below(&from, &to);
            } else {
                fs::copy(from, to).unwrap();
            }
        }
    }
    let mut other = Dir::new();
    other.1 = d.1;
    below(&d.0, &other.0);
    other
}
/// Every request that stages bytes, at many levels of a catalog. It is measured
/// with room, and then sent with less and less room below the line. Either it
/// succeeds or it changes nothing. It never stages bytes and then crosses.
#[test]
fn a_request_that_may_not_fit_stages_nothing() {
    use mf_types::segment::SegmentStore;
    let (d, mut b) = running();
    let (c, k) = (call(), key());
    b.submit(c, 5, k).unwrap();
    b.ack_quiesced(c, capture(b"result")).unwrap();
    b.ack_quiesced(c, fact(BILL)).unwrap();
    drop(b);
    let send = |way: &str, mut b: Broker| -> std::result::Result<(), String> {
        let text = |e: Error| e.to_string();
        let mut wide = proposal(1000, Cell::default(), 42);
        match way {
            "review" => b.review(c, &wide).map(drop).map_err(text),
            "wide review" => {
                wide.cells = (0..60)
                    .map(|cell| (cell, (Cell::default(), vec![cell as u8])))
                    .collect();
                b.review(c, &wide).map(drop).map_err(text)
            }
            "publish" => {
                let request = RequestId::from_raw(1000);
                let done = b.publish(c, 5, k, request, b"result");
                done.map(drop).map_err(text)
            }
            _ => match b.segments(c).seal(sealed(1000, b"segment")) {
                Err(mf_types::segment::SegmentError::Unavailable(why)) => Err(why),
                done => {
                    done.unwrap();
                    Ok(())
                }
            },
        }
    };
    let (mut accepted, mut refused) = (0, 0);
    for level in 0..16u64 {
        for way in ["review", "wide review", "publish", "seal"] {
            let used = catalog_size(&d).1;
            let measured = copy(&d);
            send(way, measured.open()).unwrap();
            let growth = catalog_size(&measured).1 - used;
            // Less than it needs, far more, and at some levels all between.
            let rooms = [growth.max(1) - 1, 1 << 23, growth, growth + 4096, 1 << 18];
            for &room in &rooms[..if level % 4 == 0 { 5 } else { 2 }] {
                let d = copy(&d);
                let kept = at_rest(&d);
                match send(way, d.limited(used + room.max(1), SPACE)) {
                    Ok(()) => {
                        assert!(room >= growth, "{level} {way}: {room} < {growth}");
                        assert!(catalog_size(&d).1 <= used + room.max(1));
                        accepted += 1;
                    }
                    Err(why) => {
                        let words = "This request may need up to ";
                        assert!(why.contains(words), "{level} {way}: {why}");
                        assert_eq!(at_rest(&d), kept, "{level} {way}: {room} of {growth}");
                        refused += 1;
                        // Nothing stands in the way of the same request.
                        if room == growth {
                            send(way, d.open()).unwrap();
                        }
                    }
                }
            }
        }
        let mut b = d.open();
        for n in 0..1 + level % 5 {
            b.review(c, &proposal(level * 10 + n, Cell::default(), level as u8))
                .unwrap();
        }
    }
    assert!(accepted > 60 && refused > 60, "{accepted} {refused}");
}
#[test]
fn a_thousand_refusals_leave_the_closing_space_alone() {
    let busy = busy();
    let (d, c) = (&busy.d, call());
    // Two pages of room, so that some requests still succeed and one crosses.
    let line = catalog_size(d).1 + 8192;
    let b = d.limited(line, SPACE);
    let mut refused = 0;
    let mut rows = 0;
    while refused < 1000 {
        let before = b.position();
        match b.cell(c, 1) {
            Ok(_) => assert_eq!(refused, rows),
            Err(e) => {
                assert_eq!(e, READ);
                refused += 1;
                rows += usize::from(b.position() != before);
            }
        }
    }
    // Only a refusal below the line has a row.
    assert!(rows < 100, "{rows}");
    assert!(catalog_size(d).1 <= line);
    drop(b);
    assert_eq!(close_all(&busy, line, SPACE), CLOSING);
    assert!(catalog_size(d).0 <= line + SPACE);
}
#[test]
fn a_long_request_cannot_use_up_the_closing_space() {
    let (d, _) = running();
    let line = catalog_size(&d).1 + 8192;
    let kept = at_rest(&d);
    // The row of its refusal alone would take many pages.
    let mut long = permit(&[Right::Read]);
    let objects = (0..4000u64).map(|n| (ObjectType::BLOB.id_of(&n.to_le_bytes()), 0..1));
    long.objects = Some(objects.collect());
    let mut b = d.limited(line, SPACE);
    let other = Call { grant: 9, ..call() };
    assert_eq!(b.grant(other, long), Err(NEW));
    assert_eq!(at_rest(&d), kept);
    // A short request still fits.
    b.grant(other, permit(&[Right::Read])).unwrap();
    assert!(catalog_size(&d).1 <= line);
}
/// Closing rows until the whole limit is used, which ends with the file.
fn use_up(d: &Dir, b: &mut Broker) {
    let (file, _) = catalog_size(d);
    // Long closing rows first, then short ones.
    let mut grant = 5_000;
    loop {
        let mut long = cancel_only(1, 100);
        long.policy
            .factors
            .insert(Factor::Imports, Constraint::Inapplicable("x".repeat(400)));
        match b.grant(Call { grant, ..call() }, long) {
            Ok(()) => (),
            refused => {
                assert_eq!(refused, Err(CLOSE));
                break;
            }
        }
        grant += 1;
        assert!(grant < 6_000, "the limit does not hold");
    }
    for n in 0..3_000 {
        let kept = at_rest(d);
        match b.revoke(1_000 + n) {
            Err(Error::NotFound) => (),
            refused => {
                assert_eq!(refused, Err(CLOSE));
                assert_eq!(at_rest(d), kept);
                assert_eq!(catalog_size(d).0, file);
                return;
            }
        }
    }
    panic!("the closing space never ended");
}
#[test]
fn closing_work_is_refused_cleanly_when_the_whole_limit_is_reached() {
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let (file, used) = catalog_size(d);
    let mut b = d.limited(file - SPACE, SPACE);
    use_up(d, &mut b);
    let kept = at_rest(d);
    // None of them changes anything, and each says so.
    assert_eq!(b.ack_quiesced(c, fact(BILL)), Err(CLOSE));
    assert_eq!(b.revoke(8), Err(CLOSE));
    assert_eq!(b.settle(c, key(), packet(1, 2)), Err(CLOSE));
    assert_eq!(b.close_budget(c, 1, true), Err(CLOSE));
    assert_eq!(b.invalidate(c, 11), Err(CLOSE));
    assert_eq!(b.advance_evidence(c, 2), Err(CLOSE));
    let admin = Call { grant: 10, ..c };
    assert_eq!(b.advance_policy(admin, 2), Err(CLOSE));
    let new = Call { grant: 12, ..c };
    assert_eq!(b.grant(new, cancel_only(1, 100)), Err(CLOSE));
    {
        use mf_types::segment::{SegmentError, SegmentStore};
        let mut s = b.segments(c);
        let why = SegmentError::Unavailable(CLOSE.to_string());
        assert_eq!(s.release(busy.handle), Err(why));
    }
    assert_eq!(at_rest(d), kept);
    // The owner gives the file more room, and everything closes.
    assert_eq!(close_all(&busy, used, file + SPACE), CLOSING);
}
/// The answer is no, and still nothing of this process runs on.
#[test]
fn a_stop_without_room_holds_in_the_running_program() {
    for reported in [false, true] {
        let busy = busy();
        let (d, c) = (&busy.d, call());
        let file = catalog_size(d).0;
        let mut b = d.limited(file - SPACE, SPACE);
        use_up(d, &mut b);
        let kept = at_rest(d);
        // The right and the node come first.
        let stranger = Call { grant: 8, ..c };
        assert_eq!(b.stop(stranger, 1), Err(Error::NotFound));
        assert_eq!(b.stop(c, 77), Err(CLOSE));
        let foreign = b.ack_quiesced(stranger, stop_fact(41));
        assert_eq!(foreign, Err(Error::NotFound));
        assert_eq!(b.ack_quiesced(c, stop_fact(99)), Err(CLOSE));
        assert_eq!(fences(&b), (vec![], vec![]));
        assert_eq!(b.cell(c, 1), Err(READ));
        let stop = |b: &mut Broker| match reported {
            true => told(b.ack_quiesced(c, stop_fact(41))),
            false => told(b.stop(c, 1)),
        };
        assert_eq!(stop(&mut b), Err(CLOSE));
        // The stop of an attempt never names its node.
        let waits = match reported {
            true => (vec![], vec![(41, 3)]),
            false => (vec![1], vec![]),
        };
        assert_eq!(fences(&b), waits);
        // Nothing new begins in this process, whichever handle it uses.
        assert_eq!(b.submit(c, 6, key()), Err(Error::RecoveryOnly));
        assert_eq!(d.open().cell(c, 1), Err(Error::RecoveryOnly));
        // A repeat stays the same answer, and so does a caller without a right.
        assert_eq!(stop(&mut b), Err(CLOSE));
        assert_eq!(b.stop(stranger, 1), Err(Error::NotFound));
        assert_eq!(fences(&b), waits);
        assert_eq!(at_rest(d), kept);
        drop(b);
        // With more room the same request is written and the fence ends.
        let mut b = d.open();
        assert_eq!(fences(&b), waits);
        stop(&mut b).unwrap();
        assert_eq!(fences(&b), (vec![], vec![]));
        assert_eq!(b.cell(c, 1), Ok(busy.cell));
    }
}
/// A stop that the catalog keeps already needs no fence of the process.
#[test]
fn a_repeated_stop_without_room_adds_no_second_fence() {
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let mut b = d.open();
    b.ack_quiesced(c, stop_fact(41)).unwrap();
    b.stop(c, 1).unwrap();
    assert_eq!(pending(&b), []);
    drop(b);
    let file = catalog_size(d).0;
    let mut b = d.limited(file - SPACE, SPACE);
    use_up(d, &mut b);
    assert_eq!(b.stop(c, 1), Err(CLOSE));
    assert_eq!(b.ack_quiesced(c, stop_fact(41)), Err(CLOSE));
    assert_eq!(pending(&b), []);
    assert_eq!(b.cell(c, 1), Err(READ));
}
/// The least closing space holds a stop, at any level of a page.
#[test]
fn the_least_closing_space_holds_a_stop() {
    let (filled, _) = with_child();
    let c = call();
    for level in 0..60 {
        let d = copy(&filled);
        let used = catalog_size(&d).1;
        let mut b = d.limited(used, SPACE);
        assert_eq!(b.stop(c, 1), Ok(Answer::Stopped), "{level}");
        assert!(catalog_size(&d).1 <= used + SPACE);
        // The next level has one row more, for an empty cell also leaves one.
        assert_eq!(filled.open().cell(c, level).map(drop), Ok(()));
    }
}
#[test]
fn a_report_that_would_grow_the_file_past_its_limit_is_one_abort() {
    let (d, _) = running();
    let c = call();
    // The file may not grow by a page. Sooner or later the row of an abort
    // still fits and the report does not.
    for n in 1..400 {
        let report = || Fact {
            sequence: Some(n),
            ..fact(GONE)
        };
        let (file, _) = catalog_size(&d);
        let (control, rows, _) = at_rest(&d);
        let refused = d.limited(file - SPACE, SPACE).ack_quiesced(c, report());
        assert_eq!(catalog_size(&d).0, file, "{n}");
        let (after, now, _) = at_rest(&d);
        if refused.is_ok() {
            continue;
        }
        assert_eq!(refused, Err(CLOSE), "{n}");
        if now == rows {
            assert_eq!(after, control);
        }
        // The scope is not held, and the same report enters with more room.
        d.open().ack_quiesced(c, report()).unwrap();
        if now > rows {
            assert_eq!(now, rows + 1);
            assert_eq!(entries(&d)[rows].2, "Aborted.CatalogFull");
            // It reads back as what it was, a closing request.
            let kept = d.open().recorded::<Holds>(rows as i64);
            assert_eq!(kept, Ok(Err(Refusal::Broker(CLOSE))));
            return;
        }
    }
    panic!("the limit never met a report");
}
#[test]
fn an_old_catalog_above_its_limit_still_closes_work() {
    let d = first_version();
    let c = call();
    let old = catalog_size(&d).0;
    // The steps to the present version may make the file grow past its limit. A
    // catalog that does not open could stop nothing.
    let mut b = d.limited(old - SPACE, SPACE);
    let (file, used) = catalog_size(&d);
    assert!(file > old && used > old - SPACE, "{old} {file}");
    drop(b);
    // Nothing else does so: not a second opening, no read, no closing write and
    // no larger space.
    for (ordinary, closing) in [(1, SPACE), (old - SPACE, SPACE), (1, old - 1)] {
        b = d.limited(ordinary, closing);
        assert_eq!(catalog_size(&d).0, file);
        let kept = at_rest(&d);
        assert_eq!(b.cell(c, 1), Err(READ));
        assert_eq!(b.list(c), Err(READ));
        assert_eq!(b.review(c, &proposal(9, Cell::default(), 1)), Err(NEW));
        assert_eq!(at_rest(&d), kept);
        assert_eq!(b.revoke(1), Err(Error::NotFound), "{ordinary}");
        assert_eq!(catalog_size(&d).0, file);
        drop(b);
    }
    // Its free pages still take closing rows, until they are gone.
    let mut b = d.limited(1, SPACE);
    use_up(&d, &mut b);
    assert_eq!(catalog_size(&d).0, file);
    drop(b);
    assert_eq!(d.open().resolve(c, key()).unwrap().money, 8);
}
/// The limit belongs to each handle. One with a smaller limit never lets the
/// file grow, whatever another handle did.
#[test]
fn a_smaller_handle_never_grows_what_a_larger_one_grew() {
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let file = catalog_size(d).0;
    let mut small = d.limited(file - SPACE, SPACE);
    let mut large = d.limited(file, 1 << 24);
    let mut n = 0;
    while catalog_size(d).0 == file {
        // The second handle of a process only stops.
        assert_eq!(large.stop(c, 77), Ok(Answer::Refused));
        n += 1;
        assert!(n < 3_000);
    }
    let (file, _) = catalog_size(d);
    let kept = at_rest(d);
    assert_eq!(small.review(c, &proposal(9, Cell::default(), 1)), Err(NEW));
    assert_eq!(small.cell(c, 1), Err(READ));
    assert_eq!(at_rest(d), kept);
    // It closes work in the free part of the grown file, and stops there.
    use_up(d, &mut small);
    assert_eq!(catalog_size(d).0, file);
    // The larger one goes on.
    assert_eq!(large.stop(c, 1), Ok(Answer::Stopped));
}
#[test]
fn a_scope_is_created_only_with_room_for_it() {
    let d = Dir::new();
    let create = |limit| d.connect_with(true, d.scope(), d.local(), limit + SPACE, SPACE);
    assert_eq!(create(4096).err(), Some(NEW));
    assert_eq!(fs::read_dir(d.0.join("control")).unwrap().count(), 0);
    let mut limit = 4096;
    while let Err(e) = create(limit) {
        assert_eq!(e, NEW, "{limit}");
        assert_eq!(fs::read_dir(d.0.join("control")).unwrap().count(), 0);
        limit += 4096;
    }
    assert!(catalog_size(&d).0 <= limit + SPACE);
    // An interrupted creation left its tables and no scope.
    let d = Dir::new();
    let create = |limit| d.connect_with(true, d.scope(), d.local(), limit + SPACE, SPACE);
    drop(create(1 << 30).unwrap());
    let own = control_file(&d);
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    db.execute_batch("DELETE FROM chain; DELETE FROM writer_scope;")
        .unwrap();
    drop(db);
    fs::remove_file(own).unwrap();
    let used = catalog_size(&d).1;
    assert_eq!(create(used).err(), Some(NEW));
    assert_eq!(fs::read_dir(d.0.join("control")).unwrap().count(), 0);
    create(used + 1).unwrap();
}
#[test]
fn two_writers_at_the_last_free_page_keep_the_limit() {
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let line = catalog_size(d).1 + 8192;
    let first = d.limited(line, SPACE);
    // The second handle only stops, and it has its own connection.
    let mut second = d.limited(line, SPACE);
    let start = std::sync::Barrier::new(2);
    let full = std::thread::scope(|threads| {
        let reads = threads.spawn(|| {
            start.wait();
            let answers = (0..60).map(|_| first.cell(c, 1)).collect::<Vec<_>>();
            (answers, first)
        });
        start.wait();
        for node in [1, 0] {
            assert_eq!(second.stop(c, node), Ok(Answer::Stopped));
        }
        let (answers, first) = reads.join().unwrap();
        for answer in &answers {
            assert!(matches!(answer, Ok(_) | Err(READ)), "{answer:?}");
        }
        (0..200).any(|_| first.cell(c, 1) == Err(READ))
    });
    assert!(full);
    assert!(catalog_size(d).0 <= line + SPACE);
    drop(second);
    // Every position is settled, and both stops are there.
    let b = d.open();
    assert_eq!(b.cell(c, 1), Ok(busy.cell));
    assert_eq!(pending(&b), [0]);
}
#[test]
fn bytes_read_before_are_not_given_out_by_a_full_catalog() {
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let object = busy.cell.object.unwrap();
    let mut b = d.limited(catalog_size(d).1 + 8192, SPACE);
    let mut answers = (0..1000).map(|_| b.read(c, object, 0..1));
    assert_eq!(answers.next(), Some(Ok(vec![42])));
    assert!(answers.any(|answer| answer == Err(READ)));
    drop(answers);
    let kept = at_rest(d);
    assert_eq!(b.read(c, object, 0..1), Err(READ));
    assert_eq!(at_rest(d), kept);
    let names: Vec<_> = entries(d).iter().map(operation).collect();
    assert!(names.contains(&"cache".into()));
}
/// The state after a request, however it got there: every row of every table, and
/// the answers to the next requests.
fn dump(d: &Dir) -> Vec<String> {
    let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
    let mut names = db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")
        .unwrap();
    let names = names.query_map([], |r| r.get::<_, String>(0)).unwrap();
    let mut all = vec![];
    for name in names.map(|name| name.unwrap()) {
        let mut rows = db.prepare(&format!("SELECT * FROM {name}")).unwrap();
        let columns = rows.column_count();
        let mut rows = rows.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let row: Vec<rusqlite::types::Value> =
                (0..columns).map(|i| row.get(i).unwrap()).collect();
            all.push(format!("{name} {row:?}"));
        }
    }
    all.sort();
    all
}
type Close = fn(&mut Broker, Call) -> Result<String>;
fn told<T: std::fmt::Debug>(answer: Result<T>) -> Result<String> {
    answer.map(|answer| format!("{answer:?}"))
}
/// Work of the node which nobody asks to stop. One more request waits there.
fn beside(attempt: u32) -> Request {
    Request {
        key: Key {
            attempt,
            lease: 900 + u64::from(attempt),
            ..key()
        },
        upper: [(Meter::Money, 1)].into(),
        deadline: 90,
        covered_by: None,
    }
}
/// A scope with everything open, whose catalog has used its whole limit.
fn all_used() -> (Busy, u64) {
    all_used_after(|b| {
        let mut reserve = |attempt| b.reserve(call(), 0, beside(attempt), Occupancy::default());
        assert_eq!(reserve(43), Ok(Answer::Admitted));
        assert_eq!(reserve(44), Ok(Answer::Waits));
    })
}
fn all_used_after(work: impl Fn(&mut Broker)) -> (Busy, u64) {
    let busy = busy();
    work(&mut busy.d.open());
    let ordinary = catalog_size(&busy.d).0 - SPACE;
    use_up(&busy.d, &mut busy.d.limited(ordinary, SPACE));
    (busy, ordinary)
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    /// The same grant sends the same requests again.
    Again,
    /// The grants ended in between, and a new one sends them.
    Ended,
    /// Another process sends them.
    Restarted,
}
/// Send these requests with room. `right` is what a new grant needs for them.
fn with_room(d: &Dir, way: Way, rights: &[Right], closes: &[Close]) -> Vec<String> {
    let mut seen = vec![];
    let mut b = d.open();
    let mut c = call();
    if way == Way::Ended {
        c.now = 100;
        let ended = closes[0](&mut b, c);
        c.grant = 20;
        let mut new = permit(rights);
        new.expires = 200;
        seen.push(format!("{ended:?} {:?}", b.grant(c, new)));
    }
    for close in closes {
        seen.push(format!("{:?}", close(&mut b, c)));
    }
    seen.push(format!("fences {:?}", fences(&b)));
    // What goes on afterwards, for a grant with every right.
    if way == Way::Ended {
        c.grant = 21;
        let mut new = permit(&[Right::Read, Right::Execute]);
        new.expires = 200;
        seen.push(format!("{:?}", b.grant(c, new)));
    }
    seen.push(format!("{:?}", b.submit(c, 6, beside(43).key)));
    for (attempt, node) in [(45, 0), (46, 1)] {
        let next = b.reserve(c, node, beside(attempt), Occupancy::default());
        seen.push(format!("{next:?}"));
    }
    seen.extend(dump(d));
    seen.push(format!("{:?}", b.cell(c, 1)));
    seen
}
/// The whole limit is used, so each of these requests is refused.
fn meet_the_limit(d: &Dir, ordinary: u64, closes: &[Close]) {
    let mut b = d.limited(ordinary, SPACE);
    for close in closes {
        let refused = close(&mut b, call());
        // A fence of this process also holds back other closing work.
        assert!(
            matches!(refused, Err(CLOSE | Error::RecoveryOnly)),
            "{refused:?}"
        );
    }
}
/// The requests meet the whole limit and are sent again with room. The end must
/// be the one of the same requests which never met it.
fn same_as_direct(test: &str, way: Way, rights: &[Right], closes: &[Close]) {
    if let Ok(child) = std::env::var("MF_FULL_LIMIT") {
        // This process only meets the limit, and its fences end with it.
        let (ordinary, path) = child.split_once(' ').unwrap();
        let (id, path) = path.split_once(' ').unwrap();
        let d = std::mem::ManuallyDrop::new(Dir(path.into(), id.parse().unwrap()));
        return meet_the_limit(&d, ordinary.parse().unwrap(), closes);
    }
    let (busy, ordinary) = all_used();
    let kept = dump(&busy.d);
    let direct = with_room(&copy(&busy.d), way, rights, closes);
    let d = copy(&busy.d);
    if way == Way::Restarted {
        let name = test.split_once("::").unwrap().1;
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{name}::after_a_restart")])
            .env(
                "MF_FULL_LIMIT",
                format!("{ordinary} {} {}", d.1, d.0.display()),
            )
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && said.contains("1 passed"),
            "{said}"
        );
    } else {
        meet_the_limit(&d, ordinary, closes);
    }
    assert_eq!(dump(&d), kept);
    let detour = with_room(&d, way, rights, closes);
    let only = |a: &[String], b: &[String]| -> Vec<String> {
        a.iter().filter(|row| !b.contains(row)).cloned().collect()
    };
    let (more, less) = (only(&detour, &direct), only(&direct, &detour));
    assert!(
        more.is_empty() && less.is_empty(),
        "{way:?}\nonly after the full limit: {more:#?}\nonly without it: {less:#?}"
    );
    assert_eq!(detour, direct);
}
macro_rules! detour {
    ($rights:expr, $($close:expr),+) => {
        #[test]
        fn again() {
            same_as_direct(module_path!(), Way::Again, &$rights, &[$($close),+]);
        }
        #[test]
        fn after_its_grant_ended() {
            same_as_direct(module_path!(), Way::Ended, &$rights, &[$($close),+]);
        }
        #[test]
        fn after_a_restart() {
            same_as_direct(module_path!(), Way::Restarted, &$rights, &[$($close),+]);
        }
    };
}
const STOP_ROOT: Close = |b, c| told(b.stop(c, 0));
const STOP_CHILD: Close = |b, c| told(b.stop(c, 1));
const STOP_ATTEMPT: Close = |b, c| told(b.ack_quiesced(c, stop_fact(41)));
mod detour_stop_of_a_node_with_work {
    use super::*;
    detour!([Right::Cancel], STOP_ROOT);
}
mod detour_stop_of_a_node_without_work {
    use super::*;
    detour!([Right::Cancel], STOP_CHILD);
}
mod detour_stop_of_an_attempt {
    use super::*;
    detour!([Right::Cancel], STOP_ATTEMPT);
}
mod detour_stop_of_a_waiting_attempt {
    use super::*;
    detour!([Right::Cancel], |b, c| told(
        b.ack_quiesced(c, stop_fact(44))
    ));
}
mod detour_two_nodes {
    use super::*;
    detour!([Right::Cancel], STOP_CHILD, STOP_ROOT);
}
mod detour_node_then_attempt {
    use super::*;
    detour!([Right::Cancel], STOP_ROOT, STOP_ATTEMPT);
}
mod detour_attempt_then_node {
    use super::*;
    detour!([Right::Cancel], STOP_ATTEMPT, STOP_ROOT);
}
mod detour_attempt_then_other_node {
    use super::*;
    detour!([Right::Cancel], STOP_ATTEMPT, STOP_CHILD);
}
mod detour_report {
    use super::*;
    detour!([Right::Execute], |b, c| told(b.ack_quiesced(c, fact(GONE))));
}
mod detour_bill {
    use super::*;
    detour!([Right::Execute], |b, c| told(b.ack_quiesced(c, fact(BILL))));
}
mod detour_settle {
    use super::*;
    detour!([Right::Execute], |b, c| told(b.settle(
        c,
        key(),
        packet(1, 2)
    )));
}
mod detour_close {
    use super::*;
    detour!([Right::Execute], |b, c| told(b.close_budget(c, 1, true)));
}
mod detour_invalidate {
    use super::*;
    detour!([Right::Cancel], |b, c| told(b.invalidate(c, 11)));
}
mod detour_evidence {
    use super::*;
    detour!([Right::Promote], |b, c| told(b.advance_evidence(c, 2)));
}
mod detour_revoke {
    use super::*;
    detour!([Right::Cancel], |b, _| told(b.revoke(8)));
}
mod detour_grant {
    use super::*;
    detour!([Right::Cancel], |b, c| told(
        b.grant(Call { grant: 12, ..c }, cancel_only(1, 100))
    ));
}
mod detour_policy {
    use super::*;
    detour!([Right::PolicyAdmin], |b, c| {
        let grant = if c.now == 100 { c.grant } else { 10 };
        told(b.advance_policy(Call { grant, ..c }, 2))
    });
}
/// The same for a release, which needs the whole broker.
#[test]
fn a_release_after_the_full_limit_is_the_direct_one() {
    use mf_types::segment::{SegmentError, SegmentStore};
    let (busy, ordinary) = all_used();
    let direct = copy(&busy.d);
    let release = |b: Broker| b.segments(call()).release(busy.handle);
    let refused = Err(SegmentError::Unavailable(CLOSE.to_string()));
    assert_eq!(release(busy.d.limited(ordinary, SPACE)), refused);
    for d in [&busy.d, &direct] {
        release(d.open()).unwrap();
    }
    assert_eq!(dump(&busy.d), dump(&direct));
}
/// The stop of one attempt never ends the other work of its node.
#[test]
fn a_stop_of_one_attempt_without_room_stops_only_that_attempt() {
    let (busy, ordinary) = all_used();
    let (d, c) = (&busy.d, call());
    let mut b = d.limited(ordinary, SPACE);
    assert_eq!(b.ack_quiesced(c, stop_fact(41)), Err(CLOSE));
    // It holds back everything in this process until the catalog has it.
    assert_eq!(b.submit(c, 6, beside(43).key), Err(Error::RecoveryOnly));
    drop(b);
    let mut b = d.open();
    assert_eq!(b.submit(c, 6, beside(43).key), Err(Error::RecoveryOnly));
    assert!(b.ack_quiesced(c, stop_fact(41)).unwrap().stopped);
    assert_eq!(fences(&b), (vec![], vec![]));
    assert!(!dump(d).iter().any(|row| row.starts_with("stop_delivery")));
    assert!(!b.resolve(c, beside(43).key).unwrap().stopped);
    assert_eq!(b.submit(c, 6, beside(43).key), Ok(()));
    let next = b.reserve(c, 0, beside(45), Occupancy::default());
    assert_eq!(next, Ok(Answer::Waits));
}
/// A stop that changes nothing still has its answer, and that ends its fence: the
/// stop of a closed node, and that of an attempt which never could begin.
#[test]
fn a_stop_with_nothing_to_stop_ends_its_fence_too() {
    let far = |attempt| Request {
        upper: [(Meter::Money, u64::MAX)].into(),
        ..beside(attempt)
    };
    let (busy, ordinary) = all_used_after(|b| {
        assert_eq!(b.close_budget(call(), 1, true), Ok(Answer::Closed));
        let over = b.reserve(call(), 0, far(43), Occupancy::default());
        assert_eq!(over, Ok(Answer::Overflow));
    });
    let stop: Close = |b, c| told(b.ack_quiesced(c, stop_fact(43)));
    let stops = [
        (STOP_CHILD, Ok("Refused".into()), (vec![1], vec![])),
        (stop, Err(Error::Conflict), (vec![], vec![(43, 3)])),
    ];
    for (stop, answer, waits) in stops {
        let (d, direct) = (copy(&busy.d), copy(&busy.d));
        assert_eq!(stop(&mut direct.open(), call()), answer);
        let mut b = d.limited(ordinary, SPACE);
        assert_eq!(stop(&mut b, call()), Err(CLOSE));
        assert_eq!(fences(&b), waits);
        drop(b);
        let mut b = d.open();
        assert_eq!(stop(&mut b, call()), answer);
        assert_eq!(fences(&b), (vec![], vec![]));
        assert_eq!(dump(&d), dump(&direct));
    }
}
/// The first repeat frees the way for waiting work, as it does without the limit.
/// This process gives nothing of it out while another stop still waits, and a stop
/// of the whole node then asks for its end.
#[test]
fn work_freed_by_a_repeated_stop_is_admitted_but_not_given_out() {
    let two = Request {
        upper: [(Meter::Money, 2)].into(),
        ..beside(43)
    };
    let (busy, ordinary) = all_used_after(|b| {
        // The first one needs what the child holds, and the next one stands behind.
        for work in [two.clone(), beside(44)] {
            let answer = b.reserve(call(), 0, work, Occupancy::default());
            assert_eq!(answer, Ok(Answer::Waits));
        }
    });
    let state = |d: &Dir| -> String {
        let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
        let status = "SELECT status FROM ledger_op WHERE attempt=44";
        db.query_row(status, [], |r| r.get(0)).unwrap()
    };
    let first: Close = |b, c| told(b.ack_quiesced(c, stop_fact(43)));
    let lists = [
        (vec![first, STOP_CHILD], "Admitted"),
        (vec![first, STOP_ROOT], "CancelRequested"),
        (vec![first, STOP_CHILD, STOP_ATTEMPT], "Admitted"),
    ];
    for (stops, end) in lists {
        // Copies share the fences of this process, so one follows the other.
        let d = copy(&busy.d);
        let mut b = d.open();
        let direct: Vec<_> = stops
            .iter()
            .map(|stop| (stop(&mut b, call()), pending(&b), dump(&d)))
            .collect();
        let d = copy(&busy.d);
        let mut b = d.limited(ordinary, SPACE);
        for stop in &stops {
            assert_eq!(stop(&mut b, call()), Err(CLOSE));
        }
        drop(b);
        let mut b = d.open();
        for (n, (stop, (answer, _, rows))) in stops.iter().zip(&direct).enumerate() {
            assert_eq!(&stop(&mut b, call()), answer);
            assert_eq!(&dump(&d), rows);
            if n == 0 {
                assert_eq!(state(&d), "Admitted");
            }
            if n + 1 < stops.len() {
                let given = b.submit(call(), 6, beside(44).key);
                assert_eq!(given, Err(Error::RecoveryOnly));
            }
        }
        assert_eq!(state(&d), end);
        assert_eq!(fences(&b), (direct.last().unwrap().1.clone(), vec![]));
    }
}
/// A stop that was answered without the record of authority is another matter. No
/// waiting work moves on before the catalog has it.
#[test]
fn work_freed_by_a_stop_waits_for_an_answered_stop() {
    for answered in [false, true] {
        let busy = busy();
        let (d, c) = (&busy.d, call());
        let mut b = d.open();
        let none = [
            (Meter::Money, 0),
            (Meter::Fuel, 0),
            (Meter::WallNanoseconds, 0),
        ];
        assert_eq!(b.delegate(c, 0, 2, none.into()), Ok(Answer::Opened));
        let two = Request {
            upper: [(Meter::Money, 2)].into(),
            ..beside(43)
        };
        for work in [two, beside(44)] {
            let answer = b.reserve(c, 0, work, Occupancy::default());
            assert_eq!(answer, Ok(Answer::Waits));
        }
        let state = || -> String {
            let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
            let status = "SELECT status FROM ledger_op WHERE attempt=44";
            db.query_row(status, [], |r| r.get(0)).unwrap()
        };
        if answered {
            stop_locally(d, &mut b, 1);
            drop(b);
            b = d.open();
        }
        let expected = if answered { "Waits" } else { "Admitted" };
        // The report frees the way, and the stop of another node could use it.
        b.ack_quiesced(c, stop_fact(43)).unwrap();
        assert_eq!(state(), expected);
        assert_eq!(b.stop(c, 2), Ok(Answer::Stopped));
        assert_eq!(state(), expected);
        // The stop itself brings its record, and after it work goes on.
        assert_eq!(b.stop(c, 1), Ok(Answer::Stopped));
        b.reserve(c, 0, beside(45), Occupancy::default()).unwrap();
        assert_eq!(state(), "Admitted");
    }
}
/// A second handle can only stop. It lets no waiting work move on.
#[test]
fn a_second_handle_holds_freed_work_back() {
    let (d, mut first) = with_child();
    let c = call();
    let two = Request {
        upper: [(Meter::Money, 2)].into(),
        ..beside(43)
    };
    for work in [two, beside(44)] {
        assert_eq!(
            first.reserve(c, 0, work, Occupancy::default()),
            Ok(Answer::Waits)
        );
    }
    let state = || -> String {
        let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
        db.query_row("SELECT status FROM ledger_op WHERE attempt=44", [], |r| {
            r.get(0)
        })
        .unwrap()
    };
    let mut second = d.open();
    assert_eq!(second.list(c), Err(Error::RecoveryOnly));
    second.ack_quiesced(c, stop_fact(43)).unwrap();
    assert_eq!(state(), "Waits");
    assert_eq!(second.stop(c, 1), Ok(Answer::Stopped));
    assert_eq!(state(), "Waits");
    first
        .reserve(c, 0, beside(45), Occupancy::default())
        .unwrap();
    assert_eq!(state(), "Admitted");
}
/// While pinned bytes are missing, a report of a stop lets no waiting work move on.
#[test]
fn lost_pins_hold_freed_work_back() {
    let (d, mut b) = with_child();
    let c = call();
    let two = Request {
        upper: [(Meter::Money, 2)].into(),
        ..beside(43)
    };
    for work in [two, beside(44)] {
        assert_eq!(
            b.reserve(c, 0, work, Occupancy::default()),
            Ok(Answer::Waits)
        );
    }
    let path = pinned_path(&d, &mut b);
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    let state = || -> String {
        let db = rusqlite::Connection::open(d.0.join("catalog/catalog.sqlite")).unwrap();
        db.query_row("SELECT status FROM ledger_op WHERE attempt=44", [], |r| {
            r.get(0)
        })
        .unwrap()
    };
    b.ack_quiesced(c, stop_fact(43)).unwrap();
    assert_eq!(state(), "Waits");
    fs::write(path, bytes).unwrap();
    b.reserve(c, 0, beside(45), Occupancy::default()).unwrap();
    assert_eq!(state(), "Admitted");
}
/// Every two of eight stops in both orders end as without the limit: with the same
/// answers, the same rows and the same links of the chain.
#[test]
fn any_two_refused_stops_end_as_without_the_limit() {
    let kinds: [Close; 8] = [
        STOP_ROOT,
        STOP_CHILD,
        // Two closed nodes, one without work and one whose work is settled.
        |b, c| told(b.stop(c, 2)),
        |b, c| told(b.stop(c, 3)),
        // Work that runs, work that is admitted, work that waits, and work that
        // never could begin.
        STOP_ATTEMPT,
        |b, c| told(b.ack_quiesced(c, stop_fact(43))),
        |b, c| told(b.ack_quiesced(c, stop_fact(44))),
        |b, c| told(b.ack_quiesced(c, stop_fact(48))),
    ];
    let with = |attempt, money| Request {
        upper: [(Meter::Money, money)].into(),
        ..beside(attempt)
    };
    let (busy, ordinary) = all_used_after(|b| {
        let c = call();
        for (node, fuel) in [(2, 0), (3, 1)] {
            let limit = [
                (Meter::Money, 0),
                (Meter::Fuel, fuel),
                (Meter::WallNanoseconds, 0),
            ];
            let opened = b.delegate(c, 0, node, limit.into());
            assert_eq!(opened, Ok(Answer::Opened));
        }
        assert_eq!(b.close_budget(c, 2, true), Ok(Answer::Closed));
        let mut reserve = |node, work| b.reserve(c, node, work, Occupancy::default());
        assert_eq!(reserve(3, with(47, 0)), Ok(Answer::Admitted));
        assert_eq!(reserve(0, with(43, 1)), Ok(Answer::Admitted));
        assert_eq!(reserve(0, with(44, 1)), Ok(Answer::Waits));
        assert_eq!(reserve(0, with(48, u64::MAX)), Ok(Answer::Overflow));
        let mut bill = fact(BILL);
        bill.attempt = Some(47);
        bill.used.iter_mut().for_each(|used| used.amount = Some(0));
        assert!(b.ack_quiesced(c, bill).unwrap().billed);
        assert_eq!(b.close_budget(c, 3, true), Ok(Answer::Closed));
    });
    let (mut lists, mut differ) = (0, vec![]);
    for (i, first) in kinds.iter().enumerate() {
        for (j, second) in kinds.iter().enumerate().filter(|(j, _)| *j != i) {
            let run = |full: bool| {
                let d = copy(&busy.d);
                if full {
                    let mut b = d.limited(ordinary, SPACE);
                    assert_eq!(first(&mut b, call()), Err(CLOSE));
                    assert_eq!(second(&mut b, call()), Err(CLOSE));
                }
                let mut b = d.open();
                let answers = [first(&mut b, call()), second(&mut b, call())];
                (answers, fences(&b), dump(&d), b.cell(call(), 1))
            };
            if run(true) != run(false) {
                differ.push((i, j));
            }
            lists += 1;
        }
    }
    assert_eq!((lists, differ), (56, vec![]));
}
/// The stop of a closed node changes nothing, also while another stop waits.
#[test]
fn a_closed_node_stays_as_it_is_while_another_stop_waits() {
    let (busy, ordinary) = all_used_after(|b| {
        assert_eq!(b.close_budget(call(), 1, true), Ok(Answer::Closed));
    });
    for other in [STOP_ROOT, STOP_ATTEMPT] {
        let (d, direct) = (copy(&busy.d), copy(&busy.d));
        let mut b = d.limited(ordinary, SPACE);
        for stop in [STOP_CHILD, other] {
            assert_eq!(stop(&mut b, call()), Err(CLOSE));
        }
        drop(b);
        let end = |d: &Dir| {
            let mut b = d.open();
            let answers = [STOP_CHILD, other].map(|stop| stop(&mut b, call()));
            (answers, pending(&b), dump(d))
        };
        assert_eq!(end(&d), end(&direct));
    }
}
/// A repeat that fails for another reason than room leaves the fence.
#[test]
fn a_failed_repeat_leaves_the_fence() {
    for stop in [STOP_CHILD, STOP_ATTEMPT] {
        let (busy, ordinary) = all_used();
        let c = call();
        assert_eq!(stop(&mut busy.d.limited(ordinary, SPACE), c), Err(CLOSE));
        let mut b = busy.d.open();
        let waits = fences(&b);
        let other = rusqlite::Connection::open(busy.d.0.join("catalog/catalog.sqlite")).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(stop(&mut b, c), Err(Error::Unavailable));
        other.execute_batch("ROLLBACK").unwrap();
        assert_eq!(fences(&b), waits);
        assert!(stop(&mut b, c).is_ok());
        assert_eq!(fences(&b), (vec![], vec![]));
    }
}
/// While a fence waits for room, only a stop and the right to stop get through.
#[test]
fn a_fence_leaves_the_way_to_stop_open() {
    use mf_types::segment::{SegmentError, SegmentStore};
    for fenced in [STOP_CHILD, STOP_ATTEMPT] {
        let (busy, ordinary) = all_used();
        let (d, c) = (&busy.d, call());
        assert_eq!(fenced(&mut d.limited(ordinary, SPACE), c), Err(CLOSE));
        let kept = dump(d);
        let mut b = d.open();
        let new = Call { grant: 12, ..c };
        let mut listed = cancel_only(1, 100);
        listed.objects = Some([(busy.cell.object.unwrap(), 0..1)].into());
        let others = [
            b.ack_quiesced(c, fact(GONE)).map(drop),
            b.settle(c, key(), packet(1, 2)).map(drop),
            b.close_budget(c, 1, true).map(drop),
            b.invalidate(c, 11),
            b.advance_evidence(c, 2),
            b.advance_policy(Call { grant: 10, ..c }, 2),
            b.revoke(8),
            b.grant(new, permit(&[Right::Cancel, Right::Read])),
            b.grant(new, listed),
            b.authorize(c, Right::Cancel),
            b.budget_state(c, 0).map(drop),
            b.resolve(c, key()).map(drop),
            b.cell(c, 1).map(drop),
        ];
        assert_eq!(others, [Err(Error::RecoveryOnly); 13]);
        let release = b.segments(c).release(busy.handle);
        assert_eq!(release, Err(SegmentError::UnknownHandle));
        assert_eq!(dump(d), kept);
        // All old grants end here, and somebody else gets the right to stop.
        let late = Call { now: 100, ..new };
        let mut b = d.open();
        b.grant(late, cancel_only(1, 200)).unwrap();
        fenced(&mut b, late).unwrap();
        assert_eq!(fences(&b), (vec![], vec![]));
        // The scope takes work again.
        b.grant(Call { grant: 13, ..late }, {
            let mut read = permit(&[Right::Read]);
            read.expires = 200;
            read
        })
        .unwrap();
        assert_eq!(b.cell(Call { grant: 13, ..late }, 1), Ok(busy.cell));
    }
}
/// The right to stop is given out past a fence, and past nothing else.
#[test]
fn a_right_to_stop_still_needs_a_checked_catalog() {
    let c = call();
    let new = Call { grant: 12, ..c };
    let refused = Err(Error::RecoveryOnly);
    // The record of authority is gone.
    let (d, mut b) = running();
    let path = control_file(&d);
    let record = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(b.grant(new, cancel_only(1, 100)), refused);
    fs::write(&path, record).unwrap();
    drop(b);
    // It is back, and another handle can only stop.
    let mut b = d.open();
    assert_eq!(d.open().grant(new, cancel_only(1, 100)), refused);
    b.grant(new, cancel_only(1, 100)).unwrap();
    // Pinned bytes are damaged.
    let (d, mut b) = running();
    let path = pinned_path(&d, &mut b);
    let mut mode = fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o600);
    fs::set_permissions(&path, mode).unwrap();
    fs::write(&path, b"damaged").unwrap();
    assert_eq!(b.grant(new, cancel_only(1, 100)), refused);
    assert_eq!(b.stop(c, 0), Ok(Answer::Stopped));
}
/// A grant that can stop nothing, or that is longer than the space for one stop,
/// is new work.
#[test]
fn only_a_short_right_to_stop_uses_the_closing_space() {
    let busy = busy();
    let (d, c) = (&busy.d, call());
    let used = catalog_size(d).1;
    let kept = at_rest(d);
    let mut b = d.limited(used, SPACE);
    let reason = |bytes: usize| {
        let mut long = cancel_only(1, 100);
        let why = Constraint::Inapplicable("x".repeat(bytes));
        long.policy.factors.insert(Factor::Imports, why);
        long
    };
    let mut listed = cancel_only(1, 100);
    listed.objects = Some([(busy.cell.object.unwrap(), 0..1)].into());
    let mut empty = cancel_only(1, 100);
    empty.objects = Some([].into());
    for (n, grant) in [listed, empty, reason(1_024), reason(230_000)]
        .into_iter()
        .enumerate()
    {
        let new = Call {
            grant: 30 + n as u128,
            ..c
        };
        assert_eq!(b.grant(new, grant), Err(NEW), "{n}");
        assert_eq!(at_rest(d), kept, "{n}");
    }
    // The longest row counts its request, its answer and 160 bytes beside them.
    let row = |d: &Dir| last(d).0.len() + last(d).1.len() + 160;
    let first = copy(d);
    let new = Call { grant: 39, ..c };
    first.limited(used, SPACE).grant(new, reason(1)).unwrap();
    let longest = 1 + 1_024 - row(&first);
    let over = b.grant(new, reason(longest + 1));
    assert_eq!(over, Err(NEW));
    assert_eq!(at_rest(d), kept);
    let new = Call { grant: 40, ..c };
    b.grant(new, reason(longest)).unwrap();
    assert_eq!(row(d), 1_024);
    assert_eq!(b.stop(new, 1), Ok(Answer::Stopped));
}
/// The user learns how much the request may need, and what helps.
#[test]
fn a_request_that_may_not_fit_says_how_much_it_needs() {
    let (d, b) = setup();
    drop(b);
    let used = catalog_size(&d).1;
    let refused = d
        .limited(used + 4096, SPACE)
        .review(call(), &proposal(1, Cell::default(), 42))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("a smaller request"), "{refused}");
    assert!(refused.contains("a larger catalog limit"), "{refused}");
    let words = refused.split(' ');
    let need = words.filter_map(|word| word.parse::<u64>().ok()).next();
    // With that much room it fits.
    let need = need.expect("a number of bytes");
    let mut b = d.limited(used + need, SPACE);
    b.review(call(), &proposal(1, Cell::default(), 42)).unwrap();
}
/// One stored name can stand for two operations. Each recorded refusal still reads
/// back with the purpose that it was refused with.
#[test]
fn a_recorded_refusal_keeps_its_purpose_under_a_shared_name() {
    use mf_types::segment::{SegmentError, SegmentStore};
    // The right to stop, up to the whole limit.
    let (full, ordinary) = all_used();
    let kept = (0..40).find_map(|pages| {
        let d = copy(&full.d);
        let mut b = d.limited(ordinary + pages * 4096, SPACE);
        for grant in 9_000..9_200 {
            let before = b.position();
            let new = Call { grant, ..call() };
            if let Err(refused) = b.grant(new, cancel_only(1, 100)) {
                assert_eq!(refused, CLOSE);
                let at = b.position().filter(|now| Some(*now) != before)?;
                return Some(b.recorded::<()>(at.sequence));
            }
        }
        None
    });
    assert_eq!(kept, Some(Ok(Err(Refusal::Broker(CLOSE)))));
    // A release without a right ends nothing, so it stops at the line before.
    let small = busy();
    let stranger = Call {
        grant: 9_999,
        ..call()
    };
    let kept = (0..40).find_map(|pages| {
        let d = copy(&small.d);
        let line = catalog_size(&d).1 + pages * 4096 + 1;
        let mut b = d.limited(line, SPACE).segments(stranger);
        // The caller learns nothing about the catalog, so only the row tells it.
        (0..200).find_map(|_| {
            let refused = b.release(small.handle);
            assert_eq!(refused, Err(SegmentError::UnknownHandle));
            let rows = entries(&d);
            (rows.last().unwrap().2 == "Aborted.CatalogFull")
                .then(|| d.open().recorded::<()>(rows.len() as i64 - 1))
        })
    });
    assert_eq!(kept, Some(Ok(Err(Refusal::Broker(READ)))));
}
/// A read that crosses the line leaves a row, and that row reads back as a read.
#[test]
fn a_recorded_refusal_of_a_read_reads_back_as_one() {
    let (d, _) = running();
    for pages in 1..40 {
        let d = copy(&d);
        let b = d.limited(catalog_size(&d).1 + pages * 4096 + 1, SPACE);
        let at = loop {
            let before = b.position();
            if let Err(refused) = b.cell(call(), 1) {
                assert_eq!(refused, READ);
                break b.position().filter(|now| Some(*now) != before);
            }
        };
        if let Some(at) = at {
            let kept = b.recorded::<Cell>(at.sequence);
            assert_eq!(kept, Ok(Err(Refusal::Broker(READ))));
            return;
        }
    }
    panic!("no read crossed the line");
}
/// A stop finds no room, and then the record of authority is lost. The same stop
/// is answered now, so the next request writes it, and nothing is left behind.
#[test]
fn a_refused_stop_can_become_an_answered_one() {
    let (busy, ordinary) = all_used();
    let (d, c) = (&busy.d, call());
    let mut b = d.limited(ordinary, SPACE);
    assert_eq!(b.stop(c, 1), Err(CLOSE));
    stop_locally(d, &mut b, 1);
    assert_eq!(fences(&b), (vec![1], vec![]));
    // There is still no room to write it.
    drop(b);
    let mut b = d.limited(ordinary, SPACE);
    assert_eq!(b.stop(c, 1), Err(CLOSE));
    assert_eq!(fences(&b), (vec![1], vec![]));
    drop(b);
    let mut b = d.open();
    assert_eq!(b.stop(c, 1), Ok(Answer::Stopped));
    assert_eq!(fences(&b), (vec![], vec![]));
    let stopped = "stop_delivery [Integer(1), Text(\"NoWork\")]";
    assert!(dump(d).contains(&stopped.into()));
    assert_eq!(b.cell(c, 1), Ok(busy.cell));
}
/// The same, and then only the reports of the stopped attempts arrive. The caller
/// of the stop has its answer and does not send it again.
#[test]
fn a_report_ends_the_fence_of_a_stop_that_was_answered_in_the_end() {
    for refused_first in [false, true] {
        let (busy, ordinary) = all_used();
        let (d, c) = (&busy.d, call());
        let mut b = d.limited(ordinary, SPACE);
        if refused_first {
            assert_eq!(b.stop(c, 0), Err(CLOSE));
        }
        stop_locally(d, &mut b, 0);
        drop(b);
        let mut b = d.open();
        for attempt in [41, 43, 44] {
            assert_eq!(fences(&b), (vec![0], vec![]));
            b.ack_quiesced(c, stop_fact(attempt)).unwrap();
        }
        assert_eq!(fences(&b), (vec![], vec![]), "{refused_first}");
        assert_eq!(b.cell(c, 1), Ok(busy.cell));
    }
}
/// Another process with more room wrote the stop. The next request here ends the
/// fence, also if its caller may not read the kept answer.
#[test]
fn a_fence_ends_once_the_catalog_has_its_stop() {
    let stops = [STOP_CHILD, STOP_ATTEMPT];
    let only = Call {
        grant: 12,
        ..call()
    };
    if let Ok(child) = std::env::var("MF_WRITES_THE_STOP") {
        let [n, id, path] = child.splitn(3, ' ').collect::<Vec<_>>()[..] else {
            panic!("{child}");
        };
        let d = std::mem::ManuallyDrop::new(Dir(path.into(), id.parse().unwrap()));
        stops[n.parse::<usize>().unwrap()](&mut d.open(), only).unwrap();
        return;
    }
    for (n, stop) in stops.into_iter().enumerate() {
        let busy = busy();
        let d = &busy.d;
        d.open().grant(only, cancel_only(1, 100)).unwrap();
        let ordinary = catalog_size(d).0 - SPACE;
        let mut b = d.limited(ordinary, SPACE);
        use_up(d, &mut b);
        assert_eq!(stop(&mut b, only), Err(CLOSE));
        drop(b);
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_fence_ends_once_the_catalog_has_its_stop"])
            .env(
                "MF_WRITES_THE_STOP",
                format!("{n} {} {}", d.1, d.0.display()),
            )
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        let mut b = d.open();
        assert_ne!(fences(&b), (vec![], vec![]));
        assert_eq!(stop(&mut b, only), Err(Error::NotFound));
        assert_eq!(fences(&b), (vec![], vec![]));
        assert_eq!(b.cell(call(), 1), Ok(busy.cell));
    }
}
