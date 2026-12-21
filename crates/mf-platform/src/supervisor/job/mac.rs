use super::super::{Limits, Origin, Tier, report::codec};
use super::{
    Action, CLEANUP, Facts, Handle, JobManifest, Meter, Output, Placed, Usage, UsageReport,
};
use mf_os::{POLL, Tree};
use mf_types::{ObjectIdHasher, ObjectType, RequestId};
use mf_wire::{
    Frame, Message,
    record::{Assignment, Call, CallKind, Certainty, Control},
};
#[cfg(test)]
use std::os::unix::net::UnixStream;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::Shutdown,
    path::Path,
    sync::mpsc,
    thread,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const STDERR: usize = 64 << 10; // choice
pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |d| d.as_millis().try_into().unwrap_or(u64::MAX))
}
use super::recovery::Folder;
#[cfg(test)]
use super::recovery::{reconcile, save_tree};
fn disk(dir: &Path) -> io::Result<u64> {
    let mut total = 0u64;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        total = total
            .checked_add(entry.metadata()?.len())
            .ok_or(io::ErrorKind::InvalidData)?;
    }
    Ok(total)
}
pub(super) fn encode(body: Message, attempt: u64) -> io::Result<Vec<u8>> {
    let mut bytes = vec![];
    codec()
        .send(
            &mut bytes,
            Frame {
                request: RequestId::from_raw(attempt.into()),
                body,
            },
        )
        .map_err(io::Error::other)?;
    Ok(bytes)
}
fn program_pin(program: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(program)?;
    let mut hasher = ObjectIdHasher::new(ObjectType::BLOB, file.metadata()?.len());
    let mut buf = [0; 8192];
    loop {
        let n = mf_os::retry_interrupted(|| file.read(&mut buf))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(*hasher.finish().map_err(io::Error::other)?.as_bytes())
}
pub fn spawn(job: JobManifest, placed: Placed, lease: u64) -> io::Result<Handle> {
    let a = job.assignment;
    let denied = io::ErrorKind::PermissionDenied;
    job.permit.validate(&a, now())?;
    let limits = Limits::from_assignment(&a)?;
    let Origin::Owned(pin) = placed.request.origin else {
        return Err(denied.into());
    };
    if placed.class() != Tier::Process
        || a.program() != pin
        || a.lease() != lease
        || a.needs.iter().any(|n| {
            !placed
                .request
                .needs
                .contains(&Control::try_from(*n).unwrap_or_default())
        })
        || !job.program.is_absolute()
        || !job.root.is_absolute()
        || !job.program.symlink_metadata()?.is_file()
        || program_pin(&job.program)? != pin
    {
        return Err(denied.into());
    }
    let mut frames = vec![encode(Message::Assignment(a.clone()), a.attempt())?];
    for (n, c) in job.calls.iter().enumerate() {
        if c.attempt != a.attempt
            || c.sequence() != n as u64 + 1
            || c.kind() == CallKind::Stop
            || (c.kind() == CallKind::Load && !a.inputs.iter().any(|i| i.object() == c.artifact()))
        {
            return Err(denied.into());
        }
        frames.push(encode(Message::Call(c.clone()), a.attempt())?);
    }
    let mut folder = Folder::prepare(&job.root, &a, &frames[0])?;
    let work = folder.work.clone();
    job.permit.stage(&a, job.inputs, &work)?;
    if disk(&work)? > limits.disk
        || limits.wall == 0
        || limits.processes == 0
        || limits.memory == 0
        || now() >= a.deadline_ms()
    {
        return Err(denied.into());
    }
    let env = a
        .settings
        .iter()
        .map(|s| (s.name(), s.value()))
        .collect::<Vec<_>>();
    let start = Instant::now();
    let tree = Tree::spawn(&job.program, &work, &[], &env)?;
    folder.hold = true;
    let (action, rx) = mpsc::channel();
    let state = Watch {
        tree,
        folder,
        a,
        limits,
        calls: job.calls,
        frames,
        start,
    };
    let watch = thread::Builder::new().spawn(move || state.watch(rx))?;
    Ok(Handle {
        action,
        watch: Some(watch),
        work,
    })
}

struct Watch {
    tree: Tree,
    folder: Folder,
    a: Assignment,
    limits: Limits,
    calls: Vec<Call>,
    frames: Vec<Vec<u8>>,
    start: Instant,
}

const COOPERATE: std::time::Duration = std::time::Duration::from_millis(100); // choice
impl UsageReport {
    fn new(attempt: u64, epoch: u64) -> Self {
        Self {
            facts: Facts::new(attempt, epoch, now()),
            usage: Usage::default(),
            output: Output::default(),
            stderr: vec![],
            stop_sent: false,
            limit: None,
            reason: None,
        }
    }
}
fn advance(
    bytes: &[u8],
    offset: &mut usize,
    mut write: impl FnMut(&[u8]) -> io::Result<usize>,
) -> io::Result<bool> {
    match mf_os::retry_interrupted(|| write(&bytes[*offset..])) {
        Ok(0) => Err(io::ErrorKind::WriteZero.into()),
        Ok(n) => {
            *offset += n;
            Ok(*offset == bytes.len())
        }
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
        Err(e) => Err(e),
    }
}
fn read(socket: &mut impl Read, buf: &mut [u8]) -> io::Result<Option<usize>> {
    match mf_os::retry_interrupted(|| socket.read(buf)) {
        Ok(n) => Ok(Some(n)),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e),
    }
}
#[derive(PartialEq)]
enum Drain {
    More,
    Open,
    Closed,
}
fn drain(
    out: &mut impl Read,
    err: &mut impl Read,
    r: &mut UsageReport,
    max: u64,
    until: Instant,
) -> io::Result<Drain> {
    let mut buf = [0u8; STDERR];
    loop {
        let stdout = read(out, &mut buf)?;
        let n = stdout.unwrap_or(0);
        let keep = n.min(max.saturating_sub(r.output.raw().len() as u64) as usize);
        r.output.append(&buf[..keep]);
        r.usage.output = r.usage.output.saturating_add(n as u64);
        let stderr = read(err, &mut buf)?;
        r.stderr
            .extend_from_slice(&buf[..stderr.unwrap_or(0).min(STDERR - r.stderr.len())]);
        if stdout == Some(0) && stderr == Some(0) {
            return Ok(Drain::Closed);
        }
        if n == 0 && stderr.unwrap_or(0) == 0 {
            return Ok(Drain::Open);
        }
        if Instant::now() >= until || n > keep {
            return Ok(Drain::More);
        }
    }
}
// Once all known processes are gone, an open writer means the tree is
// uncertain. Queued bytes, in contrast, must be drained through EOF.
fn finish_streams(
    out: &mut impl Read,
    err: &mut impl Read,
    r: &mut UsageReport,
    max: u64,
    deadline: Instant,
) -> bool {
    loop {
        match drain(out, err, r, max, deadline.min(Instant::now() + POLL)) {
            Ok(Drain::Closed) => return true,
            Ok(Drain::More) if Instant::now() < deadline => continue,
            _ => return false,
        }
    }
}

