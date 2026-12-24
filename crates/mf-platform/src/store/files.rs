use super::*;
use mf_types::ObjectIdHasher;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command;
use std::sync::{Arc, Mutex, Weak};

// A concurrent process launch can briefly duplicate the descriptor until
// exec. Release the lock explicitly when this writer closes, including on
// open errors. Closing the file remains the fallback if unlock fails.
struct WriterLock(File);

impl Drop for WriterLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Only the broker chooses the root. Hold its writer lock through publication
/// and catalog commit, including orphan collection.
pub(super) struct Files {
    _lock: Arc<WriterLock>,
    pub(super) domain: DomainId,
    pub(super) objects: PathBuf,
    incoming: PathBuf,
    /// The storage which the volume holds for this domain: its folders, published
    /// objects, open uploads and the trash up to its final sweep. Measured on
    /// first use and again after a collection, a failed publication or a use
    /// that seems too large.
    pub(super) used: Option<u64>,
    /// The limit of the last reservation.
    quota: u64,
}

/// The storage held by one file or folder. A missing one holds nothing.
fn held(path: &Path) -> Result<u64> {
    match path.symlink_metadata() {
        Ok(info) => {
            let held = mf_os::allocated(&info).map_err(io_error)?;
            #[cfg(test)]
            let held = held + tests::publication::growth(path);
            Ok(held)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(io_error(e)),
    }
}

fn full() -> Diagnostic {
    error(
        8,
        "The domain quota is exhausted. Sweep the trash, reclaim objects or raise the quota.",
    )
}

pub(super) fn volume_full() -> Diagnostic {
    error(
        9,
        "The volume has too little free space. Free some space and retry.",
    )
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
    let ok = {
        let _ = root;
        false
    };
    if ok {
        Ok(())
    } else {
        Err(error(
            3,
            "The catalog needs a verified local disk. Choose a local store directory.",
        ))
    }
}

fn sync_file(file: File, _path: &Path) -> Result<()> {
    #[cfg(all(test, unix))]
    let file = tests::publication::sync_target(file, _path);
    file.sync_all().map_err(io_error)?;
    #[cfg(test)]
    tests::publication::record(_path);
    Ok(())
}

pub(super) fn sync_dir(dir: &Path) -> Result<()> {
    sync_file(File::open(dir).map_err(io_error)?, dir)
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
    #[cfg(test)]
    pub(super) fn duplicate_writer_file(&self) -> File {
        self._lock.0.try_clone().unwrap()
    }

    // A second local broker may submit cancellations to the same writer.
    // Retain its lock and paths without starting a second staging cleanup.
    pub(super) fn managed(root: &Path, grant: Grant) -> Result<(Self, bool)> {
        struct Lease {
            lock: Weak<WriterLock>,
            objects: PathBuf,
            incoming: PathBuf,
        }
        static WRITERS: Mutex<std::collections::BTreeMap<(PathBuf, DomainId), Lease>> =
            Mutex::new(std::collections::BTreeMap::new());
        let key = (root.canonicalize().map_err(io_error)?, grant.domain);
        let mut writers = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
        writers.retain(|_, lease| lease.lock.strong_count() != 0);
        if let Some(lease) = writers.get(&key)
            && let Some(lock) = lease.lock.upgrade()
        {
            return Ok((
                Self {
                    _lock: lock,
                    domain: grant.domain,
                    objects: lease.objects.clone(),
                    incoming: lease.incoming.clone(),
                    used: None,
                    quota: 0,
                },
                true,
            ));
        }
        let files = Self::open(root, grant)?;
        writers.insert(
            key,
            Lease {
                lock: Arc::downgrade(&files._lock),
                objects: files.objects.clone(),
                incoming: files.incoming.clone(),
            },
        );
        Ok((files, false))
    }
    pub(super) fn open(root: &Path, grant: Grant) -> Result<Self> {
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(error(
                15,
                "Durable publication is unsupported on this platform. Use a supported local volume on macOS or Linux.",
            ));
        }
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
        let lock = Arc::new(WriterLock(lock));
        let domains = directory(&root, "domains")?;
        let domain = directory(&domains, &grant.domain.raw().to_string())?;
        let incoming = directory(&domain, "incoming")?;
        // The catalog lock excludes active uploads. Clear only this staging format.
        for entry in fs::read_dir(&incoming).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let name = entry.file_name();
            if entry.file_type().map_err(io_error)?.is_dir() && name.to_str().is_some_and(is_upload)
            {
                clean_upload(&entry.path())?;
            } else if name == "pending" && entry.file_type().map_err(io_error)?.is_file() {
                fs::remove_file(entry.path()).map_err(io_error)?;
            }
        }
        sync_dir(&incoming)?;
        let objects = directory(&directory(&domain, "b3-v1")?, "objects")?;
        Ok(Self {
            _lock: lock,
            domain: grant.domain,
            objects,
            incoming,
            used: None,
            quota: 0,
        })
    }

    pub(super) fn measure(&self) -> Result<u64> {
        let root = self.incoming.parent().unwrap().to_path_buf();
        let mut total = held(&root)?;
        let mut folders = vec![root];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                let info = entry.metadata().map_err(io_error)?;
                total = total.saturating_add(mf_os::allocated(&info).map_err(io_error)?);
                if info.is_dir() {
                    folders.push(entry.path());
                }
            }
        }
        Ok(total)
    }

    /// The folders which keep a name of this object or of its upload.
    fn folders(&self, id: ObjectId) -> Result<u64> {
        let bucket = self.path(id).parent().unwrap().to_path_buf();
        [&self.incoming, &self.objects, &bucket]
            .into_iter()
            .try_fold(0u64, |sum, folder| Ok(sum.saturating_add(held(folder)?)))
    }

    /// The use with these new bytes and with the folders as they are now, given
    /// the use and the folders before. It is an error beyond the quota.
    fn grown(
        &self,
        used: Option<u64>,
        before: u64,
        id: ObjectId,
        bytes: u64,
    ) -> Result<Option<u64>> {
        let Some(used) = used else { return Ok(None) };
        let used = used
            .saturating_sub(before)
            .saturating_add(self.folders(id)?)
            .saturating_add(bytes);
        if used > self.quota {
            return Err(full());
        }
        Ok(Some(used))
    }

    /// Reserve the highest use of an upload before staging. The volume gives out
    /// whole units. The bytes take as many as they need. Each folder which the
    /// upload makes or writes a name into is expected to take one more: the
    /// upload itself, incoming, objects and the bucket. All of them are there
    /// at one moment. `put` checks the growth that really came.
    // Another program can still fill the disk. The write then fails as before.
    // The catalog is shared by all domains, so its rows count for none of them.
    pub(super) fn reserve(&mut self, spec: ObjectSpec, quota: u64) -> Result<()> {
        let unit = mf_os::storage_unit(&self.incoming).map_err(io_error)?;
        let growth = unit
            .checked_mul(4)
            .zip(spec.length.get().checked_next_multiple_of(unit))
            .and_then(|(folders, bytes)| folders.checked_add(bytes))
            .unwrap_or(u64::MAX);
        self.room(growth, quota).map(drop)
    }

    /// Check that this growth fits the quota and the volume, and give the use
    /// before it.
    fn room(&mut self, growth: u64, quota: u64) -> Result<u64> {
        let fits = |used: u64| used.checked_add(growth).is_some_and(|n| n <= quota);
        // The trash may have been swept since the last measure.
        let used = match self.used.filter(|&used| fits(used)) {
            Some(used) => used,
            None => self.measure()?,
        };
        self.used = Some(used);
        self.quota = quota;
        if !fits(used) {
            return Err(full());
        }
        if growth > mf_os::free_bytes(&self.incoming).map_err(io_error)? {
            return Err(volume_full());
        }
        Ok(used)
    }

    /// Move one object into the trash of this epoch. That frees no bytes, and the
    /// trash, its epoch and the names in them can take more. Each folder which
    /// is made or gets a name is expected to take one unit. The growth that
    /// really came is checked before `unregister` and after the move. Beyond the
    /// quota the object goes back. A row that is gone by then leaves an orphan,
    /// as a kill at that point does.
    pub(super) fn discard(
        &mut self,
        object: &Path,
        epoch: u64,
        quota: u64,
        unregister: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let domain = self.incoming.parent().unwrap().to_path_buf();
        let trash = domain.join("trash");
        let place = trash.join(epoch.to_string());
        let folders = || -> Result<u64> {
            [&domain, &trash, &place]
                .into_iter()
                .try_fold(0u64, |sum, folder| Ok(sum.saturating_add(held(folder)?)))
        };
        let mut growing = 1;
        for folder in [&trash, &place] {
            growing += u64::from(!folder.try_exists().map_err(io_error)?);
        }
        let unit = mf_os::storage_unit(&domain).map_err(io_error)?;
        let used = self.room(growing * unit, quota)?;
        let before = folders()?;
        // Unknown again until this move has ended well.
        self.used = None;
        let within = || -> Result<u64> {
            let used = used.saturating_sub(before).saturating_add(folders()?);
            if used > quota { Err(full()) } else { Ok(used) }
        };
        let bucket = object.parent().unwrap();
        let target = place.join(object.file_name().unwrap());
        let mut moved = false;
        let result = (|| -> Result<u64> {
            directory(&directory(&domain, "trash")?, &epoch.to_string())?;
            within()?;
            unregister()?;
            cut("before tombstone");
            fs::rename(object, &target).map_err(io_error)?;
            moved = true;
            sync_dir(&place)?;
            sync_dir(bucket)?;
            let used = within()?;
            cut("after tombstone");
            Ok(used)
        })();
        match result {
            Ok(used) => {
                self.used = Some(used);
                Ok(())
            }
            Err(e) => {
                if e.code == full().code {
                    if moved {
                        fs::rename(&target, object).map_err(io_error)?;
                        sync_dir(bucket)?;
                        sync_dir(&place)?;
                    }
                    // This removes the folders only if they are empty.
                    for (folder, parent) in [(&place, &trash), (&trash, &domain)] {
                        if fs::remove_dir(folder).is_ok() {
                            sync_dir(parent)?;
                        }
                    }
                }
                Err(e)
            }
        }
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

    // A token may predate collection and a subsequent crash between rename
    // and directory sync. Verify the current bytes and persist the current name.
    pub(super) fn durable(&self, object: VerifiedObject) -> Result<()> {
        self.verified(object)?;
        sync_dir(self.path(object.id()).parent().unwrap())
    }

    pub(super) fn put(
        &mut self,
        spec: ObjectSpec,
        input: impl Read,
        limit: Bytes,
    ) -> Result<VerifiedObject> {
        if spec.kind == ObjectType::MANIFEST {
            return Err(error(
                2,
                "Manifests are not accepted yet. Supply blob or air-segment bytes.",
            ));
        }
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
        // Unknown again until this upload has ended well.
        let used = self.used.take();
        let id = object.id();
        let folders = self.folders(id)?;
        let dest = self.path(id);
        let mut moved = false;
        cut("before stage");
        let upload = self.incoming.join(upload_uuid()?);
        fs::create_dir(&upload).map_err(io_error)?;
        let pending = upload.join("pending");
        // The use of the open upload with every folder as it is now.
        let within = |files: &Self, moved: bool| -> Result<()> {
            let published = if moved { held(&dest)? } else { 0 };
            let open = held(&upload)?.saturating_add(held(&pending)?);
            let bytes = open.saturating_add(published);
            files.grown(used, folders, id, bytes).map(drop)
        };
        let result = (|| -> Result<_> {
            let mut stage = File::create_new(&pending).map_err(io_error)?;
            cut("after stage");
            stream(input, &mut stage, spec)?;
            cut("after write");
            sync_file(stage, &pending)?;
            cut("after sync");
            // The volume can take more than the reserved units. Nothing is
            // published yet, so the staged bytes go away again.
            within(self, false)?;
            let bucket = directory(&self.objects, &id.to_hex()[..2])?;
            if dest.try_exists().map_err(io_error)? {
                self.verified(object)?;
            } else {
                // The bucket now stands beside the whole upload.
                within(self, false)?;
                cut("before rename");
                fs::rename(&pending, &dest).map_err(io_error)?;
                moved = true;
                cut("after rename");
            }
            sync_dir(&bucket)?;
            cut("after directory sync");
            // The new name can make the bucket grow, and the upload is still
            // there. The use is highest here.
            within(self, moved)?;
            Ok(object)
        })();
        // Attempt both cleanup steps, preserving the first error.
        let cleanup = clean_upload(&upload).and(sync_dir(&self.incoming));
        let result = result.and_then(|object| {
            cleanup?;
            let kept = if moved { held(&dest)? } else { 0 };
            Ok((object, self.grown(used, folders, id, kept)?))
        });
        match result {
            Ok((object, used)) => {
                self.used = used;
                Ok(object)
            }
            Err(e) => {
                // Beyond the quota, take back what this upload brought.
                if e.code == full().code {
                    let bucket = dest.parent().unwrap();
                    if moved {
                        fs::remove_file(&dest).map_err(io_error)?;
                        sync_dir(bucket)?;
                    }
                    // This removes the bucket only if it is empty.
                    if fs::remove_dir(bucket).is_ok() {
                        sync_dir(&self.objects)?;
                    }
                }
                Err(e)
            }
        }
    }
}

pub(crate) fn upload_uuid() -> Result<String> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(io_error)?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub(crate) fn is_upload(name: &str) -> bool {
    name.len() == 36
        && name.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            14 => b == b'4',
            19 => matches!(b, b'8' | b'9' | b'a' | b'b'),
            _ => b.is_ascii_hexdigit(),
        })
}

fn clean_upload(path: &Path) -> Result<()> {
    match fs::remove_file(path.join("pending")) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(io_error(e)),
    }
    let synced = sync_dir(path);
    synced.and(fs::remove_dir(path).map_err(io_error))
}
