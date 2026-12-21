use super::{Facts, Input, Output, Permit, Placed, Usage};
use mf_wire::record::{Assignment, Call, Meter};
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Instant,
};

/// Program and private parent directory come from the supervisor, never
/// from the assignment. The writer holds the package pin through launch.
pub struct JobManifest {
    pub program: PathBuf,
    pub root: PathBuf,
    pub assignment: Assignment,
    pub permit: Permit,
    pub inputs: Vec<Input>,
    pub calls: Vec<Call>,
}
#[derive(Debug)]
pub struct UsageReport {
    pub facts: Facts,
    pub usage: Usage,
    pub output: Output,
    pub stderr: Vec<u8>,
    pub stop_sent: bool,
    pub limit: Option<Meter>,
    pub reason: Option<&'static str>,
}
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // Only the Darwin watcher receives messages.
enum Action {
    Finish,
    Stop(Instant),
}
pub struct Handle {
    action: mpsc::Sender<Action>,
    watch: Option<thread::JoinHandle<UsageReport>>,
    work: PathBuf,
}
impl Handle {
    pub fn work_dir(&self) -> &Path {
        &self.work
    }
    fn join(mut self, action: Action) -> io::Result<UsageReport> {
        let _ = self.action.send(action);
        self.watch
            .take()
            .unwrap()
            .join()
            .map_err(|_| io::Error::other("supervisor interrupted, retain all holds"))
    }
    pub fn stop(self, deadline: Instant) -> io::Result<UsageReport> {
        self.join(Action::Stop(deadline))
    }
    pub fn finish(self) -> io::Result<UsageReport> {
        self.join(Action::Finish)
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(w) = self.watch.take() {
            let _ = self.action.send(Action::Stop(Instant::now() + CLEANUP));
            let _ = w.join();
        }
    }
}
const CLEANUP: std::time::Duration = std::time::Duration::from_secs(5); // choice: confirmation deadline
pub fn run(job: JobManifest, placed: Placed, lease: u64) -> io::Result<UsageReport> {
    launch(job, placed, lease)?.finish()
}
pub fn launch(job: JobManifest, placed: Placed, lease: u64) -> io::Result<Handle> {
    spawn(job, placed, lease)
}
#[cfg(not(target_os = "macos"))]
pub fn spawn(_: JobManifest, _: Placed, _: u64) -> io::Result<Handle> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "macos")]
pub use mac::spawn;
#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
mod recovery;
#[cfg(target_os = "macos")]
pub use recovery::reconcile;
#[cfg(not(target_os = "macos"))]
pub fn reconcile(_: &Path, _: &Assignment) -> io::Result<Facts> {
    Err(io::ErrorKind::Unsupported.into())
}
