#![forbid(unsafe_code)]
#![cfg(target_os = "macos")]
//! The sealed subtraction through the real supervisor and the reference worker.
use mf_platform::supervisor::*;
use mf_types::{ObjectId, ObjectType};
use mf_wire::{Codec, Message, record::*};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const REPOSITORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn worker() -> PathBuf {
    // A test of this package may not depend on a worker, so build it by name.
    // Use the profile of this test, which names its folder. Only the folder of
    // the dev profile has another name.
    let tests = std::env::current_exe().unwrap();
    let folder = tests.ancestors().nth(2).unwrap();
    let target = folder.parent().unwrap();
    let profile = match folder.file_name().unwrap().to_str().unwrap() {
        "debug" => "dev",
        name => name,
    };
    let built = Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
        .args(["build", "-p", "mf-reference", "--offline", "--locked"])
        .args(["--profile", profile])
        .args(["--message-format", "json-render-diagnostics"])
        .arg("--target-dir")
        .arg(target)
        .current_dir(REPOSITORY)
        .stderr(std::process::Stdio::inherit())
        .output()
        .unwrap();
    assert!(built.status.success());
    let messages = String::from_utf8(built.stdout).unwrap();
    let program = messages
        .lines()
        .filter_map(|line| line.split_once("\"executable\":\"")?.1.split_once('"'))
        .map(|(path, _)| PathBuf::from(path))
        .next_back()
        .expect("the build names its program");
    assert_eq!(program, folder.join("mf-reference"));
    program
}

fn value(name: &str, x: f32) -> Value {
    Value {
        name: Some(name.into()),
        element: Some(ElementType::F32 as i32),
        shape: vec![1, 2],
        words: Some(x.to_le_bytes().repeat(2)),
    }
}

fn job(program: &Path, root: &Path, id: ObjectId, kind: ObjectType) -> JobManifest {
    let source = Path::new(REPOSITORY).join("workers/reference/tests/sub.air");
    let length = fs::metadata(&source).unwrap().len();
    let object = id.as_bytes().to_vec();
    let grant = Some(vec![1; 16]);
    let call = |sequence, kind: CallKind| Call {
        attempt: Some(1),
        sequence: Some(sequence),
        kind: Some(kind as i32),
        ..Default::default()
    };
    JobManifest {
        program: program.into(),
        root: root.into(),
        permit: Permit {
            grant: Grant {
                grant: grant.clone(),
                project: Some(4),
                rights: vec![Right::Read as i32, Right::Execute as i32],
                objects: vec![object.clone()],
                expires_ms: Some(u64::MAX),
                generation: Some(2),
                byte_quota: Some(length),
                ..Default::default()
            },
            lease: Lease {
                grant: grant.clone(),
                lease: Some(12),
                epoch: Some(3),
                expires_ms: Some(u64::MAX),
                node: Some(7),
            },
            project: 4,
            generation: 2,
            settings: vec![],
        },
        inputs: vec![Input {
            id,
            kind,
            file: mf_os::ReadHandle::new(File::open(source).unwrap()).unwrap(),
        }],
        calls: vec![
            Call {
                artifact: Some(object.clone()),
                ..call(1, CallKind::Load)
            },
            Call {
                seed: Some(9),
                repeats: Some(1),
                inputs: vec![value("input.0", 0.5), value("weight.1", 0.25)],
                ..call(2, CallKind::Run)
            },
        ],
        assignment: Assignment {
            attempt: Some(1),
            epoch: Some(3),
            lease: Some(12),
            grant,
            program: Some(pin(program).to_vec()),
            inputs: vec![NamedObject {
                name: Some("design".into()),
                object: Some(object),
                length: Some(length),
            }],
            limits: [
                (Meter::WallNanoseconds, 20_000_000_000),
                (Meter::Processes, 1),
                (Meter::MemoryBytes, 256 << 20),
                (Meter::DiskBytes, 1 << 20),
                (Meter::OutputBytes, 1 << 16),
            ]
            .map(|(meter, amount)| Charge {
                meter: Some(meter as i32),
                amount: Some(amount),
            })
            .into(),
            deadline_ms: Some(u64::MAX),
            ..Default::default()
        },
    }
}
fn pin(program: &Path) -> [u8; 32] {
    *ObjectType::BLOB
        .id_of(&fs::read(program).unwrap())
        .as_bytes()
}
fn replies(raw: &[u8]) -> Vec<Message> {
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS]).unwrap();
    let mut input = raw;
    std::iter::from_fn(|| codec.receive(&mut input).unwrap().map(|frame| frame.body)).collect()
}

#[test]
fn sealed_design_keeps_its_type_up_to_the_worker() {
    let program = worker();
    let root = program
        .parent()
        .unwrap()
        .join(format!("typed-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let design = fs::read(Path::new(REPOSITORY).join("workers/reference/tests/sub.air")).unwrap();
    let placed = || {
        place(PlacementRequest {
            tier: Tier::Process,
            origin: Origin::Owned(pin(&program)),
            needs: vec![],
        })
        .unwrap()
    };
    let run = |id, kind| run(job(&program, &root, id, kind), placed(), 12);
    let segment = ObjectType::AIR_SEGMENT.id_of(&design);
    let started = Instant::now();
    let report = run(segment, ObjectType::AIR_SEGMENT).unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(report.output.accepted(1), "{report:?}");
    let messages = replies(report.output.raw());
    let [Message::Capture(capture), Message::Final(last)] = messages.as_slice() else {
        panic!("{messages:?}")
    };
    assert_eq!(capture.design(), segment.as_bytes());
    assert_eq!(capture.outputs[0].words(), 0.25f64.to_le_bytes().repeat(2));
    assert_eq!(last.outcome(), Outcome::Complete);

    // The supervisor refuses these bytes under another type.
    for kind in [ObjectType::BLOB, ObjectType::MANIFEST] {
        assert_eq!(
            run(segment, kind).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }
    // Correctly staged as a blob, the worker still loads no design from it.
    let report = run(ObjectType::BLOB.id_of(&design), ObjectType::BLOB).unwrap();
    let messages = replies(report.output.raw());
    assert!(
        matches!(messages.as_slice(), [Message::Final(f)]
            if f.outcome() == Outcome::Refused && f.reason() == "InvalidArtifact"),
        "{messages:?}"
    );
    fs::remove_dir_all(root).unwrap();
}
