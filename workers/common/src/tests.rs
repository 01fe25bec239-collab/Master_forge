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
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS]).unwrap();
    let id = ObjectType::BLOB.id_of(b"abc");
    let dir = std::env::current_dir()
        .unwrap()
        .join("../../target")
        .join(format!("loop-{}-{kinds:?}", std::process::id()));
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
        let c = Call {
            attempt: Some(41),
            sequence: Some(n as u64 + 1),
            kind: Some(k as i32),
            artifact: (k == CallKind::Load).then(|| id.as_bytes().to_vec()),
            seed: (k == CallKind::Run).then_some(8),
            repeats: (k == CallKind::Run).then_some(2),
            ..Default::default()
        };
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
    serve(&mut bytes.as_slice(), &mut out, &dir, &mut Echo).unwrap();
    if kinds.contains(&CallKind::Load) && kinds.contains(&CallKind::Run) {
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
