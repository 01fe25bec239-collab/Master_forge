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
fn info(pid: Pid) -> Result<Option<(Identity, u32, u32)>> {
    let mut data = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: the flavor matches the output layout. Read only a full record.
    let b = unsafe {
        if libc::proc_pidinfo(
            pid.as_raw_pid(),
            libc::PROC_PIDTBSDINFO,
            0,
            data.as_mut_ptr().cast(),
            size,
        ) != size
        {
            let err = io::Error::last_os_error();
            return match process::test_kill_process(pid) {
                Err(rustix::io::Errno::SRCH) => Ok(None),
                // Darwin can drop the BSD record before waitpid reaps a zombie.
                // This scan is not empty. Wait for an unambiguous observation.
                _ if err.raw_os_error() == Some(libc::ESRCH) => {
                    Err(io::ErrorKind::WouldBlock.into())
                }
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
fn list(kind: u32, pid: Pid) -> Result<Vec<i32>> {
    const INITIAL: usize = 16; // choice: grow until the result fits
    let mut ids = vec![0i32; INITIAL];
    loop {
        let size =
            i32::try_from(size_of_val(ids.as_slice())).map_err(|_| io::ErrorKind::InvalidData)?;
        // SAFETY: the buffer holds size bytes of pid_t and remains live for the call.
        let n = unsafe {
            libc::proc_listpids(kind, pid.as_raw_pid() as u32, ids.as_mut_ptr().cast(), size)
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n < size {
            ids.truncate(n as usize / size_of::<i32>());
            return Ok(ids);
        }
        ids.resize(ids.len() * 2, 0);
    }
}
#[allow(deprecated)] // libc exposes the Darwin timebase ABI without a new dependency.
fn usage(id: Identity) -> Result<(u64, u64, u64)> {
    let mut r = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
    let mut clock = libc::mach_timebase_info { numer: 0, denom: 0 };
    // SAFETY: the flavor selects the v0 layout behind the opaque buffer.
    // Both structures are local and only read after a successful fill.
    let r = unsafe {
        if libc::proc_pid_rusage(id.pid(), libc::RUSAGE_INFO_V0, r.as_mut_ptr().cast()) != 0
            || libc::mach_timebase_info(&mut clock) != 0
            || clock.denom == 0
        {
            return Err(io::Error::last_os_error());
        }
        r.assume_init()
    };
    let ticks = u128::from(r.ri_user_time) + u128::from(r.ri_system_time);
    Ok((
        r.ri_phys_footprint,
        r.ri_resident_size,
        (ticks * u128::from(clock.numer) / u128::from(clock.denom)) as u64,
    ))
}

#[derive(Default, Debug)]
pub struct Sample {
    pub processes: u64,
    pub footprint: u64,
    pub resident: u64,
    pub cpu_ns: u64,
}
pub struct Tree {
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
            let _ = process::waitpid(Some(pid), WaitOptions::empty());
        })?;
        Ok(Self {
            root,
            known: HashMap::from([(root, 0)]),
            exit: None,
            uncertain: false,
            done: false,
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
            && let Some((_, status)) = process::waitpid(Some(self.root.pid), WaitOptions::NOHANG)?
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
        if self.done {
            return !self.uncertain;
        }
        let _ = self.observe();
        self.signal(Signal::TERM);
        let kill_at = Instant::now() + GRACE;
        let mut empty = false;
        loop {
            let reaped = matches!(self.try_exit(), Ok(Some(_)));
            let clear = self.observe().is_ok_and(|p| p.is_empty())
                && reaped
                && process::test_kill_process_group(self.root.pid) == Err(rustix::io::Errno::SRCH);
            if clear && empty {
                self.done = true;
                return !self.uncertain;
            }
            empty = clear;
            if Instant::now() >= kill_at || Instant::now() >= deadline {
                self.signal(Signal::KILL);
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(POLL);
        }
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        if !self.done {
            self.stop(Instant::now() + CLEANUP);
        }
    }
}