struct Monitor<'a> {
    limits: &'a Limits,
    work: &'a Path,
    start: Instant,
    expires: u64,
    report: UsageReport,
    stream_error: bool,
}
impl Monitor<'_> {
    fn observe(&mut self, tree: &mut Tree) -> bool {
        let r = &mut self.report;
        let drained = drain(
            &mut tree.output,
            &mut tree.error,
            r,
            self.limits.output,
            Instant::now() + POLL,
        );
        self.stream_error |= drained.is_err();
        let size = disk(self.work);
        let sample = r.usage.measure(
            tree,
            self.start.elapsed(),
            size.as_ref().copied().unwrap_or_default(),
            r.usage.output,
        );
        let failed = sample.is_err_and(|e| e.kind() != io::ErrorKind::WouldBlock)
            && !matches!(tree.try_exit(), Ok(Some(_)));
        if self.stream_error || failed || size.is_err() {
            r.reason.get_or_insert("Observation or transport failed");
        }
        self.check_limits();
        matches!(drained, Ok(Drain::Closed))
    }
    fn check_limits(&mut self) {
        let r = &mut self.report;
        r.limit = r.limit.or_else(|| self.limits.exceeded(&r.usage));
        if now() >= self.expires {
            r.limit.get_or_insert(Meter::WallNanoseconds);
        }
        if r.limit.is_some() {
            r.reason.get_or_insert("Limit reached");
        }
    }
}
impl Watch {
    fn watch(self, rx: mpsc::Receiver<Action>) -> UsageReport {
        self.watch_with_stop_clock(rx, Instant::now)
    }

