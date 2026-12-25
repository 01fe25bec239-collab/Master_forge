//! Who may do what: the effective right, grants and their withdrawal.
use crate::broker::{Error, Operation, Result, control::Entry};
use mf_types::{DomainId, ProjectId};
pub use mf_wire::record::Right;
use rusqlite::{Connection, params};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub domain: DomainId,
    pub project: ProjectId,
    pub incarnation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Actor {
    pub principal: u64,
    pub session: u64,
    pub audience: u64,
    pub purpose: u64,
    pub recipient: u64,
    pub attempt: u64,
}
impl Actor {
    pub(crate) fn bytes(self) -> Vec<u8> {
        [
            self.principal,
            self.session,
            self.audience,
            self.purpose,
            self.recipient,
            self.attempt,
        ]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .collect()
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Call {
    pub actor: Actor,
    pub grant: u128,
    pub now: u64,
}
use mf_types::ObjectId;
use rusqlite::OptionalExtension;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Factor {
    Role,
    Project,
    Consent,
    Site,
    Imports,
    Campaign,
}
impl Factor {
    pub const ALL: [Self; 6] = [
        Self::Role,
        Self::Project,
        Self::Consent,
        Self::Site,
        Self::Imports,
        Self::Campaign,
    ];
}
#[derive(Clone)]
pub enum Constraint {
    Rights(BTreeSet<Right>),
    Inapplicable(String),
}
#[derive(Clone)]
pub struct Policy {
    pub factors: BTreeMap<Factor, Constraint>,
    pub extension: bool,
    pub campaign: bool,
    pub revision: u64,
}
fn bit(right: Right) -> u32 {
    if right == Right::Unspecified {
        0
    } else {
        1 << (right as u32)
    }
}
impl Policy {
    fn intersection(&self) -> Result<u32> {
        let mut mask = u32::MAX;
        for f in Factor::ALL {
            match self.factors.get(&f) {
                Some(Constraint::Rights(set)) => mask &= set.iter().fold(0, |n, &r| n | bit(r)),
                Some(Constraint::Inapplicable(reason))
                    if !reason.trim().is_empty()
                        && ((f == Factor::Imports && !self.extension)
                            || (f == Factor::Campaign && !self.campaign)) => {}
                _ => return Err(Error::NotFound),
            }
        }
        Ok(mask)
    }
}
#[derive(Clone)]
pub struct Permit {
    pub policy: Policy,
    pub expires: u64,
    pub parent: Option<u128>,
    pub objects: Option<BTreeMap<ObjectId, Range<u64>>>,
    pub quota: u64,
}
impl Permit {
    /// Every field in a fixed order, for the control chain.
    pub(crate) fn entry(&self, c: Call) -> Entry {
        let mut entry = Entry::new(Operation::Grant, Some(c), &c.grant.to_le_bytes());
        for (&factor, constraint) in &self.policy.factors {
            entry = entry.with([factor as u8]);
            entry = match constraint {
                Constraint::Rights(set) => {
                    entry.with(set.iter().fold(0, |n, &r| n | bit(r)).to_le_bytes())
                }
                Constraint::Inapplicable(reason) => entry.with(b"-").with(reason),
            };
        }
        entry = entry
            .with([self.policy.extension as u8, self.policy.campaign as u8])
            .with(self.policy.revision.to_le_bytes())
            .with(self.expires.to_le_bytes())
            .with(self.quota.to_le_bytes())
            .with(self.parent.map_or(Vec::new(), |p| p.to_le_bytes().to_vec()))
            .with([self.objects.is_some() as u8]);
        for (id, range) in self.objects.iter().flatten() {
            entry = entry
                .with(id.as_bytes())
                .with(range.start.to_le_bytes())
                .with(range.end.to_le_bytes());
        }
        // Whatever a parent leaves of it, this grant holds no other right. With a
        // list of objects it can stop nothing.
        match self.policy.intersection() {
            Ok(mask) if mask == bit(Right::Cancel) && self.objects.is_none() => entry.for_a_stop(),
            _ => entry,
        }
    }
    pub(crate) fn issue(self, db: &Connection, c: Call) -> Result<()> {
        let mut rights = self.policy.intersection()?;
        let mut expiry = self.expires;
        let mut quota = self.quota;
        let id = c.grant.to_le_bytes();
        if let Some(parent) = self.parent {
            let (mask, end, left, restricted) = db
                .query_row(
                    "SELECT rights, expiry, quota, restricted FROM permission WHERE id=? AND
            revoked=0 AND revision=(SELECT policy FROM writer_scope)",
                    [parent.to_le_bytes()],
                    |r| {
                        Ok((
                            r.get::<_, u32>(0)?,
                            r.get::<_, [u8; 8]>(1)?,
                            r.get::<_, [u8; 8]>(2)?,
                            r.get::<_, bool>(3)?,
                        ))
                    },
                )
                .optional()?
                .ok_or(Error::NotFound)?;
            rights &= mask & !bit(Right::PolicyAdmin);
            expiry = expiry.min(u64::from_be_bytes(end));
            quota = quota.min(u64::from_be_bytes(left));
            if restricted && self.objects.is_none() {
                return Err(Error::NotFound);
            }
        }
        if c.now >= expiry || rights == 0 {
            return Err(Error::NotFound);
        }
        if db.execute(
            "INSERT OR IGNORE INTO permission(id, actor, rights, expiry, parent, quota,
            restricted, revision) SELECT ?, ?, ?, ?, ?, ?, ?, policy FROM writer_scope
            WHERE policy=?",
            params![
                id,
                c.actor.bytes(),
                rights,
                expiry.to_be_bytes(),
                self.parent.map(u128::to_le_bytes),
                quota.to_be_bytes(),
                self.objects.is_some(),
                self.policy.revision as i64
            ],
        )? != 1
        {
            return Err(Error::NotFound);
        }
        for (object, range) in self.objects.into_iter().flatten() {
            if range.start > range.end {
                return Err(Error::NotFound);
            }
            if let Some(parent) = self.parent {
                covers(db, parent, object, &range)?;
            }
            db.execute(
                "INSERT INTO grant_range VALUES(?,?,?,?)",
                params![
                    id,
                    object.as_bytes(),
                    range.start.to_be_bytes(),
                    range.end.to_be_bytes()
                ],
            )?;
        }
        Ok(())
    }
}
fn covers(db: &Connection, id: u128, object: ObjectId, range: &Range<u64>) -> Result<()> {
    let ok: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM permission WHERE id=?1 AND (restricted=0 OR
            EXISTS(SELECT 1 FROM grant_range WHERE grant_id=?1 AND digest=?2 AND start<=?3
            AND end>=?4)))",
        params![
            id.to_le_bytes(),
            object.as_bytes(),
            range.start.to_be_bytes(),
            range.end.to_be_bytes()
        ],
        |r| r.get(0),
    )?;
    if ok { Ok(()) } else { Err(Error::NotFound) }
}
pub(crate) fn access(
    db: &Connection,
    c: Call,
    right: Right,
    range: Option<(ObjectId, Range<u64>)>,
    consume: bool,
) -> Result<()> {
    let mut grant = Some(c.grant);
    while let Some(id) = grant {
        let (parent, restricted, left) = db
            .query_row(
                "SELECT parent, restricted, quota FROM permission WHERE id=? AND (actor=? OR ?)
            AND rights & ? AND expiry>? AND revoked=0 AND revision=(SELECT policy FROM
            writer_scope)",
                params![
                    id.to_le_bytes(),
                    c.actor.bytes(),
                    id != c.grant,
                    bit(right),
                    c.now.to_be_bytes()
                ],
                |r| {
                    Ok((
                        r.get::<_, Option<[u8; 16]>>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, [u8; 8]>(2)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if let Some((object, ref bytes)) = range {
            covers(db, id, object, bytes)?;
            let remaining = u64::from_be_bytes(left)
                .checked_sub(bytes.end.checked_sub(bytes.start).ok_or(Error::NotFound)?)
                .ok_or(Error::NotFound)?;
            if consume {
                db.execute(
                    "UPDATE permission SET quota=? WHERE id=?",
                    params![remaining.to_be_bytes(), id.to_le_bytes()],
                )?;
            }
        } else if restricted {
            return Err(Error::NotFound);
        }
        grant = parent.map(u128::from_le_bytes);
    }
    Ok(())
}
pub(crate) fn check(db: &Connection, c: Call, right: Right) -> Result<()> {
    access(db, c, right, None, false)
}
/// Whether the grant of this caller still stands, whatever its rights are. A
/// withdrawal and an expiry of a parent are kept in the grant itself.
pub(crate) fn standing(db: &Connection, c: Call) -> Result<()> {
    let ok: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM permission WHERE id=? AND actor=? AND expiry>? AND
            revoked=0 AND revision=(SELECT policy FROM writer_scope))",
        params![c.grant.to_le_bytes(), c.actor.bytes(), c.now.to_be_bytes()],
        |r| r.get(0),
    )?;
    if ok { Ok(()) } else { Err(Error::NotFound) }
}
