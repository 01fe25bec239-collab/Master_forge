use mf_wire::record::{Assignment, Meter};
use std::io;
pub const MARGIN: u64 = 1024 << 20; // choice: advisory reserve, not a hard bound
#[derive(Debug)]
pub struct Limits {
    pub memory: u64,
    pub wall: u64,
    pub processes: u64,
    pub cpu: u64,
    pub disk: u64,
    pub output: u64,
}
#[derive(Debug, Default)]
pub struct Usage {
    pub footprint: u64,
    pub resident: u64,
    pub wall: u64,
    pub processes: u64,
    pub cpu: u64,
    pub disk: u64,
    pub output: u64,
}
impl Limits {
    pub fn from_assignment(a: &Assignment) -> io::Result<Self> {
        let amount = |m| a.limits.iter().find(|c| c.meter() == m).map(|c| c.amount());
        let required = |m| {
            amount(m).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("provide a limit for {m:?}"),
                )
            })
        };
        let l = Self {
            memory: required(Meter::MemoryBytes)?,
            wall: required(Meter::WallNanoseconds)?,
            processes: required(Meter::Processes)?,
            cpu: amount(Meter::CpuNanoseconds).unwrap_or(u64::MAX),
            disk: required(Meter::DiskBytes)?,
            output: required(Meter::OutputBytes)?,
        };
        l.reserve().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(l)
    }
    pub fn reserve(&self) -> Option<u64> {
        self.memory.checked_add(MARGIN)
    }
    pub fn exceeded(&self, u: &Usage) -> Option<Meter> {
        [
            (Meter::WallNanoseconds, u.wall >= self.wall),
            (Meter::MemoryBytes, u.footprint > self.memory),
            (Meter::Processes, u.processes > self.processes),
            (Meter::CpuNanoseconds, u.cpu > self.cpu),
            (Meter::DiskBytes, u.disk > self.disk),
            (Meter::OutputBytes, u.output > self.output),
        ]
        .into_iter()
        .find_map(|(m, over)| over.then_some(m))
    }
}
#[cfg(target_os = "macos")]
impl Usage {
    pub(super) fn measure(
        &mut self,
        tree: &mut mf_os::Tree,
        elapsed: std::time::Duration,
        disk: u64,
        output: u64,
    ) -> io::Result<()> {
        self.wall = elapsed.as_nanos().try_into().unwrap_or(u64::MAX);
        self.disk = self.disk.max(disk);
        self.output = output;
        let s = tree.sample()?;
        self.footprint = self.footprint.max(s.footprint);
        self.resident = self.resident.max(s.resident);
        self.processes = self.processes.max(s.processes);
        self.cpu = self.cpu.max(s.cpu_ns);
        Ok(())
    }
}
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{
        env, thread,
        time::{Duration, Instant},
    };
    #[test]
    fn allocate() {
        if env::var_os("MF_ALLOCATE").is_some() {
            let bytes = vec![42u8; 80 << 20];
            thread::sleep(Duration::from_secs(3));
            std::hint::black_box(bytes);
        }
    }
    #[test]
    fn footprint() {
        let dir = env::current_dir().unwrap();
        let mut tree = mf_os::Tree::spawn(
            &env::current_exe().unwrap(),
            &dir,
            &["--exact", "supervisor::limits::tests::allocate"],
            &[("MF_ALLOCATE", "yes")],
        )
        .unwrap();
        let mut usage = Usage::default();
        let start = Instant::now();
        let limits = Limits {
            memory: 32 << 20,
            wall: 2_000_000_000,
            processes: 1,
            cpu: u64::MAX,
            disk: u64::MAX,
            output: 0,
        };
        assert_eq!(limits.reserve(), Some(1056 << 20));
        loop {
            usage.measure(&mut tree, start.elapsed(), 0, 0).unwrap();
            if let Some(reason) = limits.exceeded(&usage) {
                assert_eq!(reason, Meter::MemoryBytes);
                break;
            }
            thread::sleep(mf_os::POLL);
        }
        assert!(tree.stop(Instant::now() + Duration::from_secs(4)));
        println!(
            "limit {} observed {} overshoot {} bytes",
            limits.memory,
            usage.footprint,
            usage.footprint - limits.memory
        );
    }
}
