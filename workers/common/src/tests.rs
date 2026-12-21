use super::*;
use mf_types::RequestId;
use mf_wire::record::NamedObject;
struct Echo;
impl Worker for Echo {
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
                "bad-shape" => Answer {
                    outputs: vec![Value {
                        name: Some("out.0".into()),
                        shape: vec![2],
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
    for name in ["out.0", "state.", "bogus", "out.9", "bad-shape"] {
        let r = exercise(
            &[CallKind::Load, CallKind::Run],
            false,
            &mut Bad(name),
            |_| {},
        );
        if name == "bad-shape" {
            assert!(
                matches!(r.as_slice(),[Message::Final(f)] if f.reason()==mf_types::Reason::Malformed.to_string())
            );
        }
        assert!(
            matches!(r.as_slice(),[Message::Final(f)] if f.outcome()==Outcome::Refused && f.reason()!="OutputTooLarge"),
            "{r:?}"
        );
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
        monitor_supervisor().unwrap();
        io::stdout().write_all(b"watching").unwrap();
        io::stdout().flush().unwrap();
        thread::sleep(Duration::from_secs(5));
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
        .stdout(Stdio::from(OwnedFd::from(child)))
        .spawn()
        .unwrap();
    let mut data = Vec::new();
    while !data.ends_with(b"watching") {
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
