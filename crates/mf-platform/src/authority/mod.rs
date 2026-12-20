//! Who may do what: the effective right, grants and their withdrawal.
use crate::broker::{Error, Result};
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
pub struct Permit {
    rights: u32,
    expires: u64,
}
impl Permit {
    pub fn new(rights: impl IntoIterator<Item = Right>, expires: u64) -> Self {
        Self {
            rights: rights.into_iter().fold(0, |bits, r| bits | bit(r)),
            expires,
        }
    }
    pub(crate) fn issue(self, db: &Connection, c: Call) -> Result<()> {
        if c.now >= self.expires || self.rights == 0 {
            return Err(Error::NotFound);
        }
        db.execute(
            "INSERT INTO permission(id,actor,rights,expiry) VALUES(?,?,?,?)",
            params![
                c.grant.to_le_bytes(),
                c.actor.bytes(),
                self.rights,
                self.expires.to_be_bytes()
            ],
        )?;
        Ok(())
    }
}
fn bit(right: Right) -> u32 {
    if right == Right::Unspecified {
        0
    } else {
        1 << (right as u32)
    }
}
pub(crate) fn check(db: &Connection, c: Call, right: Right) -> Result<()> {
    let ok:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM permission WHERE id=? AND actor=? AND rights & ? AND expiry>? AND revoked=0)",params![c.grant.to_le_bytes(),c.actor.bytes(),bit(right),c.now.to_be_bytes()],|r|r.get(0))?;
    if ok { Ok(()) } else { Err(Error::NotFound) }
}
