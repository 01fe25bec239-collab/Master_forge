use super::super::{Limits, Origin, Tier, report::codec};
use super::{
    Action, CLEANUP, Facts, Handle, JobManifest, Meter, Output, Placed, Usage, UsageReport,
};
use mf_os::{POLL, Tree};
use mf_types::RequestId;
use mf_wire::{
    Frame, Message,
    record::{Assignment, Call, CallKind, Certainty, Control},
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const STDERR: usize = 64 << 10; // choice
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |d| d.as_millis().try_into().unwrap_or(u64::MAX))
}
struct Folder(PathBuf, bool);
impl Drop for Folder {
    fn drop(&mut self) {
        if self.1 {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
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
fn encode(body: Message, attempt: u64) -> io::Result<Vec<u8>> {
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
        || *blake3::Hasher::new()
            .update_reader(File::open(&job.program)?)?
            .finalize()
            .as_bytes()
            != pin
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
    let work = job
        .root
        .join(format!("{}-{}-{}", a.lease(), a.epoch(), a.attempt()));
    fs::DirBuilder::new().mode(0o700).create(&work)?;
    let folder = Folder(work.clone(), true);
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
fn read(socket: &mut UnixStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
    match socket.read(buf) {
        Ok(0) => Ok(None),
        Ok(n) => Ok(Some(n)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(Some(0))
        }
        Err(e) => Err(e),
    }
}
fn drain(tree: &mut Tree, report: &mut UsageReport, max: u64) -> io::Result<bool> {
    let mut buf = [0u8; STDERR];
    let mut eof = false;
    let until = Instant::now() + POLL;
    loop {
        let out = read(&mut tree.output, &mut buf)?;
        let n = out.unwrap_or_default();
        let kept = n.min(max.saturating_sub(report.output.raw().len() as u64) as usize);
        report.output.append(&buf[..kept]);
        report.usage.output = report.usage.output.saturating_add(n as u64);
        let err = read(&mut tree.error, &mut buf)?.unwrap_or_default();
        report
            .stderr
            .extend_from_slice(&buf[..err.min(STDERR - report.stderr.len())]);
        eof |= out.is_none();
        if n > kept || n + err == 0 || Instant::now() >= until {
            return Ok(eof);
        }
    }
}
impl Watch {
    fn watch(mut self, rx: mpsc::Receiver<Action>) -> UsageReport {
        let mut r = UsageReport {
            facts: Facts::new(self.a.attempt(), self.a.epoch(), now()),
            usage: Usage::default(),
            output: Output::default(),
            stderr: vec![],
            stop_sent: false,
            limit: None,
            reason: None,
        };
        let mut finish = false;
        let mut closed = false;
        let mut deadline = None;
        let mut index = 0;
        let mut offset = 0;
        loop {
            let tick = Instant::now();
            let mut failed = false;
            if let Ok(action) = rx.try_recv() {
                match action {
                    Action::Finish => finish = true,
                    Action::Stop(at) => deadline = Some(at),
                }
            }
            if deadline.is_none() || index == 0 {
                while let Some(frame) = self.frames.get(index) {
                    match self.tree.input.write(&frame[offset..]) {
                        Ok(0) => {
                            failed = true;
                            break;
                        }
                        Ok(n) => {
                            offset += n;
                            if offset == frame.len() {
                                offset = 0;
                                index += 1;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                    if deadline.is_some() || tick.elapsed() >= POLL {
                        break;
                    }
                }
            }
            if finish && !closed && index == self.frames.len() {
                failed |= self.tree.input.shutdown(Shutdown::Write).is_err();
                closed = true;
            }
            failed |= drain(&mut self.tree, &mut r, self.limits.output).is_err();
            let exited = self.tree.try_exit();
            let size = disk(&self.folder.0);
            failed |= size.is_err() || exited.is_err();
            let sample = r.usage.measure(
                &mut self.tree,
                self.start.elapsed(),
                size.unwrap_or_default(),
                r.usage.output,
            );
            if let Err(e) = sample
                && e.kind() != io::ErrorKind::WouldBlock
                && !matches!(self.tree.try_exit(), Ok(Some(_)))
            {
                failed = true
            }
            r.limit = self.limits.exceeded(&r.usage);
            if now() >= self.a.deadline_ms() {
                r.limit = Some(Meter::WallNanoseconds)
            }
            if deadline.is_some() {
                r.reason = Some("Stop requested")
            } else if r.limit.is_some() {
                r.reason = Some("Limit reached")
            } else if failed {
                r.reason = Some("Observation or transport failed")
            } else if let Ok(Some(success)) = exited {
                if !success || !closed {
                    r.reason = Some("Worker ended early")
                }
                break;
            }
            if r.reason.is_some() {
                break;
            }
            thread::sleep(POLL.saturating_sub(tick.elapsed()));
        }
        if r.reason.is_some() {
            r.output.fence();
            if !closed && index > 0 && offset == 0 {
                let stop = Call {
                    attempt: self.a.attempt,
                    sequence: Some(index as u64),
                    kind: Some(CallKind::Stop as i32),
                    ..Default::default()
                };
                if let Ok(bytes) = encode(Message::Call(stop), self.a.attempt()) {
                    r.stop_sent = self.tree.input.write_all(&bytes).is_ok();
                }
            }
        }
        let gone = self
            .tree
            .stop(deadline.unwrap_or_else(|| Instant::now() + CLEANUP));
        let eof = drain(&mut self.tree, &mut r, self.limits.output).unwrap_or(false);
        let at = now();
        r.facts.tree.at_ms = Some(at);
        r.facts.tree.certainty = Some(if gone {
            Certainty::Confirmed
        } else {
            Certainty::NotConfirmed
        } as i32);
        // An uncertain tree keeps the directory on hold. Never remove a reused path.
        self.folder.1 = false;
        if gone && fs::remove_dir_all(&self.folder.0).is_ok() {
            r.facts.mount.at_ms = Some(at);
            r.facts.mount.certainty = Some(Certainty::Confirmed as i32);
        } else {
            r.output.fence();
            r.reason.get_or_insert("Cleanup not confirmed");
        }
        if r.usage.output > self.limits.output {
            r.limit = Some(Meter::OutputBytes);
            r.reason = Some("Output limit reached")
        }
        if !eof || r.reason.is_some() || !r.output.matches_calls(self.a.attempt(), &self.calls) {
            r.output.fence();
            r.reason.get_or_insert("Missing or invalid worker final");
        }
        r
    }
}