    fn watch_with_stop_clock(
        mut self,
        rx: mpsc::Receiver<Action>,
        mut stop_now: impl FnMut() -> Instant,
    ) -> UsageReport {
        let mut monitor = Monitor {
            limits: &self.limits,
            work: &self.folder.work,
            start: self.start,
            expires: self.a.deadline_ms(),
            report: UsageReport::new(self.a.attempt(), self.a.epoch()),
            stream_error: false,
        };
        let mut finish = false;
        let mut closed = false;
        let mut deadline = None;
        let mut index = 0;
        let mut offset = 0;
        loop {
            let tick = Instant::now();
            if let Ok(action) = rx.try_recv() {
                match action {
                    Action::Finish => finish = true,
                    Action::Stop(at) => {
                        deadline = Some(at);
                        monitor.report.reason = Some("Stop requested");
                        break;
                    }
                }
            }
            if let Some(frame) = self.frames.get(index) {
                match advance(frame, &mut offset, |bytes| self.tree.input.write(bytes)) {
                    Ok(true) => {
                        offset = 0;
                        index += 1;
                    }
                    Ok(false) => {}
                    Err(_) => {
                        monitor.report.reason = Some("Worker input failed");
                        break;
                    }
                }
            }
            if finish && !closed && index == self.frames.len() {
                if self.tree.input.shutdown(Shutdown::Write).is_err() {
                    monitor.report.reason = Some("Worker input shutdown failed");
                    break;
                }
                closed = true;
            }
            let exit = self.tree.try_exit();
            monitor.observe(&mut self.tree);
            match exit {
                Ok(Some(success)) => {
                    if !success || !closed {
                        monitor.report.reason.get_or_insert("Worker ended early");
                    }
                    break;
                }
                Err(_) => {
                    monitor
                        .report
                        .reason
                        .get_or_insert("Cannot confirm worker exit");
                    break;
                }
                Ok(None) => {}
            }
            if monitor.report.reason.is_some() {
                break;
            }
            if index == self.frames.len() || offset != 0 {
                thread::sleep(POLL.saturating_sub(tick.elapsed()));
            }
        }
        let deadline = deadline.unwrap_or_else(|| Instant::now() + CLEANUP);
        if monitor.report.reason.is_some() {
            monitor.report.output.fence();
            if !closed {
                // Finish only the assignment or an already started frame. Never
                // issue another queued call after the stop request.
                let partial = index == 0 || offset > 0;
                let seq = index + usize::from(partial);
                let stop = Call {
                    attempt: self.a.attempt,
                    sequence: Some(seq as u64),
                    kind: Some(CallKind::Stop as i32),
                    ..Default::default()
                };
                if let Ok(bytes) = encode(Message::Call(stop), self.a.attempt()) {
                    let until = deadline.min(stop_now() + COOPERATE);
                    while stop_now() < until {
                        if !monitor.report.stop_sent {
                            let pending = if index < seq {
                                &self.frames[index]
                            } else {
                                &bytes
                            };
                            match advance(pending, &mut offset, |b| self.tree.input.write(b)) {
                                Ok(true) if index < seq => {
                                    index += 1;
                                    offset = 0;
                                    continue;
                                }
                                Ok(true) => monitor.report.stop_sent = true,
                                Ok(false) => {}
                                Err(_) => break,
                            }
                        }
                        if monitor.observe(&mut self.tree)
                            || !matches!(self.tree.try_exit(), Ok(None))
                        {
                            break;
                        }
                        thread::sleep(POLL.min(until.saturating_duration_since(stop_now())));
                    }
                }
            }
        }
        let stopped = self.tree.stop_observing(deadline, |tree| {
            monitor.observe(tree);
        });
        let eof = finish_streams(
            &mut self.tree.output,
            &mut self.tree.error,
            &mut monitor.report,
            self.limits.output,
            deadline,
        );
        let gone = stopped && eof && !monitor.stream_error;
        monitor.report.usage.wall = self
            .start
            .elapsed()
            .as_nanos()
            .try_into()
            .unwrap_or(u64::MAX);
        if let Ok(bytes) = disk(&self.folder.work) {
            monitor.report.usage.disk = monitor.report.usage.disk.max(bytes);
        } else {
            monitor
                .report
                .reason
                .get_or_insert("Final disk reading failed");
        }
        monitor.check_limits();
        let mut r = monitor.report;
        r.facts.tree.at_ms = Some(now());
        r.facts.tree.certainty = Some(if gone {
            Certainty::Confirmed
        } else {
            Certainty::NotConfirmed
        } as i32);
        if gone && self.folder.cleanup(&r.facts.tree).is_ok() {
            r.facts.mount.at_ms = Some(now());
            r.facts.mount.certainty = Some(Certainty::Confirmed as i32);
        } else {
            r.reason.get_or_insert("Cleanup not confirmed");
        }
        if r.reason.is_some() || !r.output.matches_calls(self.a.attempt(), &self.calls) {
            r.output.fence();
            r.reason.get_or_insert("Missing or invalid worker final");
        }
        r
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn open_stream_holds_attempt() {
        let (mut parent, child) = UnixStream::pair().unwrap();
        parent.set_nonblocking(true).unwrap();
        let (mut err, other) = UnixStream::pair().unwrap();
        err.set_nonblocking(true).unwrap();
        drop(other);
        let mut r = UsageReport::new(1, 3);
        assert!(!finish_streams(
            &mut parent,
            &mut err,
            &mut r,
            4096,
            Instant::now() + CLEANUP
        ));
        drop(child);
    }
    #[test]
    fn drain_queued_data() {
        let (mut parent, mut child) = UnixStream::pair().unwrap();
        let (mut err, other) = UnixStream::pair().unwrap();
        parent.set_nonblocking(true).unwrap();
        err.set_nonblocking(true).unwrap();
        drop(other);
        child.write_all(b"complete").unwrap();
        drop(child);
        let mut r = UsageReport::new(1, 3);
        assert!(finish_streams(
            &mut parent,
            &mut err,
            &mut r,
            4096,
            Instant::now() + CLEANUP
        ));
        assert_eq!(r.output.raw(), b"complete");
    }
    #[test]
    fn multiple_drain_passes() {
        struct Slow(&'static [u8]);
        impl Read for Slow {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Ok(0);
                }
                thread::sleep(POLL);
                self.0.read(&mut buf[..1])
            }
        }
        let mut r = UsageReport::new(1, 3);
        assert!(finish_streams(
            &mut Slow(b"payload"),
            &mut io::empty(),
            &mut r,
            4096,
            Instant::now() + CLEANUP
        ));
        assert_eq!(r.output.raw(), b"payload");
        let mut broken = io::repeat(1).take(1);
        assert!(!finish_streams(
            &mut broken,
            &mut io::empty(),
            &mut r,
            0,
            Instant::now()
        ));
    }
    #[test]
    fn stop_retries() {
        let mut n = 0;
        let mut offset = 0;
        let mut data = vec![];
        while !advance(b"stop", &mut offset, |b| {
            n += 1;
            match n {
                1 => Err(io::ErrorKind::Interrupted.into()),
                3 => Err(io::ErrorKind::WouldBlock.into()),
                _ => {
                    data.push(b[0]);
                    Ok(1)
                }
            }
        })
        .unwrap()
        {
            assert!(n < 9)
        }
        assert_eq!(data, b"stop");
    }
}

