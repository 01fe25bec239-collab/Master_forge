#![forbid(unsafe_code)]
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use mf_air::{Arena, SemDigest};
use mf_check::{
    Check, Context, Continuous, Evidence, Metric, Observation, Output, Policy, Population, Replay,
    Run, Tensor, Workload, check, consume,
};
use mf_types::{
    Bytes, ObjectType, RequestId,
    segment::{SegmentHandle, SegmentStore},
};
use std::{
    env,
    io::{self, BufRead, BufReader, Write},
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use support::{Fixture, LIMITS, open, sum};

const WRITER: &str = "MF_JOINED_WRITER";
const LIMIT: Bytes = Bytes::new(LIMITS.bytes as u64);

fn write_and_hold(path: &Path) -> ! {
    let (design, root, _) = sum(2, false);
    let mut arena = Arena::default();
    let id = arena.intern(&design, root).unwrap();
    let mut store = open(path, LIMIT);
    let sealed = arena.seal(id, RequestId::from_raw(1), &mut store).unwrap();
    let handle = sealed.handle();
    // Keep the writer open until the parent kills us. EOF means the parent died.
    println!("\nSEALED {} {}", handle.id(), handle.pin());
    io::stdout().flush().unwrap();
    io::stdin().read_line(&mut String::new()).unwrap();
    panic!("writer lost its parent before the kill");
}

fn kill_after_seal(path: &Path, bytes: &[u8]) -> SegmentHandle {
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--exact", "recover_and_check", "--nocapture"])
        .env(WRITER, path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Child::wait closes stdin, so retain the barrier separately through reap.
    let barrier = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(marker) = line.strip_prefix("SEALED ") {
                let _ = send.send(marker.to_owned());
                break;
            }
        }
    });
    let marker = receive.recv_timeout(Duration::from_secs(30));
    let killed = child.kill();
    let status = child.wait().unwrap();
    drop(barrier);
    reader.join().unwrap();
    killed.unwrap();
    assert_eq!(status.signal(), Some(9), "writer was not killed by SIGKILL");
    let marker = marker.expect("writer did not acknowledge a durable seal");
    let (id, pin) = marker.split_once(' ').unwrap();
    let expected = ObjectType::AIR_SEGMENT.id_of(bytes);
    assert_eq!(id, expected.to_hex());
    SegmentHandle::new(expected, pin.parse().unwrap())
}

fn check_numbers(subject: SemDigest) {
    let work = Workload {
        id: "sum".into(),
        op: "add".into(),
        t: 1,
        d: 1,
        c: 1,
        dtype: "float32".into(),
        device: "cpu".into(),
        implementation: "add".into(),
        population: [("sigma".into(), Population::Number(1.))].into(),
    };
    let output = Output::Continuous(Continuous {
        name: "total".into(),
        reference_dtype: work.dtype.clone(),
        candidate_dtype: work.dtype.clone(),
        shape: vec![1],
        expect_nonfinite: false,
        bound_id: None,
        checks: vec![Check::AccuracyTarget {
            metric: Metric::AbsoluteL2,
            threshold: 0.,
            units: "u".into(),
        }],
    });
    let policy = Policy::new("exact-sum", 1, vec![output]).unwrap();
    let tensor = |v: f32| Tensor::new("float32", vec![1], v.to_le_bytes().to_vec());
    for (attempt, value, local, verdict) in [
        (1, 3., "EmpiricallyValidated", "Pass"),
        (2, 4., "Disproven", "Fail"),
    ] {
        let run = Run {
            subject: subject.to_hex(),
            workload: work.id.clone(),
            attempt,
            epoch: 1,
            seeds: vec![7],
            input: "one-plus-two".into(),
            reference: "cpu".into(),
            carry: "start".into(),
            provenance: "fixture".into(),
            evaluator: "v1".into(),
        };
        let reference = Observation::native(run.clone(), "total", tensor(3.));
        let candidate = Observation::native(run.clone(), "total", tensor(value));
        let mut evidence = Evidence::new(run.clone(), "total");
        evidence.witness = Some(Replay {
            id: "replay".into(),
            words: tensor(value),
        });
        let ctx = Context {
            run,
            evidence: vec![evidence],
        };
        let group = check(&[reference], &[candidate], &policy, &work, &ctx).unwrap();
        assert_eq!(group.len(), 1);
        assert_eq!(group[0].view().status(), local);
        assert_eq!(consume(&group, group.required()).status(), verdict);
    }
}

#[test]
fn recover_and_check() {
    if let Some(path) = env::var_os(WRITER) {
        let path = Path::new(&path);
        assert_eq!(path.parent(), Some(env::temp_dir().as_path()));
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("mf-joint-")
        );
        write_and_hold(path);
    }
    let dir = Fixture::new("joint");
    let (original, root, lock) = sum(2, false);
    let bytes = original.encode_segment(root).unwrap();
    let handle = kill_after_seal(&dir.0, &bytes);
    let mut store = open(&dir.0, LIMIT);
    let recovered = SegmentStore::read(&store, &handle).unwrap();
    assert_eq!(recovered, bytes);
    let mut arena = Arena::default();
    let id = arena.load(&recovered, handle.id(), &lock, LIMITS).unwrap();
    let digest = arena.se_root(id).unwrap();
    assert_eq!(digest, original.ordered(root).unwrap());
    assert_eq!(
        digest.to_hex(),
        "0ac2c4c589c1d7ccc316404d6f65ed0ca755de714b6632e30dd5d95ff4cc626b"
    );
    check_numbers(digest);

    let (copy, other, _) = sum(2, true);
    assert_ne!(original.rows()[root].links, copy.rows()[other].links);
    assert_eq!(copy.ordered(other).unwrap(), digest);
    let (changed, different, _) = sum(3, true);
    assert_ne!(changed.ordered(different).unwrap(), digest);
    SegmentStore::release(&mut store, handle).unwrap();
}
