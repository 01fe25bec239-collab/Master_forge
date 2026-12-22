//! A private control directory holds the exact assignment and, only after
//! confirmation, a tree fact. Loss of a lock alone never proves quiescence.
use super::super::{Facts, report::codec};
use super::mac::{encode, now};
use mf_wire::{
    Message,
    record::{Assignment, Certainty, Fact, FactKind},
};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

fn attempt(root: &Path, a: &Assignment) -> PathBuf {
    root.join(format!("{}-{}-{}", a.lease(), a.epoch(), a.attempt()))
}
pub(super) struct Folder {
    pub work: PathBuf,
    pub hold: bool,
    _lock: File,
}
impl Folder {
    pub fn prepare(root: &Path, a: &Assignment, bytes: &[u8]) -> io::Result<Self> {
        let path = attempt(root, a);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Attempt already present, hold and reconcile before dispatch",
                    )
                } else {
                    e
                }
            })?;
        let mut lock = File::create_new(path.join("assignment"))?;
        lock.try_lock().map_err(io::Error::from)?;
        let work = path.join("work");
        lock.write_all(bytes)?;
        lock.sync_all()?;
        fs::DirBuilder::new().mode(0o700).create(&work)?;
        File::open(&path)?.sync_all()?;
        File::open(root)?.sync_all()?;
        Ok(Self {
            work,
            hold: false,
            _lock: lock,
        })
    }
    pub fn cleanup(&self, tree: &Fact) -> io::Result<()> {
        let path = self.work.parent().unwrap();
        save_tree(path, tree)?;
        fs::remove_dir_all(path)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        if !self.hold {
            let _ = fs::remove_dir_all(self.work.parent().unwrap());
        }
    }
}
pub(super) fn save_tree(path: &Path, tree: &Fact) -> io::Result<()> {
    let mut file = File::create_new(path.join("tree"))?;
    file.write_all(&encode(Message::Fact(tree.clone()), tree.attempt())?)?;
    file.sync_all()?;
    File::open(path)?.sync_all()
}

/// JOIN: the writer supplies the original assignment on restart. Without
/// a durable tree confirmation the directory remains quarantined.
pub fn reconcile(root: &Path, a: &Assignment) -> io::Result<Facts> {
    let path = attempt(root, a);
    let record = path.join("assignment");
    let mut file = File::open(&record)?;
    file.try_lock().map_err(io::Error::from)?;
    let codec = codec();
    if file.metadata()?.ino() != record.metadata()?.ino()
        || !matches!(codec.receive(&mut file),Ok(Some(frame)) if matches!(frame.body,Message::Assignment(ref saved) if saved==a))
        || !matches!(codec.receive(&mut file), Ok(None))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut facts = Facts::new(a.attempt(), a.epoch(), now());
    let mut proof = match File::open(path.join("tree")) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(facts),
        Err(e) => return Err(e),
    };
    if let Ok(Some(frame)) = codec.receive(&mut proof)
        && let Message::Fact(tree) = frame.body
        && tree.kind() == FactKind::TreeGone
        && tree.certainty() == Certainty::Confirmed
        && matches!(codec.receive(&mut proof), Ok(None))
    {
        facts.record(tree)?;
        fs::remove_dir_all(path)?;
        facts.mount.certainty = Some(Certainty::Confirmed as i32);
    }
    Ok(facts)
}
