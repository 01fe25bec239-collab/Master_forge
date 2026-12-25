#![forbid(unsafe_code)]
//! What every worker program shares: the loop over records on standard input
//! and output, the work folder and the final record.
#[cfg(test)]
mod tests;

pub use mf_types::ObjectType;
use mf_types::{ObjectId, Reason};
pub use mf_wire::record::Call;
use mf_wire::{
    Codec, Frame, Message, StreamError,
    record::{
        Assignment, CallKind, Capture, Charge, Chunk, ExecReport, Final, Heartbeat, NamedObject,
        Outcome, Value, backend_fault,
    },
};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Answer {
    pub outputs: Vec<Value>,
    pub state: Vec<Value>,
    pub nonfinite: u64,
    /// New staged objects, keyed by logical name.
    pub blobs: Vec<(String, Vec<u8>)>,
}
/// What ran the design. Each text is one line of at most [`mf_wire::MAX_TEXT`]
/// bytes without a control character, and the loop refuses any other. That
/// neither one holds a local path, a user name or a host name is the duty of the
/// worker. The loop cannot tell a path from a device name with a slash.
pub struct Backend {
    pub device: String,
    pub version: String,
}
/// Load returns the exact input names for the design. Run receives one
/// repeat at a time. An operation error belongs to that capture.
pub trait Worker {
    /// The object type of the design. The loop checks the bytes under it.
    const ARTIFACT: ObjectType;
    fn load(&mut self, bytes: &[u8]) -> Result<Vec<String>, String>;
    fn run(&mut self, call: &Call, repeat: u32) -> Result<Answer, String>;
    fn unload(&mut self);
    fn used(&self) -> Vec<Charge> {
        vec![]
    }
    /// Only a worker that knows both names them. Otherwise the report has none.
    fn backend(&self) -> Option<Backend> {
        None
    }
}

impl Backend {
    /// Why no report can hold these texts, with the name of the wrong one.
    fn fault(&self) -> Option<String> {
        let texts = [("device", &self.device), ("version", &self.version)];
        texts.into_iter().find_map(|(field, text)| {
            let why = match backend_fault(text)? {
                Reason::Missing => "is empty".into(),
                Reason::Size => format!("is longer than {} bytes", mf_wire::MAX_TEXT),
                _ => "holds a control character or a line break".into(),
            };
            Some(format!("The backend {field} {why}"))
        })
    }
}

/// The last finished case, until a report tells of it. The loop measures only
/// what holds for every worker. The peak of memory is missing, because nothing
/// here measures it.
struct Case {
    case: u64,
    repeats: u32,
    /// Sum over the captures as they were sent. `None` if it has no such number.
    nonfinite: Option<u64>,
    wall: Duration,
    /// The time of each repeat. `None` if one of them was refused.
    times: Option<Vec<Duration>>,
}
impl Case {
    /// A time that fits no field is not reported, and the report is whole or
    /// missing.
    fn report(self, backend: Option<Backend>) -> Option<ExecReport> {
        let (device, backend_version) = backend.map(|b| (b.device, b.version)).unzip();
        let (median_half_ns, p95_ns) = match self.times {
            Some(times) => Some(middle_and_p95(times)?).unzip(),
            None => (None, None),
        };
        Some(ExecReport {
            case: Some(self.case),
            repeats: Some(self.repeats),
            nonfinite: Some(self.nonfinite?),
            wall_ns: Some(nanoseconds(self.wall)?),
            median_half_ns,
            p95_ns,
            device,
            backend_version,
            ..Default::default()
        })
    }
}
fn nanoseconds(time: Duration) -> Option<u64> {
    time.as_nanos().try_into().ok()
}
/// Twice the median, and the time at the nearest rank of 95 in 100. The median
/// of an even count is the mean of the two middle times.
fn middle_and_p95(mut times: Vec<Duration>) -> Option<(u64, u64)> {
    times.sort_unstable();
    let n = times.len();
    let low = nanoseconds(*times.get(n.checked_sub(1)? / 2)?)?;
    let high = nanoseconds(times[n / 2])?;
    let rank = n.checked_mul(95)?.div_ceil(100);
    Some((low.checked_add(high)?, nanoseconds(times[rank - 1])?))
}

fn object(dir: &Path, a: &Assignment, kind: ObjectType, id: &[u8]) -> io::Result<Vec<u8>> {
    let denied = io::ErrorKind::PermissionDenied;
    let input = a.inputs.iter().find(|i| i.object() == id).ok_or(denied)?;
    let id = ObjectId::from_bytes(id.try_into().map_err(|_| denied)?);
    let path = dir.join(id.to_hex());
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_file() || meta.len() != input.length() {
        return Err(denied.into());
    }
    let mut bytes = vec![];
    File::open(path)?
        .take(input.length())
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != input.length() || kind.id_of(&bytes) != id {
        return Err(denied.into());
    }
    Ok(bytes)
}