#[cfg(test)]
#[test]
fn restart_holds_uncertain_attempt() {
    let root = std::env::current_dir()
        .unwrap()
        .join("../../target")
        .join(format!("restart-{}", std::process::id()));
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    fs::create_dir(&root).unwrap();
    let a = Assignment {
        attempt: Some(41),
        epoch: Some(3),
        lease: Some(12),
        grant: Some(vec![1; 16]),
        program: Some(vec![1; 32]),
        deadline_ms: Some(u64::MAX),
        ..Default::default()
    };
    let bytes = encode(Message::Assignment(a.clone()), a.attempt()).unwrap();
    let mut dir = Folder::prepare(&root, &a, &bytes).unwrap();
    dir.hold = true;
    let path = dir.work.clone();
    assert!(reconcile(&root, &a).is_err());
    drop(dir);
    // A concurrent spawn can briefly share the old file description until
    // close-on-exec. Wait for release without ever accepting a locked record.
    let deadline = Instant::now() + CLEANUP;
    let facts = loop {
        match reconcile(&root, &a) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(POLL)
            }
            result => break result.unwrap(),
        }
    };
    assert_eq!(facts.tree.certainty(), Certainty::Unknown);
    assert_eq!(facts.mount.certainty(), Certainty::Unknown);
    assert!(path.exists());
    assert_eq!(
        Folder::prepare(&root, &a, &bytes).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    let mut wrong = a.clone();
    wrong.program = Some(vec![2; 32]);
    assert!(reconcile(&root, &wrong).is_err());
    let mut tree = facts.tree;
    tree.certainty = Some(Certainty::Confirmed as i32);
    save_tree(path.parent().unwrap(), &tree).unwrap();
    assert_eq!(
        reconcile(&root, &a).unwrap().mount.certainty(),
        Certainty::Confirmed
    );
    assert!(!path.exists());
    fs::remove_dir(root).unwrap();
}

