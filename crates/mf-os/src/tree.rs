//! Darwin process observations for cooperating workers. A detached process
//! between samples is unobservable, so this is never a strong tree boundary.
use rustix::process::{self, Pid, Signal, WaitOptions};
use std::{
    collections::{HashMap, HashSet},
    ffi::CString,
    io::{self, Result},
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::Path,
    ptr, thread,
    time::{Duration, Instant},
};

pub const POLL: Duration = Duration::from_millis(20);
const GRACE: Duration = Duration::from_secs(2); // choice
const CLEANUP: Duration = Duration::from_secs(5); // choice: bounded cleanup on drop
// Darwin sys/spawn.h and sys/proc_info.h, absent from libc bindings.
const SETSID: i32 = 0x0400;
const GROUP: u32 = 2;
const CHILDREN: u32 = 6;

fn check(rc: i32) -> Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc))
    }
}
fn start(
    path: &Path,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    streams: &[UnixStream; 3],
) -> Result<Pid> {
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dir = CString::new(dir.as_os_str().as_encoded_bytes())?;
    let mut argv = vec![CString::new(path.as_os_str().as_encoded_bytes())?];
    for arg in args {
        argv.push(CString::new(*arg)?);
    }
    let vars = env
        .iter()
        .map(|(k, v)| CString::new(format!("{k}={v}")))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let pointers = |a: &[CString]| {
        a.iter()
            .map(|s| s.as_ptr().cast_mut())
            .chain([ptr::null_mut()])
            .collect::<Vec<_>>()
    };
    let av = pointers(&argv);
    let ev = pointers(&vars);
    let mut pid = 0;
    let mut actions = ptr::null_mut();
    let mut attr = ptr::null_mut();
    // SAFETY: Darwin opaque objects are initialized once, destroyed on each
    // return path. Strings, null terminated pointer arrays and socket owners
    // live through spawn. No Rust code runs in the child before exec.
    unsafe {
        check(libc::posix_spawnattr_init(&mut attr))?;
        let init = check(libc::posix_spawn_file_actions_init(&mut actions));
        let result = init.and_then(|_| {
            let result = (|| {
                check(libc::posix_spawnattr_setflags(
                    &mut attr,
                    (SETSID | libc::POSIX_SPAWN_CLOEXEC_DEFAULT | libc::POSIX_SPAWN_START_SUSPENDED)
                        as i16,
                ))?;
                check(libc::posix_spawn_file_actions_addchdir_np(
                    &mut actions,
                    dir.as_ptr(),
                ))?;
                for (target, s) in streams.iter().enumerate() {
                    if s.as_raw_fd() < 3 {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                    check(libc::posix_spawn_file_actions_adddup2(
                        &mut actions,
                        s.as_raw_fd(),
                        target as i32,
                    ))?;
                }
                check(libc::posix_spawn(
                    &mut pid,
                    argv[0].as_ptr(),
                    &actions,
                    &attr,
                    av.as_ptr(),
                    ev.as_ptr(),
                ))
            })();
            libc::posix_spawn_file_actions_destroy(&mut actions);
            result
        });
        libc::posix_spawnattr_destroy(&mut attr);
        result?;
    }
    Pid::from_raw(pid).ok_or(io::ErrorKind::InvalidData.into())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Identity {
    pid: Pid,
    start: (u64, u64),
}
impl Identity {
    pub fn pid(self) -> i32 {
        self.pid.as_raw_pid()
    }
    pub fn present(self) -> Result<bool> {
        Ok(info(self.pid)?.is_some_and(|(id, _, _)| id == self))
    }
}
fn record_size(actual: i32, expected: i32) -> Result<bool> {
    if actual > 0 && actual != expected {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(actual == expected)
}
fn info(pid: Pid) -> Result<Option<(Identity, u32, u32)>> {
    let mut data = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: the flavor matches the output layout. Read only a full record.
    let b = unsafe {
        *libc::__error() = 0;
        if !record_size(
            libc::proc_pidinfo(
                pid.as_raw_pid(),
                libc::PROC_PIDTBSDINFO,
                0,
                data.as_mut_ptr().cast(),
                size,
            ),
            size,
        )? {
            let err = io::Error::last_os_error();
            return match process::test_kill_process(pid) {
                Err(rustix::io::Errno::SRCH) => Ok(None),
                // Darwin can drop the BSD record before waitpid reaps a zombie.
                // This scan is not empty. Wait for an unambiguous observation.
                _ if err.raw_os_error() == Some(libc::ESRCH) => {
                    Err(io::ErrorKind::WouldBlock.into())
                }
                _ if err.raw_os_error() == Some(0) => Err(io::ErrorKind::InvalidData.into()),
                _ => Err(err),
            };
        }
        data.assume_init()
    };
    Ok(Some((
        Identity {
            pid,
            start: (b.pbi_start_tvsec, b.pbi_start_tvusec),
        },
        b.pbi_ppid,
        b.pbi_pgid,
    )))
}
// With the two fixed selectors, zero with cleared errno can mean an
// empty list. It cannot establish exit on its own. Recheck the group,
// the retained identities and the direct child on two consecutive scans.
fn list_size(n: i32, errno: i32) -> Result<usize> {
    if n <= 0 && errno != 0 {
        return Err(io::Error::from_raw_os_error(errno));
    }
    if n < 0 || !(n as usize).is_multiple_of(size_of::<i32>()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(n as usize / size_of::<i32>())
}
fn list(kind: u32, pid: Pid) -> Result<Vec<i32>> {
    const INITIAL: usize = 16; // choice: grow until the result fits
    let mut ids = vec![0i32; INITIAL];
    loop {
        let size =
            i32::try_from(size_of_val(ids.as_slice())).map_err(|_| io::ErrorKind::InvalidData)?;
        // SAFETY: the buffer holds size bytes of pid_t and remains live for the call.
        // __error returns this thread's writable errno cell.
        let (n, err) = unsafe {
            *libc::__error() = 0;
            let n =
                libc::proc_listpids(kind, pid.as_raw_pid() as u32, ids.as_mut_ptr().cast(), size);
            (n, *libc::__error())
        };
        let count = list_size(n, err)?;
        if n < size {
            ids.truncate(count);
            return Ok(ids);
        }
        ids.resize(ids.len() * 2, 0);
    }
}
fn cpu_ns(ticks: u128, status: i32, numer: u32, denom: u32) -> Result<u64> {
    if status != 0 {
        return Err(io::Error::other(format!(
            "mach_timebase_info returned kernel status {status}"
        )));
    }
    if denom == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(
        u64::try_from(ticks.saturating_mul(u128::from(numer)) / u128::from(denom))
            .unwrap_or(u64::MAX),
    )
}
#[allow(deprecated)] // libc exposes the Darwin timebase ABI without a new dependency.
fn usage(id: Identity) -> Result<(u64, u64, u64)> {
    let mut r = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
    let mut clock = libc::mach_timebase_info { numer: 0, denom: 0 };
    // SAFETY: the flavor selects the v0 layout behind the opaque buffer.
    // Both structures are local and only read after a successful fill.
    let (r, status) = unsafe {
        if libc::proc_pid_rusage(id.pid(), libc::RUSAGE_INFO_V0, r.as_mut_ptr().cast()) != 0 {
            return Err(io::Error::last_os_error());
        }
        (r.assume_init(), libc::mach_timebase_info(&mut clock))
    };
    let ticks = u128::from(r.ri_user_time) + u128::from(r.ri_system_time);
    Ok((
        r.ri_phys_footprint,
        r.ri_resident_size,
        cpu_ns(ticks, status, clock.numer, clock.denom)?,
    ))
}

#[derive(Default, Debug)]
pub struct Sample {
    pub processes: u64,
    pub footprint: u64,
    pub resident: u64,
    pub cpu_ns: u64,
}
#[derive(Default)]
struct EmptyScans(bool);
impl EmptyScans {
    fn confirmed(&mut self, clear: bool) -> bool {
        let previous = self.0;
        self.0 = clear;
        clear && previous
    }
}
fn wait(pid: Pid, options: WaitOptions) -> Result<Option<(Pid, process::WaitStatus)>> {
    crate::retry_interrupted(|| process::waitpid(Some(pid), options).map_err(Into::into))
}
pub struct Tree {
    killed: bool,
    root: Identity,
    known: HashMap<Identity, u64>,
    exit: Option<bool>,
    uncertain: bool,
    done: bool,
    pub input: UnixStream,
    pub output: UnixStream,
    pub error: UnixStream,
}
impl Tree {
    pub fn spawn(path: &Path, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Self> {
        let (input, i) = UnixStream::pair()?;
        let (output, o) = UnixStream::pair()?;
        let (error, e) = UnixStream::pair()?;
        for socket in [&input, &output, &error] {
            socket.set_nonblocking(true)?;
        }
        let pid = start(path, dir, args, env, &[i, o, e])?;
        let root = (|| {
            let (id, _, group) = info(pid)?.ok_or(io::ErrorKind::NotFound)?;
            if group != id.pid() as u32 || process::getsid(Some(pid))? != pid {
                return Err(io::Error::other("worker has no private group"));
            }
            process::kill_process(pid, Signal::CONT)?;
            Ok(id)
        })();
        let root = root.inspect_err(|_| {
            let _ = process::kill_process(pid, Signal::KILL);
            let _ = wait(pid, WaitOptions::empty());
        })?;
        Ok(Self {
            root,
            known: HashMap::from([(root, 0)]),
            exit: None,
            uncertain: false,
            done: false,
            killed: false,
            input,
            output,
            error,
        })
    }
    pub fn identities(&self) -> Vec<Identity> {
        self.known.keys().copied().collect()
    }
    pub fn try_exit(&mut self) -> Result<Option<bool>> {
        if self.exit.is_none()
            && let Some((_, status)) = wait(self.root.pid, WaitOptions::NOHANG)?
        {
            self.exit = Some(status.exit_status() == Some(0));
        }
        Ok(self.exit)
    }
    fn scan(&mut self) -> Result<HashSet<Identity>> {
        let mut todo = self.identities();
        let mut live = HashSet::new();
        if let Some((id, _, _)) = info(self.root.pid)?
            && id != self.root
        {
            return Err(io::Error::other("worker PID reused"));
        }
        for p in list(GROUP, self.root.pid)? {
            if let Some(pid) = Pid::from_raw(p)
                && let Some((id, _, group)) = info(pid)?
                && group == self.root.pid() as u32
            {
                todo.push(id);
            }
        }
        while let Some(id) = todo.pop() {
            if live.contains(&id) || !id.present()? {
                continue;
            }
            live.insert(id);
            self.known.entry(id).or_default();
            for p in list(CHILDREN, id.pid)? {
                if let Some(pid) = Pid::from_raw(p)
                    && let Some((child, parent, _)) = info(pid)?
                    && parent == id.pid() as u32
                    && id.present()?
                {
                    todo.push(child);
                }
            }
        }
        Ok(live)
    }
    fn observe(&mut self) -> Result<HashSet<Identity>> {
        self.scan()
            .inspect_err(|e| self.uncertain |= e.kind() != io::ErrorKind::WouldBlock)
    }
    pub fn sample(&mut self) -> Result<Sample> {
        let mut s = Sample::default();
        for id in self.observe()? {
            let r = usage(id);
            if !id.present()? {
                continue;
            }
            let (fp, rss, cpu) = r?;
            s.processes += 1;
            s.footprint = s.footprint.saturating_add(fp);
            s.resident = s.resident.saturating_add(rss);
            self.known.insert(id, cpu);
        }
        s.cpu_ns = self.known.values().fold(0u64, |n, c| n.saturating_add(*c));
        Ok(s)
    }
    fn signal(&mut self, sig: Signal) {
        if matches!(info(self.root.pid), Ok(None)) || self.root.present().unwrap_or(false) {
            let _ = process::kill_process_group(self.root.pid, sig);
        }
        for id in self.known.keys() {
            if id.present().unwrap_or(false) {
                let _ = process::kill_process(id.pid, sig);
            }
        }
    }
    pub fn stop(&mut self, deadline: Instant) -> bool {
        self.stop_observing(deadline, |_| {})
    }
    pub fn stop_observing(
        &mut self,
        deadline: Instant,
        mut observe: impl FnMut(&mut Self),
    ) -> bool {
        if self.done {
            return !self.uncertain;
        }
        let _ = self.observe();
        if !self.killed {
            self.signal(Signal::TERM);
        }
        let kill_at = Instant::now() + GRACE;
        let mut scans = EmptyScans::default();
        loop {
            let reaped = matches!(self.try_exit(), Ok(Some(_)));
            let clear = self.observe().is_ok_and(|p| p.is_empty())
                && reaped
                && process::test_kill_process_group(self.root.pid) == Err(rustix::io::Errno::SRCH);
            observe(self);
            if scans.confirmed(clear) {
                self.done = true;
                return !self.uncertain;
            }

            if Instant::now() >= kill_at || Instant::now() >= deadline {
                self.killed = true;
                self.signal(Signal::KILL);
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
        }
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        if !self.done && !self.killed {
            self.stop(Instant::now() + CLEANUP);
        }
        if self.killed && self.exit.is_none() {
            // Reap the direct child without restarting the caller's deadline.
            let pid = self.root.pid;
            let _ = thread::Builder::new().spawn(move || wait(pid, WaitOptions::empty()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    #[test]
    fn darwin_results() {
        assert_eq!(
            cpu_ns(1, 0, 1, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(cpu_ns(1, 5, 1, 1).unwrap_err().to_string().contains("5"));
        assert_eq!(cpu_ns(u128::from(u64::MAX) * 2, 0, 4, 1).unwrap(), u64::MAX);
        assert_eq!(
            record_size(1, 2).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            list_size(0, libc::EINVAL).unwrap_err().raw_os_error(),
            Some(libc::EINVAL)
        );
        assert_eq!(list_size(0, 0).unwrap(), 0);
        assert!(list_size(3, 0).is_err());
    }
    #[test]
    fn empty_twice() {
        let mut observations = EmptyScans::default();
        for (clear, want) in [(true, false), (false, false), (true, false), (true, true)] {
            assert_eq!(observations.confirmed(clear), want);
        }
    }
    #[test]
    fn environment_and_handles() {
        let key = "MF_TEST_CLOSED";
        if let Ok(fd) = std::env::var(key) {
            assert_eq!(std::env::vars_os().count(), 1);
            let fd = fd.parse::<i32>().unwrap();
            // SAFETY: F_GETFD only queries the descriptor number supplied by our parent.
            assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, -1);
            assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EBADF));
            return;
        }
        let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        let inheritable = rustix::io::dup(&file).unwrap();
        let fd = inheritable.as_raw_fd().to_string();
        let mut tree = Tree::spawn(
            &std::env::current_exe().unwrap(),
            &std::env::current_dir().unwrap(),
            &["--exact", "tree::tests::environment_and_handles"],
            &[(key, &fd)],
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while tree.try_exit().unwrap().is_none() && Instant::now() < deadline {
            thread::sleep(POLL)
        }
        assert_eq!(tree.try_exit().unwrap(), Some(true));
        assert!(tree.stop(deadline));
    }
    #[test]
    fn deadline_does_not_restart_grace() {
        let mut t = Tree::spawn(
            &std::env::current_exe().unwrap(),
            &std::env::current_dir().unwrap(),
            &["--exact", "tests::sleeper"],
            &[("SLEEPER", "yes")],
        )
        .unwrap();
        let pid = t.root.pid;
        assert!(!t.stop(Instant::now()));
        assert!(t.killed);
        drop(t);
        // A background reap may already have collected it.
        let until = Instant::now() + Duration::from_secs(2);
        while process::test_kill_process(pid).is_ok() && Instant::now() < until {
            thread::sleep(POLL)
        }
        assert_eq!(
            process::test_kill_process(pid),
            Err(rustix::io::Errno::SRCH)
        );
    }
}

#[cfg(test)]
#[test]
fn grace_samples_until_kill() {
    use std::{
        env, fs,
        io::{Read, Write},
    };
    if env::var_os("MF_GRACE").is_some() {
        // SAFETY: the isolated test child changes only its own TERM disposition.
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
        std::io::stdout().write_all(b"ready").unwrap();
        std::io::stdout().flush().unwrap();
        thread::sleep(Duration::from_millis(300));
        fs::write("late", b"shutdown").unwrap();
        thread::sleep(CLEANUP);
        return;
    }
    let dir = env::current_dir()
        .unwrap()
        .join("../../target")
        .join(format!("grace-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut t = Tree::spawn(
        &env::current_exe().unwrap(),
        &dir,
        &["--exact", "tree::grace_samples_until_kill"],
        &[("MF_GRACE", "yes")],
    )
    .unwrap();
    t.output.set_nonblocking(false).unwrap();
    t.output.set_read_timeout(Some(CLEANUP)).unwrap();
    let mut data = vec![];
    while !data.ends_with(b"ready") {
        let mut b = [0];
        t.output.read_exact(&mut b).unwrap();
        data.push(b[0]);
    }
    let mut saw = false;
    let start = Instant::now();
    let gone = t.stop_observing(start + CLEANUP, |tree| {
        if dir.join("late").exists() && tree.sample().is_ok_and(|s| s.processes == 1) {
            saw = true
        }
    });
    fs::remove_dir_all(dir).unwrap();
    assert!(saw && gone && t.killed && start.elapsed() >= GRACE);
}
