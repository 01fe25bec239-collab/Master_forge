use super::*;
use mf_types::RequestId;
use mf_wire::record::NamedObject;
struct Echo;
impl Worker for Echo {
    const ARTIFACT: ObjectType = ObjectType::BLOB;
    fn load(&mut self, bytes: &[u8]) -> Result<Vec<String>, String> {
        assert_eq!(bytes, b"abc");
        Ok(vec![])
    }
    fn run(&mut self, _: &Call, repeat: u32) -> Result<Answer, String> {
        Ok(Answer {
            blobs: if repeat == 1 {
                vec![("out.0".into(), b"result".to_vec())]
            } else {
                vec![]
            },
            ..Answer::default()
        })
    }
    fn unload(&mut self) {}
}
fn drive(kinds: &[CallKind], cut: bool) -> Vec<Message> {
    exercise(kinds, cut, &mut Echo, |_| {})
}
fn exercise(
    kinds: &[CallKind],
    cut: bool,
    worker: &mut impl Worker,
    alter: impl Fn(&mut Call),
) -> Vec<Message> {
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS]).unwrap();
    let id = ObjectType::BLOB.id_of(b"abc");
    let dir = std::env::current_dir()
        .unwrap()
        .join("../../target")
        .join(format!(
            "loop-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(id.to_hex()), b"abc").unwrap();
    let request = RequestId::from_raw(1);
    let a = Assignment {
        attempt: Some(41),
        epoch: Some(3),
        lease: Some(12),
        grant: Some(vec![1; 16]),
        program: Some(vec![2; 32]),
        inputs: vec![NamedObject {
            name: Some("design".into()),
            object: Some(id.as_bytes().to_vec()),
            length: Some(3),
        }],
        deadline_ms: Some(u64::MAX),
        ..Default::default()
    };
    let mut bytes = vec![];
    codec
        .send(
            &mut bytes,
            Frame {
                request,
                body: Message::Assignment(a),
            },
        )
        .unwrap();
    for (n, &k) in kinds.iter().enumerate() {
        let mut c = Call {
            attempt: Some(41),
            sequence: Some(n as u64 + 1),
            kind: Some(k as i32),
            artifact: (k == CallKind::Load).then(|| id.as_bytes().to_vec()),
            seed: (k == CallKind::Run).then_some(8),
            repeats: (k == CallKind::Run).then_some(2),
            ..Default::default()
        };
        alter(&mut c);
        codec
            .send(
                &mut bytes,
                Frame {
                    request,
                    body: Message::Call(c),
                },
            )
            .unwrap();
    }
    if cut {
        bytes.push(1)
    }
    let mut out = vec![];
    serve(&mut bytes.as_slice(), &mut out, &dir, worker).unwrap();
    if kinds.contains(&CallKind::Unload) && kinds.contains(&CallKind::Run) {
        assert_eq!(
            fs::read(dir.join(ObjectType::BLOB.id_of(b"result").to_hex())).unwrap(),
            b"result"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
    let mut stream = out.as_slice();
    std::iter::from_fn(|| codec.receive(&mut stream).unwrap().map(|f| f.body)).collect()
}
#[test]
fn ordered_loop() {
    use CallKind::*;
    let messages = drive(&[Load, Run, Report, Unload], false);
    assert!(
        matches!(messages.as_slice(),[Message::Capture(a),Message::Capture(b),Message::Chunk(c),Message::Heartbeat(h),Message::Final(f)] if a.case()==0 && a.repeat()==0 && b.repeat()==1 && a.sequence()==1 && b.sequence()==2 && c.sequence()==3 && c.data()==b"result" && h.sequence()==4 && f.sequence()==5 && f.outputs.len()==1 && f.outcome()==Outcome::Complete)
    );
    for (kinds, cut, want) in [
        (vec![Stop, Report], false, Outcome::Stopped),
        (vec![], true, Outcome::Failed),
        (vec![Run], false, Outcome::Refused),
        (vec![Load, Load], false, Outcome::Refused),
    ] {
        assert!(matches!(drive(&kinds,cut).as_slice(),[Message::Final(f)] if f.outcome()==want));
    }
}
#[test]
fn identical_outputs_share_one_checked_file() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("../../target")
        .join(format!("same-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(ObjectType::BLOB.id_of(b"abc").to_hex());
    stage(&p, b"abc").unwrap();
    stage(&p, b"abc").unwrap();
    assert!(stage(&p, b"bad").is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn call_identity_and_failed_outputs() {
    use CallKind::*;
    for (attempt, seq) in [(42, 1), (41, 2)] {
        let r = exercise(&[Report], false, &mut Echo, |c| {
            c.attempt = Some(attempt);
            c.sequence = Some(seq)
        });
        assert!(matches!(r.as_slice(),[Message::Final(f)] if f.outcome()==Outcome::Refused));
    }
    for (k, cut) in [
        (vec![Load, Run, Stop], false),
        (vec![Load, Run, Load], false),
        (vec![Load, Run], true),
    ] {
        let r = drive(&k, cut);
        assert!(
            matches!(r.last(),Some(Message::Final(f)) if f.outcome()!=Outcome::Complete && f.outputs.is_empty())
        );
    }
}
#[test]
fn capture_errors() {
    use mf_wire::record::ElementType;
    struct Bad(&'static str);
    impl Worker for Bad {
        const ARTIFACT: ObjectType = ObjectType::BLOB;
        fn load(&mut self, _: &[u8]) -> Result<Vec<String>, String> {
            Ok(vec![])
        }
        fn unload(&mut self) {}
        fn run(&mut self, _: &Call, _: u32) -> Result<Answer, String> {
            let v = Value {
                name: Some(self.0.into()),
                element: Some(ElementType::U8 as i32),
                shape: vec![],
                words: Some(vec![1]),
            };
            Ok(match self.0 {
                "out.0" => Answer {
                    outputs: vec![v.clone(), v],
                    ..Default::default()
                },
                "bad-shape" | "excess-rank" => Answer {
                    outputs: vec![Value {
                        name: Some("out.0".into()),
                        shape: if self.0 == "bad-shape" {
                            vec![2]
                        } else {
                            vec![1; 33]
                        },
                        ..v
                    }],
                    ..Default::default()
                },
                "state." => Answer {
                    state: vec![v],
                    ..Default::default()
                },
                _ => Answer {
                    outputs: vec![v],
                    ..Default::default()
                },
            })
        }
    }
    for name in [
        "out.0",
        "state.",
        "bogus",
        "out.9",
        "bad-shape",
        "excess-rank",
    ] {
        let r = exercise(
            &[CallKind::Load, CallKind::Run],
            false,
            &mut Bad(name),
            |_| {},
        );
        let [Message::Final(f)] = r.as_slice() else {
            panic!("expected a terminal refusal for {name}");
        };
        assert_eq!(f.outcome(), Outcome::Refused);
        match name {
            "bad-shape" => assert_eq!(f.reason(), Reason::Malformed.to_string()),
            "excess-rank" => assert_eq!(f.reason(), Reason::Count.to_string()),
            _ => assert_ne!(f.reason(), "OutputTooLarge"),
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn supervisor_loss() {
    use std::{
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    if std::env::var_os("MF_LIFETIME").is_some() {
        stdio(&mut Echo).unwrap();
        return;
    }
    let (mut parent, child) = UnixStream::pair().unwrap();
    parent
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut worker = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::supervisor_loss"])
        .env_clear()
        .env("MF_LIFETIME", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(OwnedFd::from(child)))
        .spawn()
        .unwrap();
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS]).unwrap();
    let request = RequestId::from_raw(1);
    let mut input = worker.stdin.take().unwrap();
    for body in [
        Message::Assignment(Assignment {
            attempt: Some(41),
            epoch: Some(3),
            lease: Some(12),
            grant: Some(vec![1; 16]),
            program: Some(vec![2; 32]),
            deadline_ms: Some(u64::MAX),
            ..Default::default()
        }),
        Message::Call(Call {
            attempt: Some(41),
            sequence: Some(1),
            kind: Some(CallKind::Report as i32),
            ..Default::default()
        }),
    ] {
        codec.send(&mut input, Frame { request, body }).unwrap();
    }
    // The harness prints a banner before the worker starts. Keep stdin
    // open so that only the loss of the supervisor can interrupt serve.
    let mut heartbeat = vec![];
    codec
        .send(
            &mut heartbeat,
            Frame {
                request,
                body: Message::Heartbeat(Heartbeat {
                    attempt: Some(41),
                    sequence: Some(1),
                    used: vec![],
                }),
            },
        )
        .unwrap();
    let mut data = Vec::new();
    while !data.ends_with(&heartbeat) {
        let mut b = [0];
        parent.read_exact(&mut b).unwrap();
        data.push(b[0]);
    }
    drop(parent);
    let deadline = Instant::now() + Duration::from_secs(2);
    while worker.try_wait().unwrap().is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5))
    }
    if worker.try_wait().unwrap().is_none() {
        worker.kill().unwrap();
    }
    assert_eq!(worker.wait().unwrap().code(), Some(1));
}

#[test]
fn repeat_outcomes() {
    use CallKind::*;
    struct Mixed(&'static str);
    impl Worker for Mixed {
        const ARTIFACT: ObjectType = ObjectType::BLOB;
        fn load(&mut self, _: &[u8]) -> Result<Vec<String>, String> {
            Ok(vec![])
        }
        fn unload(&mut self) {}
        fn run(&mut self, _: &Call, repeat: u32) -> Result<Answer, String> {
            if repeat == 1 {
                return Ok(Answer::default());
            }
            if self.0 != "encoded" {
                return Err(self.0.into());
            }
            Ok(Answer {
                outputs: vec![Value {
                    name: Some("out.0".into()),
                    element: Some(mf_wire::record::ElementType::U8 as i32),
                    shape: vec![mf_wire::MAX_BYTES as _],
                    words: Some(vec![0; mf_wire::MAX_BYTES]),
                }],
                blobs: vec![("discard".into(), vec![1])],
                ..Default::default()
            })
        }
    }
    for reason in ["OutputTooLarge", "encoded"] {
        let r = exercise(&[Load, Run], false, &mut Mixed(reason), |_| {});
        assert!(
            matches!(r.as_slice(), [Message::Capture(a), Message::Capture(b), Message::Final(f)]
            if a.sequence()==1 && a.repeat()==0 && a.refusal()=="OutputTooLarge"
            && a.outputs.is_empty() && a.state.is_empty()
            && b.sequence()==2 && b.repeat()==1 && b.refusal.is_none()
            && f.sequence()==3 && f.outcome()==Outcome::Complete && f.outputs.is_empty()),
            "{reason}"
        );
    }
    for (name, outcome) in [
        ("WrongArithmetic", Outcome::Failed),
        ("NotLoaded", Outcome::Refused),
        ("AlreadyLoaded", Outcome::Refused),
        ("ZeroRepeats", Outcome::Refused),
    ] {
        let r = exercise(&[Load, Run], false, &mut Mixed(name), |_| {});
        assert!(
            matches!(r.as_slice(),[Message::Final(f)] if f.outcome()==outcome && f.reason()==name)
        );
    }
    let r = exercise(&[Load, Run], false, &mut Echo, |c| {
        if c.kind() == Run {
            c.repeats = Some(0)
        }
    });
    assert!(
        matches!(r.as_slice(),[Message::Final(f)] if f.outcome()==Outcome::Refused && f.reason()=="ZeroRepeats")
    );
}

#[test]
fn capture_entry_limits() {
    use mf_wire::{MAX_OBJECTS, record::ElementType};

    struct Lists(usize, usize);
    impl Worker for Lists {
        const ARTIFACT: ObjectType = ObjectType::BLOB;
        fn load(&mut self, _: &[u8]) -> Result<Vec<String>, String> {
            Ok(vec![])
        }
        fn unload(&mut self) {}
        fn run(&mut self, _: &Call, repeat: u32) -> Result<Answer, String> {
            let values = |prefix: &str, count: usize| {
                (0..count)
                    .map(|i| Value {
                        name: Some(format!("{prefix}.{i}")),
                        element: Some(ElementType::U8 as i32),
                        shape: vec![],
                        words: Some(vec![1]),
                    })
                    .collect()
            };
            if repeat == 1 {
                return Ok(Answer {
                    outputs: values("out", 1),
                    ..Default::default()
                });
            }
            Ok(Answer {
                outputs: values("out", self.0),
                state: values("state", self.1),
                nonfinite: 1,
                blobs: vec![("sample".into(), vec![42])],
            })
        }
    }

    // Each list has its own allowance. Only a successful capture can stage a blob.
    let run = |outputs, state| {
        exercise(
            &[CallKind::Load, CallKind::Run],
            false,
            &mut Lists(outputs, state),
            |_| {},
        )
    };
    let valid = run(MAX_OBJECTS, MAX_OBJECTS);
    let [
        Message::Capture(a),
        Message::Chunk(c),
        Message::Capture(b),
        Message::Final(f),
    ] = valid.as_slice()
    else {
        panic!("both lists at the limit should be accepted");
    };
    assert_eq!((a.outputs.len(), a.state.len()), (MAX_OBJECTS, MAX_OBJECTS));
    assert!(a.repeat() == 0 && a.refusal.is_none());
    assert_eq!(c.data(), [42]);
    assert!(b.repeat() == 1 && b.refusal.is_none() && b.outputs.len() == 1);
    assert_eq!(f.outcome(), Outcome::Complete);
    assert_eq!(f.outputs.len(), 1);

    for (outputs, state) in [(MAX_OBJECTS + 1, 1), (1, MAX_OBJECTS + 1)] {
        let result = run(outputs, state);
        let [Message::Capture(a), Message::Capture(b), Message::Final(f)] = result.as_slice()
        else {
            panic!("expected two captures and no chunks for outputs={outputs}, state={state}");
        };
        assert_eq!((a.sequence(), b.sequence(), f.sequence()), (1, 2, 3));
        assert_eq!(a.repeat(), 0);
        assert_eq!(a.refusal(), "OutputTooLarge");
        assert!(a.outputs.is_empty() && a.state.is_empty() && a.nonfinite() == 0);
        assert!(b.repeat() == 1 && b.refusal.is_none() && b.outputs.len() == 1);
        assert_eq!(f.outcome(), Outcome::Complete);
        assert!(f.outputs.is_empty());
    }
}

#[test]
fn load_checks_the_declared_type() {
    struct Sealed;
    impl Worker for Sealed {
        const ARTIFACT: ObjectType = ObjectType::AIR_SEGMENT;
        fn load(&mut self, _: &[u8]) -> Result<Vec<String>, String> {
            panic!("a blob is not a sealed segment")
        }
        fn run(&mut self, _: &Call, _: u32) -> Result<Answer, String> {
            unreachable!()
        }
        fn unload(&mut self) {}
    }
    let replies = exercise(&[CallKind::Load], false, &mut Sealed, |_| {});
    assert!(
        matches!(replies.as_slice(), [Message::Final(f)] if f.outcome() == Outcome::Refused),
        "{replies:?}"
    );
}
