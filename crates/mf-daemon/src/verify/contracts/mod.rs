//! Contracts with a content hash, checked before use.

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_contracts_never_enter_the_store() {
        let mut store = Contracts::default();
        let mut c = Contract::default();
        assert_eq!(store.put_contract(c.clone()), Err(Error::Empty));
        c.clauses.insert(Clause::Shape);
        c.domain = (4, 5);
        c.guarantee = (5, 4);
        assert_eq!(store.put_contract(c.clone()), Err(Error::Contradiction));
        c.guarantee = (4, 4);
        c.preserve = true;
        assert_eq!(store.put_contract(c.clone()), Err(Error::Unrealizable));
        c.guarantee = (8, 9);
        assert_eq!(store.put_contract(c.clone()), Err(Error::Contradiction));
        c.domain = (0, 0);
        assert_eq!(store.put_contract(c), Err(Error::EmptyDomain));
    }
    #[test]
    fn content_version_and_attachment() {
        let mut db = Contracts::default();
        let mut c = Contract::standard(false);
        let a = db.put_contract(c.clone()).unwrap();
        assert_eq!(db.put_contract(c.clone()), Ok(a));
        let subject = Subject::Air(SemDigest::from_bytes([9; 32]));
        db.attach(subject.clone(), a).unwrap();
        assert_eq!(db.applicability(&subject), Some(a));
        c.supersedes = Some(a);
        c.clauses.insert(Clause::Numeric("out".into()));
        let b = db.put_contract(c).unwrap();
        assert_ne!(a, b);
        assert_eq!(
            db.diff(a, b).unwrap(),
            vec![
                Change::Added(&Clause::Numeric("out".into())),
                Change::Supersedes(None, Some(a))
            ]
        );
        db.attach(subject.clone(), b).unwrap();
        assert_eq!(db.attach(subject, a), Err(Error::StaleVersion));
    }
}

use mf_types::{ObjectId, ObjectType, SemDigest};
use std::collections::{BTreeMap, BTreeSet};

