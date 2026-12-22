use mf_os::ReadHandle;
use mf_types::{ObjectId, ObjectType, RequestId};
use mf_wire::{
    Codec, Frame, Message,
    record::{Assignment, Grant, Lease, Right, Setting},
};
use std::io::{self, Result};
#[cfg(target_os = "macos")]
use std::{collections::BTreeMap, fs::File, path::Path};

/// JOIN: the writer supplies a current lookup for this dispatch, never a
/// worker-supplied grant. Settings are exact public pairs approved for the pin.
pub struct Permit {
    pub grant: Grant,
    pub lease: Lease,
    pub project: u64,
    pub generation: u64,
    pub settings: Vec<Setting>,
}
pub struct Input {
    pub id: ObjectId,
    /// The type which the store catalog records for this object. The ID covers it.
    pub kind: ObjectType,
    pub file: ReadHandle,
}

impl Permit {
    pub fn validate(&self, a: &Assignment, now_ms: u64) -> Result<()> {
        let g = &self.grant;
        let l = &self.lease;
        let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL)
            .map_err(io::Error::other)?;
        for body in [
            Message::Grant(g.clone()),
            Message::Lease(l.clone()),
            Message::Assignment(a.clone()),
        ] {
            codec
                .encode(Frame {
                    request: RequestId::from_raw(0),
                    body,
                })
                .map_err(io::Error::other)?;
        }
        let denied = io::ErrorKind::PermissionDenied;
        if g.project() != self.project
            || g.generation() != self.generation
            || g.grant != a.grant
            || l.grant != a.grant
            || l.lease != a.lease
            || l.epoch != a.epoch
            || now_ms >= a.deadline_ms()
            || a.deadline_ms() > l.expires_ms().min(g.expires_ms())
            || !g.rights.contains(&(Right::Execute as i32))
            || (!a.inputs.is_empty() && !g.rights.contains(&(Right::Read as i32)))
            || a.settings.iter().any(|v| {
                !self.settings.contains(v)
                    || v.name().contains(['=', '\0'])
                    || v.value().contains('\0')
            })
        {
            return Err(denied.into());
        }
        let mut remaining = g.byte_quota();
        for input in &a.inputs {
            if !g.objects.iter().any(|id| id == input.object()) {
                return Err(denied.into());
            }
            remaining = remaining.checked_sub(input.length()).ok_or(denied)?;
        }
        Ok(())
    }
    /// Copy into a fresh private directory before spawning. The broker keeps
    /// its backing pin through the copy. Failed directories must be discarded.
    #[cfg(target_os = "macos")]
    pub(crate) fn stage(&self, a: &Assignment, inputs: Vec<Input>, dir: &Path) -> Result<()> {
        let mut files = BTreeMap::new();
        let denied = io::ErrorKind::PermissionDenied;
        for item in inputs {
            if files.insert(item.id, (item.kind, item.file)).is_some() {
                return Err(denied.into());
            }
        }
        let mut required = BTreeMap::new();
        for item in &a.inputs {
            let id = ObjectId::from_bytes(item.object().try_into().map_err(|_| denied)?);
            if required
                .insert(id, item.length())
                .is_some_and(|n| n != item.length())
            {
                return Err(denied.into());
            }
        }
        if files.keys().ne(required.keys()) {
            return Err(denied.into());
        }
        let disk = a
            .limits
            .iter()
            .find(|c| c.meter() == mf_wire::record::Meter::DiskBytes)
            .ok_or(denied)?
            .amount();
        required
            .values()
            .try_fold(disk, |remaining, len| remaining.checked_sub(*len))
            .ok_or(denied)?;
        for (id, (kind, file)) in files {
            let staged = File::create_new(dir.join(id.to_hex()))?;
            file.copy_object(kind, id, required[&id], staged)?;
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use mf_wire::record::NamedObject;
    use std::fs::File;
    #[test]
    fn only_granted_blobs() {
        let id = ObjectType::BLOB.id_of(b"abc");
        let mut a = Assignment {
            attempt: Some(41),
            epoch: Some(3),
            lease: Some(12),
            grant: Some(vec![1; 16]),
            program: Some(vec![2; 32]),
            inputs: vec![NamedObject {
                name: Some("design".into()),
                object: Some(id.as_bytes().to_vec()),
                length: Some(3),
            }],
            deadline_ms: Some(130000),
            ..Default::default()
        };
        let mut permit = Permit {
            grant: Grant {
                grant: a.grant.clone(),
                project: Some(4),
                rights: vec![Right::Read as i32, Right::Execute as i32],
                objects: vec![id.as_bytes().to_vec()],
                expires_ms: Some(130000),
                generation: Some(2),
                byte_quota: Some(1 << 20),
                ..Default::default()
            },
            lease: Lease {
                lease: a.lease,
                epoch: a.epoch,
                node: Some(7),
                grant: a.grant.clone(),
                expires_ms: Some(130000),
            },
            project: 4,
            generation: 2,
            settings: vec![],
        };
        let dir = std::env::current_dir()
            .unwrap()
            .join("../../target")
            .join(format!("grant-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source");
        std::fs::write(&path, b"abc").unwrap();
        let handle = || Input {
            id,
            kind: ObjectType::BLOB,
            file: ReadHandle::new(File::open(&path).unwrap()).unwrap(),
        };
        assert!(permit.validate(&a, 0).is_ok());
        assert!(permit.validate(&a, 130000).is_err());
        assert!(permit.stage(&a, vec![], &dir).is_err());
        assert!(permit.stage(&a, vec![handle(), handle()], &dir).is_err());
        a.limits.push(mf_wire::record::Charge {
            meter: Some(mf_wire::record::Meter::DiskBytes as i32),
            amount: Some(2),
        });
        assert!(permit.stage(&a, vec![handle()], &dir).is_err());
        assert!(!dir.join(id.to_hex()).exists());
        a.limits[0].amount = Some(3);
        std::fs::write(&path, b"xyz").unwrap();
        assert!(permit.stage(&a, vec![handle()], &dir).is_err());
        std::fs::remove_file(dir.join(id.to_hex())).unwrap();
        std::fs::write(&path, b"abc").unwrap();
        let other = Input {
            kind: ObjectType::AIR_SEGMENT,
            ..handle()
        };
        assert!(permit.stage(&a, vec![other], &dir).is_err());
        std::fs::remove_file(dir.join(id.to_hex())).unwrap();
        a.inputs.push(NamedObject {
            name: Some("alias".into()),
            ..a.inputs[0].clone()
        });
        permit.stage(&a, vec![handle()], &dir).unwrap();
        assert_eq!(std::fs::read(dir.join(id.to_hex())).unwrap(), b"abc");
        std::fs::remove_dir_all(dir).unwrap();
        a.settings.push(Setting {
            name: Some("mode".into()),
            value: Some("exact".into()),
        });
        assert!(permit.validate(&a, 0).is_err());
        permit.settings = a.settings.clone();
        assert!(permit.validate(&a, 0).is_ok());
        permit.grant.objects.clear();
        assert!(permit.validate(&a, 0).is_err());
    }
}
