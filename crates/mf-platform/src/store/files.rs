use super::*;
use mf_types::ObjectIdHasher;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Only the broker chooses the root. Hold its writer lock through publication
/// and catalog commit, including orphan collection.
pub(super) struct Files {
    _lock: File,
    pub(super) domain: DomainId,
    pub(super) objects: PathBuf,
    stage: PathBuf,
}

fn local(root: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    let ok = {
        let info = Command::new("/bin/df")
            .arg("-lP")
            .arg(root)
            .output()
            .map_err(io_error)?;
        info.status.success()
            && info
                .stdout
                .split(|&b| b == b'\n')
                .nth(1)
                .is_some_and(|line| line.starts_with(b"/dev/disk"))
    };
    #[cfg(target_os = "linux")]
    let ok = {
        let info = Command::new("/usr/bin/stat")
            .args(["-f", "-c", "%T"])
            .arg(root)
            .output()
            .map_err(io_error)?;
        info.status.success()
            && matches!(
                String::from_utf8_lossy(&info.stdout).trim(),
                "ext2/ext3" | "xfs" | "btrfs" | "overlayfs" | "zfs"
            )
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let ok = false;
    if ok {
        Ok(())
    } else {
        Err(error(
            3,
            "The catalog needs a verified local disk. Choose a local store directory.",
        ))
    }
}

pub(super) fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir).and_then(|f| f.sync_all()).map_err(io_error)
}

pub(super) fn directory(parent: &Path, name: &str) -> Result<PathBuf> {
    let path = parent.join(name);
    match fs::create_dir(&path) {
        Ok(()) => (),
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && path.symlink_metadata().map_err(io_error)?.is_dir() => {}
        Err(e) => return Err(io_error(e)),
    }
    // A previous process may have died just after mkdir.
    sync_dir(parent)?;
    Ok(path)
}

fn damaged() -> Diagnostic {
    error(
        4,
        "Object length or digest differs. Restore the correct bytes before use.",
    )
}

fn missing() -> Diagnostic {
    error(
        5,
        "Object unavailable in this domain. Supply verified bytes first.",
    )
}

fn stream(mut input: impl Read, mut output: impl Write, spec: ObjectSpec) -> Result<()> {
    let mut hash = ObjectIdHasher::new(spec.kind, spec.length.get());
    let mut left = spec.length.get();
    let mut buffer = [0; 64 * 1024];
    while left != 0 {
        let n = left.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..n]).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                damaged()
            } else {
                io_error(e)
            }
        })?;
        output.write_all(&buffer[..n]).map_err(io_error)?;
        hash.update(&buffer[..n]);
        left -= n as u64;
        if left > 0 {
            cut("partial stream");
        }
    }
    if input.read(&mut buffer[..1]).map_err(io_error)? != 0 || hash.finish() != Ok(spec.expected) {
        return Err(damaged());
    }
    Ok(())
}

impl Files {
    pub(super) fn open(root: &Path, grant: Grant) -> Result<Self> {
        if grant.scope.is_some() {
            return Err(error(
                14,
                "A partial grant cannot open a store. Use a bounded read.",
            ));
        }
        let root = root.canonicalize().map_err(io_error)?;
        local(&root)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("writer.lock"))
            .map_err(io_error)?;
        lock.try_lock().map_err(|_| {
            error(
                6,
                "Cannot lock the catalog. Close the other writer and retry.",
            )
        })?;
        let domains = directory(&root, "domains")?;
        let domain = directory(&domains, &grant.domain.raw().to_string())?;
        let incoming = directory(&domain, "incoming")?;
        let stage = incoming.join("pending");
        // Only one writer owns this staging area. It was never published.
        match fs::remove_file(&stage) {
            Ok(()) => sync_dir(&incoming)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(io_error(e)),
        }
        let objects = directory(&directory(&domain, "b3-v1")?, "objects")?;
        Ok(Self {
            _lock: lock,
            domain: grant.domain,
            objects,
            stage,
        })
    }

    pub(super) fn path(&self, id: ObjectId) -> PathBuf {
        let hex = id.to_hex();
        self.objects.join(&hex[..2]).join(hex)
    }

    pub(super) fn verified(&self, object: VerifiedObject) -> Result<File> {
        if object.domain != self.domain {
            return Err(missing());
        }
        let mut file = File::open(self.path(object.id())).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                missing()
            } else {
                io_error(e)
            }
        })?;
        stream(&mut file, io::sink(), object.spec)?;
        file.rewind().map_err(io_error)?;
        Ok(file)
    }

    pub(super) fn put(
        &mut self,
        spec: ObjectSpec,
        input: impl Read,
        limit: Bytes,
    ) -> Result<VerifiedObject> {
        if spec.length > limit {
            return Err(error(
                7,
                "Object exceeds its byte limit. Submit a smaller object.",
            ));
        }
        let object = VerifiedObject {
            domain: self.domain,
            spec,
        };
        cut("before stage");
        let mut stage = File::create_new(&self.stage).map_err(io_error)?;
        let result = (|| {
            cut("after stage");
            stream(input, &mut stage, spec)?;
            cut("after write");
            stage.sync_all().map_err(io_error)?;
            cut("after sync");
            let dest = self.path(object.id());
            let bucket = directory(&self.objects, &object.id().to_hex()[..2])?;
            if dest.try_exists().map_err(io_error)? {
                self.verified(object)?;
            } else {
                cut("before rename");
                fs::rename(&self.stage, &dest).map_err(io_error)?;
                cut("after rename");
            }
            sync_dir(&bucket)?;
            cut("after directory sync");
            Ok(object)
        })();
        drop(stage);
        match fs::remove_file(&self.stage) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(io_error(e)),
        }
        sync_dir(self.stage.parent().unwrap())?;
        result
    }
}