/// Versioned, length-delimited fields. A schema change requires a new tag.
pub(super) struct Record(Vec<u8>);
impl Record {
    pub fn new(tag: &'static str) -> Self {
        Self(tag.as_bytes().to_vec())
    }
    pub fn field(&mut self, value: impl AsRef<[u8]>) {
        let b = value.as_ref();
        self.0.extend((b.len() as u64).to_le_bytes());
        self.0.extend(b);
    }
    pub fn finish(self) -> ObjectId {
        ObjectType::BLOB.id_of(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subject {
    Air(SemDigest),
    Local(String),
}

/// Fixed templates. Port selectors are resolved only against the attached node.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Clause {
    Shape,
    Carry(String),
    Reset(String),
    Causality(String),
    Gradient(String),
    Numeric(String),
    Cost(String),
}
impl Clause {
    pub fn parts(&self) -> (&'static str, &str) {
        match self {
            Self::Shape => ("shape", ""),
            Self::Carry(p) => ("carry", p),
            Self::Reset(p) => ("reset", p),
            Self::Causality(p) => ("causality", p),
            Self::Gradient(p) => ("gradient", p),
            Self::Numeric(p) => ("numeric", p),
            Self::Cost(p) => ("cost", p),
        }
    }
}

/// Widths are closed intervals. A preserving template must admit the
/// identity at every input width, not just somewhere in the intersection.
#[derive(Clone, Debug)]
pub struct Contract {
    pub clauses: BTreeSet<Clause>,
    pub domain: (u32, u32),
    pub guarantee: (u32, u32),
    pub preserve: bool,
    pub supersedes: Option<ObjectId>,
}
impl Default for Contract {
    fn default() -> Self {
        Self {
            clauses: BTreeSet::new(),
            domain: (1, u32::MAX),
            guarantee: (1, u32::MAX),
            preserve: false,
            supersedes: None,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Empty,
    EmptyDomain,
    Contradiction,
    Unrealizable,
    MissingContract,
    StaleVersion,
    InvalidSelector,
}
impl Contract {
    pub fn standard(scan: bool) -> Self {
        let mut c = Self::default();
        c.clauses
            .extend([Clause::Shape, Clause::Causality("out".into())]);
        if scan {
            c.clauses.extend([
                Clause::Carry("state".into()),
                Clause::Reset("state".into()),
                Clause::Causality("state".into()),
            ]);
        }
        c
    }
    pub fn validate(&self) -> Result<(), Error> {
        if self.clauses.is_empty() {
            return Err(Error::Empty);
        }
        if self.domain.0 == 0 || self.domain.0 > self.domain.1 {
            return Err(Error::EmptyDomain);
        }
        if self.guarantee.0 == 0
            || self.guarantee.0 > self.guarantee.1
            || (self.preserve
                && (self.domain.1 < self.guarantee.0 || self.domain.0 > self.guarantee.1))
        {
            return Err(Error::Contradiction);
        }
        if self.preserve && (self.domain.0 < self.guarantee.0 || self.domain.1 > self.guarantee.1) {
            return Err(Error::Unrealizable);
        }
        for c in &self.clauses {
            let p = c.parts().1;
            if c != &Clause::Shape && (p.trim().is_empty() || p.contains(['.', '/'])) {
                return Err(Error::InvalidSelector);
            }
        }
        Ok(())
    }
    fn id(&self) -> ObjectId {
        let mut r = Record::new("contract/1");
        for w in [
            self.domain.0,
            self.domain.1,
            self.guarantee.0,
            self.guarantee.1,
        ] {
            r.field(w.to_le_bytes());
        }
        r.field([u8::from(self.preserve)]);
        r.field(self.supersedes.as_ref().map_or(&[][..], |x| x.as_bytes()));
        for c in &self.clauses {
            let (name, port) = c.parts();
            r.field(name);
            r.field(port);
        }
        r.finish()
    }
}

#[derive(Default, Debug, Clone)]
pub struct Contracts {
    records: BTreeMap<ObjectId, Contract>,
    attached: BTreeMap<Subject, ObjectId>,
}
impl Contracts {
    pub fn put_contract(&mut self, c: Contract) -> Result<ObjectId, Error> {
        c.validate()?;
        if let Some(id) = c.supersedes {
            self.get(id)?;
        }
        let id = c.id();
        self.records.entry(id).or_insert(c);
        Ok(id)
    }
    pub fn get(&self, id: ObjectId) -> Result<&Contract, Error> {
        self.records.get(&id).ok_or(Error::MissingContract)
    }
    pub fn attach(&mut self, subject: Subject, id: ObjectId) -> Result<(), Error> {
        let c = self.get(id)?;
        if let Some(old) = self.applicability(&subject)
            && old != id
            && c.supersedes != Some(old)
        {
            return Err(Error::StaleVersion);
        }
        self.attached.insert(subject, id);
        Ok(())
    }
    pub fn applicability(&self, subject: &Subject) -> Option<ObjectId> {
        self.attached.get(subject).copied()
    }
    pub fn diff(&self, a: ObjectId, b: ObjectId) -> Result<Vec<Change<'_>>, Error> {
        let (a, b) = (self.get(a)?, self.get(b)?);
        let mut changes: Vec<_> = a
            .clauses
            .difference(&b.clauses)
            .map(Change::Removed)
            .chain(b.clauses.difference(&a.clauses).map(Change::Added))
            .collect();
        if a.domain != b.domain {
            changes.push(Change::Domain(a.domain, b.domain));
        }
        if a.guarantee != b.guarantee {
            changes.push(Change::Guarantee(a.guarantee, b.guarantee));
        }
        if a.preserve != b.preserve {
            changes.push(Change::Preserve(a.preserve, b.preserve));
        }
        if a.supersedes != b.supersedes {
            changes.push(Change::Supersedes(a.supersedes, b.supersedes));
        }
        Ok(changes)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change<'a> {
    Added(&'a Clause),
    Removed(&'a Clause),
    Domain((u32, u32), (u32, u32)),
    Guarantee((u32, u32), (u32, u32)),
    Preserve(bool, bool),
    Supersedes(Option<ObjectId>, Option<ObjectId>),
}

#[test]
fn diff_includes_non_clause_changes() {
    let mut db = Contracts::default();
    let c = Contract::standard(false);
    let a = db.put_contract(c.clone()).unwrap();
    assert!(db.diff(a, a).unwrap().is_empty());
    for change in [
        Contract {
            domain: (1, 3),
            ..c.clone()
        },
        Contract {
            guarantee: (2, 4),
            ..c.clone()
        },
        Contract {
            preserve: true,
            ..c.clone()
        },
        Contract {
            supersedes: Some(a),
            ..c.clone()
        },
    ] {
        let b = db.put_contract(change).unwrap();
        assert_ne!(a, b);
        assert_eq!(db.diff(a, b).unwrap().len(), 1);
    }
}