#[cfg(test)]
fn test_watch(name: &str, test: &str, env: &[(&str, &str)]) -> (std::path::PathBuf, Watch) {
    let root = std::env::current_dir()
        .unwrap()
        .join("../../target")
        .join(format!("{name}-{}", std::process::id()));
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    fs::create_dir(&root).unwrap();
    let a = Assignment {
        attempt: Some(33),
        epoch: Some(4),
        lease: Some(19),
        grant: Some(vec![1; 16]),
        program: Some(vec![1; 32]),
        deadline_ms: Some(u64::MAX),
        ..Default::default()
    };
    let bytes = encode(Message::Assignment(a.clone()), a.attempt()).unwrap();
    let mut folder = Folder::prepare(&root, &a, &bytes).unwrap();
    folder.hold = true;
    let exe = std::env::current_exe().unwrap();
    let tree = Tree::spawn(&exe, &folder.work, &["--exact", test], env).unwrap();
    let watch = Watch {
        tree,
        folder,
        a,
        limits: Limits {
            memory: u64::MAX,
            wall: u64::MAX,
            processes: 2,
            cpu: u64::MAX,
            disk: 1024,
            output: 4096,
        },
        calls: vec![],
        frames: vec![bytes],
        start: Instant::now(),
    };
    (root, watch)
}

#[cfg(test)]
#[test]
fn cooperative_stop_accounts_for_final() {
    use mf_wire::record::{Final, Outcome};
    let reply = Message::Final(Final {
        attempt: Some(33),
        sequence: Some(1),
        outcome: Some(Outcome::Stopped as i32),
        reason: Some("stopped".into()),
        outputs: vec![],
    });
    if std::env::var_os("MF_STOP_WORKER").is_some() {
        let mut input = std::io::stdin().lock();
        let assignment = codec().receive(&mut input).unwrap().unwrap();
        assert!(matches!(assignment.body, Message::Assignment(_)));
        let call = codec().receive(&mut input).unwrap().unwrap();
        assert!(
            matches!(call.body, Message::Call(c) if c.kind() == CallKind::Stop
            && c.attempt() == 33 && c.sequence() == 1)
        );
        fs::write("received", []).unwrap();
        while !Path::new("reply").exists() {
            thread::sleep(POLL);
        }
        fs::write("last", [1; 2048]).unwrap();
        codec()
            .send(
                &mut std::io::stdout(),
                Frame {
                    request: assignment.request,
                    body: reply,
                },
            )
            .unwrap();
        std::process::exit(0);
    }
    let (root, watch) = test_watch(
        "cooperate",
        "supervisor::job::mac::cooperative_stop_accounts_for_final",
        &[("MF_STOP_WORKER", "1")],
    );
    // Stop before the first poll. The worker must read the assignment and
    // Stop in order. Only EOF or exit should end the cooperative exchange.
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let deadline = start + CLEANUP;
    tx.send(Action::Stop(deadline)).unwrap();
    // Delay the reply to the last millisecond of the 100 ms window.
    // Real time bounds the test, but never determines the worker schedule.
    let work = watch.folder.work.clone();
    let mut last_poll = start;
    let mut elapsed = std::time::Duration::ZERO;
    let r = watch.watch_with_stop_clock(rx, || {
        last_poll = Instant::now();
        assert!(last_poll < deadline, "worker never closed its streams");
        if work.join("received").exists() && !work.join("reply").exists() {
            if elapsed.as_millis() == 99 {
                fs::write(work.join("reply"), []).unwrap();
            } else {
                elapsed = (elapsed + POLL).min(std::time::Duration::from_millis(99));
            }
        }
        start + elapsed
    });
    assert_eq!(elapsed.as_millis(), 99);
    assert!(u128::from(r.usage.wall) >= last_poll.duration_since(start).as_nanos());
    assert!(r.stop_sent, "{r:?}");
    assert!(
        r.output.raw().ends_with(&encode(reply, 33).unwrap()),
        "{r:?}"
    );
    assert!(!r.output.accepted(33));
    assert_eq!(r.reason, Some("Stop requested"));
    assert_eq!(r.limit, Some(Meter::DiskBytes));
    assert_eq!(r.usage.disk, 2048);
    assert_eq!(r.facts.tree.certainty(), Certainty::Confirmed);
    assert_eq!(r.facts.mount.certainty(), Certainty::Confirmed);
    fs::remove_dir(root).unwrap();
}

