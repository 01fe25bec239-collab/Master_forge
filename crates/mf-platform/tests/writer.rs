#![forbid(unsafe_code)]
#![cfg(any(target_os = "macos", target_os = "linux"))]
use mf_platform::{authority::*, broker::*, store::Config};
use mf_types::{Bytes, DomainId, ObjectType, ProjectId, RequestId};
use std::{fs, path::PathBuf};
struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        static ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "writer-{}-{}",
            std::process::id(),
            ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        for dir in ["control", "catalog", "project", "backup"] {
            fs::create_dir(path.join(dir)).unwrap();
        }
        Self(path)
    }
    fn open(&self) -> Broker {
        self.connect(!self.0.join("catalog/catalog.sqlite").exists())
            .unwrap()
    }
    fn connect(&self, create: bool) -> Result<Broker> {
        let open = if create { Broker::create } else { Broker::open };
        open(
            &self.0.join("catalog"),
            Scope {
                domain: DomainId::from_raw(1),
                project: ProjectId::from_raw(2),
                incarnation: 3,
            },
            Config::new(Some(30.), Bytes::new(4096), Bytes::new(65536)).unwrap(),
            Local {
                control: self.0.join("control"),
                project: self.0.join("project"),
                backup: self.0.join("backup"),
                key: [0x42; 32],
                store_id: 1,
                generation: 1,
            },
        )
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
    let dir = Dir::new();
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
    assert_eq!(result.generation, 1);
    assert_eq!(result.object, Some(ObjectType::BLOB.id_of(&[42])));
    drop(b);
    let mut b = d.open();
    assert_eq!(b.decide(call(), id, &review, Action::Accept), Ok(result));
    assert_eq!(
        b.decide(call(), id, &review, Action::Reject),
        Err(Error::Conflict)
    );
    assert_eq!(
        b.decide(call(), RequestId::from_raw(2), &review, Action::Accept),
        Err(Error::Conflict)
    );
    assert_eq!(b.cell(call(), 1), Ok(result));
}

#[test]
fn withdraw_before_effect_and_replay() {
    let (_d, mut b) = setup();
    let c = call();
    let a = b.review(c, &proposal(1, Cell::default(), 1)).unwrap();
    let first = RequestId::from_raw(1);
    let prior = b.decide(c, first, &a, Action::Accept).unwrap();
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
        .unwrap();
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
    let (d, mut b) = setup();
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