pub fn serve<W: Worker>(
    input: &mut impl Read,
    out: &mut impl Write,
    dir: &Path,
    worker: &mut W,
) -> Result<(), StreamError> {
    let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS])
        .map_err(StreamError::Refused)?;
    let Some(Frame {
        request,
        body: Message::Assignment(a),
    }) = codec.receive(input)?
    else {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    };
    let mut seq = 1;
    let mut next = 1;
    let mut case = 0;
    let mut outputs: Vec<NamedObject> = vec![];
    let mut loaded = None;
    let mut last: Option<Case> = None;
    let mut send = |body| codec.send(out, Frame { request, body });
    let (outcome, reason) = 'calls: loop {
        let c = match codec.receive(input) {
            Ok(None) => break (Outcome::Complete, None),
            Ok(Some(Frame {
                body: Message::Call(c),
                ..
            })) if c.attempt == a.attempt && c.sequence() == next => c,
            Err(StreamError::Cut | StreamError::Io(_)) => {
                break (Outcome::Failed, Some("Interrupted input".into()));
            }
            _ => break (Outcome::Refused, Some("Invalid call or sequence".into())),
        };
        next += 1;
        let refuse = |s: &str| (Outcome::Refused, Some(s.to_string()));
        match c.kind() {
            CallKind::Stop => break (Outcome::Stopped, Some("Stop requested".into())),
            CallKind::Report => {
                let backend = worker.backend();
                if let Some(why) = backend.as_ref().and_then(Backend::fault) {
                    break refuse(&why);
                }
                match send(Message::Heartbeat(Heartbeat {
                    attempt: a.attempt,
                    sequence: Some(seq),
                    used: worker.used(),
                    report: last.take().and_then(|case| case.report(backend)),
                })) {
                    // Nothing of a refused record was written.
                    Err(StreamError::Refused(reason)) => break refuse(&reason.to_string()),
                    other => other?,
                }
                seq += 1;
            }
            CallKind::Unload => {
                worker.unload();
                loaded = None;
            }
            CallKind::Load => {
                if loaded.is_some() {
                    break refuse("AlreadyLoaded");
                }
                let Ok(bytes) = object(dir, &a, W::ARTIFACT, c.artifact()) else {
                    break refuse("Input unavailable or changed");
                };
                let names = match worker.load(&bytes) {
                    Ok(n) => n,
                    Err(s) => break refuse(&s),
                };
                let unique: BTreeSet<_> = names.iter().cloned().collect();
                if unique.len() != names.len() {
                    break refuse("Repeated input name");
                }
                loaded = Some((c.artifact.clone(), unique));
            }
            CallKind::Run => {
                let Some((design, names)) = &loaded else {
                    break refuse("NotLoaded");
                };
                if c.repeats() == 0 {
                    break refuse("ZeroRepeats");
                }
                if c.inputs
                    .iter()
                    .map(|v| v.name().to_owned())
                    .collect::<BTreeSet<_>>()
                    != *names
                {
                    break refuse("Invalid inputs");
                }
                let begin = Instant::now();
                let mut wall = Duration::ZERO;
                let mut nonfinite = Some(0u64);
                let mut times = Some(vec![]);
                for repeat in 0..c.repeats() {
                    let empty = || Capture {
                        attempt: a.attempt,
                        sequence: Some(seq),
                        design: design.clone(),
                        case: Some(case),
                        repeat: Some(repeat),
                        seed: c.seed,
                        nonfinite: Some(0),
                        ..Default::default()
                    };
                    let mut capture = empty();
                    let mut blobs = vec![];
                    let start = Instant::now();
                    let result = worker.run(&c, repeat);
                    let end = Instant::now();
                    wall = end - begin;
                    match result {
                        Err(s) if s == "WrongArithmetic" => {
                            break 'calls (Outcome::Failed, Some(s));
                        }
                        Err(s)
                            if matches!(
                                s.as_str(),
                                "NotLoaded" | "AlreadyLoaded" | "ZeroRepeats"
                            ) =>
                        {
                            break 'calls refuse(&s);
                        }
                        Err(s) => {
                            capture.refusal = Some(s);
                            times = None;
                        }
                        Ok(answer) => {
                            capture.outputs = answer.outputs;
                            capture.state = answer.state;
                            capture.nonfinite = Some(answer.nonfinite);
                            blobs = answer.blobs;
                        }
                    }
                    let names: BTreeSet<_> = capture.outputs.iter().map(Value::name).collect();
                    if names.len() != capture.outputs.len() {
                        break 'calls refuse(&Reason::Duplicate.to_string());
                    }
                    if !(0..names.len()).all(|i| names.contains(format!("out.{i}").as_str()))
                        || capture.state.iter().any(|v| {
                            !v.name()
                                .strip_prefix("state.")
                                .is_some_and(|s| !s.is_empty())
                        })
                    {
                        break 'calls refuse("Invalid output or state name");
                    }
                    let count = capture.nonfinite();
                    // Count also covers nested fields such as a value's shape.
                    let too_many_values = capture.outputs.len() > mf_wire::MAX_OBJECTS
                        || capture.state.len() > mf_wire::MAX_OBJECTS;
                    match send(Message::Capture(capture)) {
                        Err(StreamError::Refused(reason))
                            if reason == Reason::Size
                                || (reason == Reason::Count && too_many_values) =>
                        {
                            // The codec checks the full record before writing any bytes.
                            blobs.clear();
                            times = None;
                            send(Message::Capture(Capture {
                                refusal: Some("OutputTooLarge".into()),
                                ..empty()
                            }))?;
                        }
                        Err(StreamError::Refused(reason)) => {
                            break 'calls refuse(&reason.to_string());
                        }
                        other => {
                            other?;
                            nonfinite = nonfinite.and_then(|sum| sum.checked_add(count));
                        }
                    }
                    if let Some(times) = &mut times {
                        times.push(end - start);
                    }
                    seq += 1;
                    for (name, bytes) in blobs {
                        if outputs.len() >= mf_wire::MAX_OBJECTS
                            || name.is_empty()
                            || name.len() > mf_wire::MAX_TEXT
                            || outputs.iter().any(|v| v.name() == name)
                        {
                            break 'calls refuse("Invalid output name or count");
                        }
                        let id = ObjectType::BLOB.id_of(&bytes);
                        let path = dir.join(id.to_hex());
                        if stage(&path, &bytes).is_err() {
                            break 'calls (Outcome::Failed, Some("Could not stage output".into()));
                        }
                        let mut offset = 0;
                        for part in bytes.chunks(mf_wire::MAX_PART_BYTES) {
                            send(Message::Chunk(Chunk {
                                attempt: a.attempt,
                                sequence: Some(seq),
                                name: Some(name.clone()),
                                offset: Some(offset),
                                data: Some(part.to_vec()),
                            }))?;
                            offset += part.len() as u64;
                            seq += 1;
                        }
                        outputs.push(NamedObject {
                            name: Some(name),
                            object: Some(id.as_bytes().to_vec()),
                            length: Some(bytes.len() as u64),
                        });
                    }
                }
                last = Some(Case {
                    case,
                    repeats: c.repeats(),
                    nonfinite,
                    wall,
                    times,
                });
                case += 1;
            }
            CallKind::Unspecified => break refuse("Unknown call"),
        }
    };
    if outcome != Outcome::Complete {
        outputs.clear()
    }
    send(Message::Final(Final {
        attempt: a.attempt,
        sequence: Some(seq),
        outcome: Some(outcome as i32),
        reason,
        outputs,
    }))
}
// Our supervisor uses a full-duplex socket for stdout. Its unused reverse
// direction stays open through normal stdin EOF, even during long calls.
// A cooperating worker must also join any children before exiting.
#[cfg(target_os = "macos")]
fn monitor_supervisor() -> io::Result<()> {
    use std::os::unix::fs::FileTypeExt;
    use std::os::{fd::AsFd, unix::net::UnixStream};
    let fd = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    if !fd.metadata()?.file_type().is_socket() {
        return Ok(());
    }
    let mut life = UnixStream::from(std::os::fd::OwnedFd::from(fd));
    std::thread::Builder::new().spawn(move || {
        let _ = life.read_exact(&mut [0]);
        std::process::exit(1);
    })?;
    Ok(())
}
pub fn stdio(worker: &mut impl Worker) -> Result<(), StreamError> {
    #[cfg(target_os = "macos")]
    monitor_supervisor()?;
    serve(
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
        Path::new("."),
        worker,
    )
}

fn stage(path: &Path, bytes: &[u8]) -> io::Result<()> {
    match File::create_new(path) {
        Ok(mut f) => {
            f.write_all(bytes)?;
            f.sync_all()
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let meta = fs::symlink_metadata(path)?;
            if meta.is_file() && meta.len() == bytes.len() as u64 && fs::read(path)? == bytes {
                Ok(())
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}