#[cfg(test)]
#[test]
fn short_parent_cannot_release_a_live_writer() {
    use std::{
        env,
        os::fd::OwnedFd,
        process::{Command, Stdio},
    };
    if env::var_os("MF_STREAM_HOLDER").is_some() {
        // The parent closes stdin on wait, after checking the held folder.
        assert_eq!(io::stdin().read(&mut [0]).unwrap(), 0);
        std::process::exit(0);
    }
    let (root, mut watch) = test_watch(
        "stream",
        "supervisor::job::mac::tests::drain_queued_data",
        &[],
    );
    let work = watch.folder.work.clone();
    let tree = &mut watch.tree;
    let deadline = Instant::now() + CLEANUP;
    while tree.try_exit().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        thread::sleep(POLL)
    }
    // Reproduce the socket state of an unobserved descendant deterministically:
    // a separately reaped, bounded helper still owns the worker's output.
    let (reader, writer) = UnixStream::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    tree.output = reader;
    let (input, _reader) = UnixStream::pair().unwrap();
    tree.input = input;
    let mut holder = Command::new(env::current_exe().unwrap())
        .env_clear()
        .env("MF_STREAM_HOLDER", "1")
        .args([
            "--exact",
            "supervisor::job::mac::short_parent_cannot_release_a_live_writer",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .spawn()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    tx.send(Action::Finish).unwrap();
    let r = watch.watch(rx);
    let held = work.exists();
    let alive = holder.try_wait().unwrap().is_none();
    assert!(holder.wait().unwrap().success());
    fs::remove_dir_all(root).unwrap();
    assert!(alive && held);
    assert_eq!(r.facts.tree.certainty(), Certainty::NotConfirmed);
    assert_eq!(r.facts.mount.certainty(), Certainty::Unknown);
    assert!(!r.output.accepted(33));
}

#[cfg(test)]
#[test]
fn unobserved_session_retains_folder() {
    let name = "supervisor::job::mac::unobserved_session_retains_folder";
    if let Ok(mode) = std::env::var("MF_ORPHAN") {
        let until = Instant::now() + CLEANUP;
        if mode == "leaf" {
            fs::write("ready", b"1").unwrap();
            while !Path::new("release").exists() && Instant::now() < until {
                thread::sleep(POLL);
            }
            fs::write("finished", b"1").unwrap();
            std::process::exit(0);
        }
        // A new Tree has a private session and closes all the old streams.
        let _nested = Tree::spawn(
            &std::env::current_exe().unwrap(),
            &std::env::current_dir().unwrap(),
            &["--exact", name],
            &[("MF_ORPHAN", "leaf")],
        )
        .unwrap();
        while !Path::new("ready").exists() {
            assert!(Instant::now() < until);
            thread::sleep(POLL);
        }
        std::process::exit(mode.parse().unwrap());
    }
    for status in ["0", "1"] {
        let (root, mut watch) = test_watch("orphan", name, &[("MF_ORPHAN", status)]);
        let work = watch.folder.work.clone();
        let until = Instant::now() + CLEANUP;
        while watch.tree.try_exit().unwrap().is_none() {
            assert!(Instant::now() < until);
            thread::sleep(POLL);
        }
        assert_eq!(watch.tree.try_exit().unwrap(), Some(status == "0"));
        let (tx, rx) = mpsc::channel();
        tx.send(Action::Finish).unwrap();
        let r = watch.watch(rx);
        assert_eq!(r.facts.tree.certainty(), Certainty::NotConfirmed, "{r:?}");
        assert_eq!(r.facts.mount.certainty(), Certainty::Unknown);
        assert!(work.join("ready").is_file() && !work.join("finished").exists());
        fs::write(work.join("release"), b"1").unwrap();
        while !work.join("finished").exists() {
            assert!(Instant::now() < until);
            thread::sleep(POLL);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
