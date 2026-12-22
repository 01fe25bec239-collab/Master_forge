//! Minimal reviewed operating system handles. Only if a safe binding is missing.
//! This is the only trusted crate that may hold `unsafe` code.

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{
        env,
        process::Command,
        thread::sleep,
        time::{Duration, Instant},
    };
    #[test]
    fn sleeper() {
        if env::var_os("SLEEPER").is_none() {
            return;
        }
        let mut leaf = env::var_os("PARENT").map(|_| {
            Command::new(env::current_exe().unwrap())
                .args(["--exact", "tests::sleeper"])
                .env_remove("PARENT")
                .spawn()
                .unwrap()
        });
        sleep(Duration::from_secs(10));
        if let Some(c) = leaf.as_mut() {
            let _ = c.wait();
        }
    }
    #[test]
    fn stop_sleepers() {
        for n in [1, 2] {
            let mut vars = vec![("SLEEPER", "yes")];
            if n == 2 {
                vars.push(("PARENT", "yes"));
            }
            let mut tree = Tree::spawn(
                &env::current_exe().unwrap(),
                &env::current_dir().unwrap(),
                &["--exact", "tests::sleeper"],
                &vars,
            )
            .unwrap();
            let until = Instant::now() + Duration::from_secs(4);
            while tree.sample().unwrap().processes < n && Instant::now() < until {
                sleep(Duration::from_millis(5));
            }
            assert_eq!(tree.sample().unwrap().processes, n);
            let ids = tree.identities();
            assert!(tree.stop(Instant::now() + Duration::from_secs(4)));
            for id in ids {
                assert!(!id.present().unwrap());
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod tree;
#[cfg(target_os = "macos")]
pub use tree::{Identity, POLL, Sample, Tree};

#[cfg(all(test, target_os = "macos"))]
mod handle_tests {
    use super::*;
    use std::{
        fs::{File, OpenOptions},
        os::unix::net::UnixStream,
    };
    #[test]
    fn read_only() {
        let p = std::env::current_exe().unwrap();
        assert!(ReadHandle::new(File::open(p).unwrap()).is_ok());
        let p = std::env::current_dir()
            .unwrap()
            .join("../../target")
            .join(format!("rw-{}", std::process::id()));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&p)
            .unwrap();
        std::fs::remove_file(p).unwrap();
        assert!(ReadHandle::new(f).is_err());
        let (a, _b) = UnixStream::pair().unwrap();
        assert_eq!(peer_uid(&a).unwrap(), rustix::process::geteuid().as_raw());
    }
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn restore() {
        let before = number_mode().unwrap();
        let result = std::panic::catch_unwind(|| {
            with_number_mode(true, || {
                assert!(number_mode().unwrap().flush);
                with_number_mode(false, || assert!(!number_mode().unwrap().flush)).unwrap();
                assert!(number_mode().unwrap().flush);
                panic!("test unwind")
            })
        });
        assert_eq!(
            result.unwrap_err().downcast_ref::<&str>(),
            Some(&"test unwind")
        );
        assert_eq!(number_mode().unwrap(), before);
    }
}

use std::{fs::File, io};
/// A whole, immutable backing from the broker. Ownership (and therefore the
/// descriptor lifetime) moves with the handle. Only a bounded copy goes out.
#[derive(Debug)]
pub struct ReadHandle(File);
impl ReadHandle {
    #[cfg(unix)]
    pub fn new(file: File) -> io::Result<Self> {
        use rustix::fs::{OFlags, fcntl_getfl};
        if fcntl_getfl(&file)? & OFlags::ACCMODE != OFlags::RDONLY || !file.metadata()?.is_file() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self(file))
    }
    #[cfg(not(unix))]
    pub fn new(_: File) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Writes before verification finishes. Discard the entire destination
    /// on any error, including a type, length or digest mismatch.
    pub fn copy_object(
        mut self,
        kind: mf_types::ObjectType,
        id: mf_types::ObjectId,
        len: u64,
        mut dest: impl io::Write,
    ) -> io::Result<()> {
        use io::{Read, Seek};
        if self.0.metadata()?.len() != len {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.0.rewind()?;
        let mut hash = mf_types::ObjectIdHasher::new(kind, len);
        let mut buf = [0; 8192];
        let mut input = self.0.take(len);
        loop {
            let n = retry_interrupted(|| input.read(&mut buf))?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            dest.write_all(&buf[..n])?;
        }
        if hash.finish() != Ok(id) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub fn peer_uid(socket: &std::os::unix::net::UnixStream) -> io::Result<u32> {
    use std::os::fd::AsRawFd;
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: the borrowed socket remains open and both outputs are local uid_t/gid_t.
    if unsafe { libc::getpeereid(socket.as_raw_fd(), &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}
#[cfg(target_os = "linux")]
pub fn peer_uid(socket: &std::os::unix::net::UnixStream) -> io::Result<u32> {
    Ok(rustix::net::sockopt::socket_peercred(socket)?.uid.as_raw())
}

#[derive(Debug, PartialEq, Eq)]
pub struct NumberMode {
    pub flush: bool,
    raw: u64,
}

#[cfg(target_arch = "aarch64")]
pub fn number_mode() -> io::Result<NumberMode> {
    let raw: u64;
    // SAFETY: FPCR is a thread-local, user-readable AArch64 register.
    unsafe { std::arch::asm!("mrs {}, fpcr",out(reg)raw,options(nostack,preserves_flags)) };
    Ok(NumberMode {
        flush: raw & (1 << 24) != 0,
        raw,
    })
}
#[cfg(target_arch = "aarch64")]
fn set_mode(raw: u64) {
    // SAFETY: write only the saved FPCR or that value with FZ changed.
    unsafe { std::arch::asm!("msr fpcr, {}",in(reg) raw,options(nostack,preserves_flags)) };
}
#[cfg(target_arch = "aarch64")]
pub fn with_number_mode<T>(flush: bool, f: impl FnOnce() -> T) -> io::Result<T> {
    struct Restore(u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_mode(self.0)
        }
    }
    let saved = Restore(number_mode()?.raw);
    set_mode((saved.0 & !(1 << 24)) | (u64::from(flush) << 24));
    if number_mode()?.flush != flush {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(f())
}
#[cfg(not(target_arch = "aarch64"))]
pub fn number_mode() -> io::Result<NumberMode> {
    Err(io::ErrorKind::Unsupported.into())
}
#[cfg(not(target_arch = "aarch64"))]
pub fn with_number_mode<T>(_: bool, _: impl FnOnce() -> T) -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn peer_uid<T>(_: &T) -> io::Result<u32> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Bytes that this user can still write on the volume of `path`.
#[cfg(unix)]
pub fn free_bytes(path: &std::path::Path) -> io::Result<u64> {
    let volume = rustix::fs::statvfs(path)?;
    Ok(volume.f_bavail.saturating_mul(volume.f_frsize))
}
#[cfg(not(unix))]
pub fn free_bytes(_: &std::path::Path) -> io::Result<u64> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The unit in which the volume of `path` gives out storage.
#[cfg(unix)]
pub fn storage_unit(path: &std::path::Path) -> io::Result<u64> {
    Ok(rustix::fs::statvfs(path)?.f_frsize)
}
#[cfg(not(unix))]
pub fn storage_unit(_: &std::path::Path) -> io::Result<u64> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Bytes that the volume holds for this file or folder, whatever its length.
#[cfg(unix)]
pub fn allocated(info: &std::fs::Metadata) -> io::Result<u64> {
    // The unit of this count is always 512 bytes, on every volume.
    Ok(std::os::unix::fs::MetadataExt::blocks(info).saturating_mul(512))
}
#[cfg(not(unix))]
pub fn allocated(_: &std::fs::Metadata) -> io::Result<u64> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Whether this user may write to `path`. This asks and writes nothing.
#[cfg(unix)]
pub fn writable(path: &std::path::Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}
#[cfg(not(unix))]
pub fn writable(_: &std::path::Path) -> bool {
    false
}

pub fn retry_interrupted<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match op() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(test)]
mod retry_tests {
    #[test]
    fn interrupted_io() {
        let mut n = 0;
        let result = super::retry_interrupted(|| {
            n += 1;
            if n == 1 {
                Err(std::io::ErrorKind::Interrupted.into())
            } else {
                Ok(7)
            }
        });
        assert_eq!(result.unwrap(), 7);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    #[test]
    fn unsupported_peer() {
        assert_eq!(
            super::peer_uid(&()).unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
    }
}
