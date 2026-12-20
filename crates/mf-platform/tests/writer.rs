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
        Self(path)
    }
    fn open(&self) -> Broker {
        Broker::open(
            &self.0,
            Scope {
                domain: DomainId::from_raw(1),
                project: ProjectId::from_raw(2),
                incarnation: 3,
            },
            Config::new(Some(30.), Bytes::new(4096), Bytes::new(65536)).unwrap(),
        )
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
    let dir = Dir::new();
    let mut b = dir.open();
    b.grant(
        call(),
        Permit::new(
            [
                Right::Read,
                Right::Promote,
                Right::WriteNew,
                Right::Cancel,
                Right::Execute,
            ],
            100,
        ),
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
