//! The stable form of each verified result in the control chain. The form has
//! no names of Rust types in it, and every result can be read back in full.
use super::*;
use crate::ledger::{Answer, Balance, Key, Phase, State};
use mf_types::{
    Bytes,
    segment::{SegmentError, SegmentHandle},
};
use mf_wire::record::{Meter, Pin};

/// What the chain keeps as the answer of one request.
pub(crate) struct Answered {
    pub(crate) outcome: String,
    pub(crate) result: Vec<u8>,
}
impl Answered {
    pub(crate) fn of(outcome: &str, value: &impl Outcome) -> Self {
        let mut result = Vec::new();
        value.write(&mut result);
        Self {
            outcome: outcome.into(),
            result,
        }
    }
    pub(super) fn update<T: Outcome>(result: &Result<T>, operation: Operation) -> Self {
        let e = match result {
            Ok(value) => return Self::of(value.name(), value),
            Err(e) => e,
        };
        let mut abort = Self::of(&format!("Aborted.{}", e.name()), &());
        // Two operations can share a stored name. The purpose stands beside it
        // if the name alone would read as another one.
        if let Error::CatalogFull(purpose) = e
            && Operation::named(operation.name()).map(Operation::purpose) != Some(*purpose)
        {
            abort.result.push(purpose.code());
        }
        abort
    }
    pub(super) fn access<T: Outcome>(result: &Result<T>) -> Self {
        match result {
            Ok(value) => Self::of("Allowed", value),
            Err(e) => Self::of(&format!("Refused.{}", e.name()), &()),
        }
    }
    /// A refused segment call keeps its kind and every value that came with it.
    pub(super) fn segment<T: Outcome>(result: &std::result::Result<T, SegmentError>) -> Self {
        let mut out = Vec::new();
        let kind = match result {
            Ok(value) => return Self::of("Allowed", value),
            Err(SegmentError::DigestMismatch { expected, actual }) => {
                expected.write(&mut out);
                actual.write(&mut out);
                "DigestMismatch"
            }
            Err(SegmentError::TooLarge { limit, size }) => {
                limit.get().write(&mut out);
                size.get().write(&mut out);
                "TooLarge"
            }
            Err(SegmentError::Conflict { request }) => {
                request.raw().write(&mut out);
                "Conflict"
            }
            Err(SegmentError::UnknownHandle) => "UnknownHandle",
            Err(SegmentError::Released) => "Released",
            Err(SegmentError::Damaged { id }) => {
                id.write(&mut out);
                "Damaged"
            }
            Err(SegmentError::Unavailable(reason)) => {
                out.extend(reason.as_bytes());
                "Unavailable"
            }
        };
        Self {
            outcome: format!("Refused.{kind}"),
            result: out,
        }
    }
    /// Read the answer as the recorded operation and disposition define it.
    /// `None` means that this operation never gives this answer.
    pub(super) fn recover<T: Outcome>(
        &self,
        operation: &str,
    ) -> Option<std::result::Result<T, Refusal>> {
        let &(_, route) = T::OPERATIONS.iter().find(|(name, _)| *name == operation)?;
        let mut input = self.result.as_slice();
        let answer = if let Some(kind) = self.outcome.strip_prefix("Aborted.") {
            Err(Refusal::Broker(Error::named(kind, operation, &mut input)?))
        } else if let Some(kind) = self.outcome.strip_prefix("Refused.") {
            Err(match route {
                Route::Access => Refusal::Broker(Error::named(kind, operation, &mut input)?),
                Route::Segment => Refusal::Segment(segment_error(kind, &mut input)?),
                Route::Update => return None,
            })
        } else {
            let value = T::read(&mut input)?;
            let name = match route {
                Route::Update => value.name(),
                Route::Access | Route::Segment => "Allowed",
            };
            if self.outcome != name {
                return None;
            }
            Ok(value)
        };
        input.is_empty().then_some(answer)
    }
}
fn text(input: &mut &[u8]) -> Option<String> {
    String::from_utf8(std::mem::take(input).to_vec()).ok()
}
fn segment_error(kind: &str, input: &mut &[u8]) -> Option<SegmentError> {
    Some(match kind {
        "DigestMismatch" => SegmentError::DigestMismatch {
            expected: Outcome::read(input)?,
            actual: Outcome::read(input)?,
        },
        "TooLarge" => SegmentError::TooLarge {
            limit: Bytes::new(Outcome::read(input)?),
            size: Bytes::new(Outcome::read(input)?),
        },
        "Conflict" => SegmentError::Conflict {
            request: RequestId::from_raw(Outcome::read(input)?),
        },
        "UnknownHandle" => SegmentError::UnknownHandle,
        "Released" => SegmentError::Released,
        "Damaged" => SegmentError::Damaged {
            id: Outcome::read(input)?,
        },
        "Unavailable" => SegmentError::Unavailable(text(input)?),
        _ => return None,
    })
}

/// A refusal in full, as the refused operation gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Broker(Error),
    Segment(SegmentError),
}
/// How an operation enters the chain. It fixes which dispositions the
/// operation can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The answer by its own name, or an abort.
    Update,
    /// Allowed, refused, or an abort of the access itself.
    Access,
    /// An access to a segment with the typed refusals of the segment store.
    Segment,
}

const FULL: &str = "CatalogFull";
const ERRORS: [(Error, &str); 4] = [
    (Error::NotFound, "NotFound"),
    (Error::Conflict, "Conflict"),
    (Error::Unavailable, "Unavailable"),
    (Error::RecoveryOnly, "RecoveryOnly"),
];
impl Error {
    fn name(self) -> &'static str {
        if matches!(self, Self::CatalogFull(_)) {
            return FULL;
        }
        ERRORS.iter().find(|(e, _)| *e == self).unwrap().1
    }
    /// The stored name of the operation tells the purpose of a full catalog, unless
    /// the result keeps one. A row from before purposes were kept has none there.
    fn named(name: &str, operation: &str, result: &mut &[u8]) -> Option<Self> {
        if name == FULL {
            let purpose = match take::<1>(result) {
                Some([code]) => Purpose::coded(code)?,
                None => Operation::named(operation)?.purpose(),
            };
            return Some(Self::CatalogFull(purpose));
        }
        ERRORS.iter().find(|(_, n)| *n == name).map(|&(e, _)| e)
    }
}
// The place in this list is the stored code. Append only.
const PURPOSES: [Purpose; 3] = [Purpose::New, Purpose::Read, Purpose::Closing];
impl Purpose {
    fn code(self) -> u8 {
        // The number of bytes is not kept. Such a refusal comes before any row.
        let kept = match self {
            Self::NewUpTo(_) => Self::New,
            other => other,
        };
        PURPOSES.iter().position(|p| *p == kept).unwrap() as u8
    }
    fn coded(code: u8) -> Option<Self> {
        PURPOSES.get(usize::from(code)).copied()
    }
}
// The place in this list is the stored code. Append only.
const ANSWERS: [(Answer, &str); 16] = [
    (Answer::Opened, "Opened"),
    (Answer::Posted, "Posted"),
    (Answer::Closed, "Closed"),
    (Answer::Held, "Held"),
    (Answer::Replay, "Replay"),
    (Answer::Invalid, "Invalid"),
    (Answer::Refused, "Refused"),
    (Answer::OpConflict, "OpConflict"),
    (Answer::SettlementConflict, "SettlementConflict"),
    (Answer::CancelRequested, "CancelRequested"),
    (Answer::Released, "Released"),
    (Answer::Admitted, "Admitted"),
    (Answer::Waits, "Waits"),
    (Answer::Stopped, "Stopped"),
    (Answer::Overflow, "Overflow"),
    (Answer::DeadlinePassed, "DeadlinePassed"),
];

/// A result which the chain can keep and give back.
pub trait Outcome: Sized {
    /// Every operation which gives this answer. A part of an answer has none.
    const OPERATIONS: &'static [(&'static str, Route)] = &[];
    fn write(&self, out: &mut Vec<u8>);
    fn read(input: &mut &[u8]) -> Option<Self>;
    /// The short answer beside the full result.
    fn name(&self) -> &'static str {
        "Done"
    }
}
fn take<const N: usize>(input: &mut &[u8]) -> Option<[u8; N]> {
    let (head, rest) = input.split_first_chunk::<N>()?;
    *input = rest;
    Some(*head)
}
macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl Outcome for $t {
            fn write(&self, out: &mut Vec<u8>) {
                out.extend(self.to_le_bytes());
            }
            fn read(input: &mut &[u8]) -> Option<Self> {
                take(input).map(<$t>::from_le_bytes)
            }
        }
    )*};
}
numbers!(u32, i32, u64, u128);
impl Outcome for () {
    const OPERATIONS: &'static [(&'static str, Route)] = &[
        ("create", Route::Update),
        ("grant", Route::Update),
        ("revoke", Route::Update),
        ("expire reviews", Route::Update),
        ("advance evidence", Route::Update),
        ("advance policy", Route::Update),
        ("invalidate campaign", Route::Update),
        ("submit", Route::Update),
        ("fund", Route::Update),
        ("record stop", Route::Update),
        ("release", Route::Segment),
        ("RIGHT_READ", Route::Access),
        ("RIGHT_EXECUTE", Route::Access),
        ("RIGHT_WRITE_NEW", Route::Access),
        ("RIGHT_TRANSFER", Route::Access),
        ("RIGHT_SHARE", Route::Access),
        ("RIGHT_PROVISION", Route::Access),
        ("RIGHT_PROMOTE", Route::Access),
        ("RIGHT_CANCEL", Route::Access),
        ("RIGHT_POLICY_ADMIN", Route::Access),
    ];
    fn write(&self, _: &mut Vec<u8>) {}
    fn read(_: &mut &[u8]) -> Option<Self> {
        Some(())
    }
}
impl Outcome for bool {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        match take(input)? {
            [0] => Some(false),
            [1] => Some(true),
            _ => None,
        }
    }
}
impl Outcome for [u8; 32] {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend(self);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        take(input)
    }
}
impl Outcome for ObjectId {
    const OPERATIONS: &'static [(&'static str, Route)] = &[("publish", Route::Update)];
    fn write(&self, out: &mut Vec<u8>) {
        out.extend(self.as_bytes());
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        take(input).map(Self::from_bytes)
    }
}
impl<T: Outcome> Outcome for Option<T> {
    fn write(&self, out: &mut Vec<u8>) {
        self.is_some().write(out);
        if let Some(value) = self {
            value.write(out);
        }
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        Some(if bool::read(input)? {
            Some(T::read(input)?)
        } else {
            None
        })
    }
}
impl<A: Outcome, B: Outcome> Outcome for (A, B) {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
        self.1.write(out);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        Some((A::read(input)?, B::read(input)?))
    }
}
fn write_all<'a, T: Outcome + 'a>(values: impl ExactSizeIterator<Item = &'a T>, out: &mut Vec<u8>) {
    (values.len() as u64).write(out);
    values.for_each(|v| v.write(out));
}
impl<T: Outcome> Outcome for Vec<T> {
    fn write(&self, out: &mut Vec<u8>) {
        write_all(self.iter(), out);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        (0..u64::read(input)?).map(|_| T::read(input)).collect()
    }
}
impl<K: Outcome + Ord, V: Outcome> Outcome for BTreeMap<K, V> {
    fn write(&self, out: &mut Vec<u8>) {
        (self.len() as u64).write(out);
        for (k, v) in self {
            k.write(out);
            v.write(out);
        }
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        Some(Vec::<(K, V)>::read(input)?.into_iter().collect())
    }
}
// Name every field once. Its order in this list is the stored order. After the
// fields come the operations which give this answer.
macro_rules! fields {
    ($($t:ty { $($f:ident),* } $($op:literal $path:ident),*;)*) => {$(
        impl Outcome for $t {
            const OPERATIONS: &'static [(&'static str, Route)] = &[$(($op, Route::$path)),*];
            fn write(&self, out: &mut Vec<u8>) {
                let Self { $($f),* } = self;
                $($f.write(out);)*
            }
            fn read(input: &mut &[u8]) -> Option<Self> {
                $(let $f = Outcome::read(input)?;)*
                Some(Self { $($f),* })
            }
        }
    )*};
}
fields! {
    Cell { generation, object } "cell" Access;
    Listing { generation, entries } "list" Access;
    Disclosed { object, length } "read" Access, "cache" Access, "segment" Segment;
    Review { id, policy, evidence_epoch, deadline, cells, evidence, binding } "review" Update;
    Occupancy { cpu, plain, shared };
    Holds { occupancy, money, quarantined, stopped, billed } "holds" Access, "fact" Update;
    Key { lease, generation, operation, attempt };
    Balance { spent, held, reserved, excess, inclusive };
    State { phase, stopped, frozen, waiting, ops, meters } "budget" Access;
}
impl Outcome for Phase {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Open => 0,
            Self::Closed => 1,
            Self::Uncertain => 2,
        });
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        match take(input)? {
            [0] => Some(Self::Open),
            [1] => Some(Self::Closed),
            [2] => Some(Self::Uncertain),
            _ => None,
        }
    }
}
impl Outcome for Meter {
    fn write(&self, out: &mut Vec<u8>) {
        (*self as i32).write(out);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        Self::try_from(i32::read(input)?).ok()
    }
}
impl Outcome for Answer {
    const OPERATIONS: &'static [(&'static str, Route)] = &[
        ("stop", Route::Update),
        ("delegate", Route::Update),
        ("reserve", Route::Update),
        ("settle", Route::Update),
        ("close", Route::Update),
    ];
    fn write(&self, out: &mut Vec<u8>) {
        let code = ANSWERS.iter().position(|(a, _)| a == self).unwrap();
        out.push(code as u8);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        let [code] = take(input)?;
        ANSWERS.get(usize::from(code)).map(|&(a, _)| a)
    }
    fn name(&self) -> &'static str {
        ANSWERS.iter().find(|(a, _)| a == self).unwrap().1
    }
}
impl Outcome for Pin {
    const OPERATIONS: &'static [(&'static str, Route)] = &[
        ("pin campaign", Route::Update),
        ("campaign", Route::Access),
        ("start work", Route::Update),
        ("running pin", Route::Access),
    ];
    fn write(&self, out: &mut Vec<u8>) {
        for bytes in [&self.campaign, &self.content] {
            bytes.is_some().write(out);
            if let Some(bytes) = bytes {
                (bytes.len() as u64).write(out);
                out.extend(bytes);
            }
        }
        self.generation.write(out);
        self.valid.write(out);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        let mut bytes = || -> Option<Option<Vec<u8>>> {
            if !bool::read(input)? {
                return Some(None);
            }
            let length = usize::try_from(u64::read(input)?).ok()?;
            let (head, rest) = input.split_at_checked(length)?;
            *input = rest;
            Some(Some(head.to_vec()))
        };
        Some(Self {
            campaign: bytes()?,
            content: bytes()?,
            generation: Outcome::read(input)?,
            valid: Outcome::read(input)?,
        })
    }
}
impl Outcome for SegmentHandle {
    const OPERATIONS: &'static [(&'static str, Route)] =
        &[("seal", Route::Segment), ("seal replay", Route::Segment)];
    fn write(&self, out: &mut Vec<u8>) {
        self.id().write(out);
        self.pin().write(out);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        Some(Self::new(Outcome::read(input)?, Outcome::read(input)?))
    }
}
impl Outcome for DecisionReceipt {
    const OPERATIONS: &'static [(&'static str, Route)] = &[("decide", Route::Update)];
    fn write(&self, out: &mut Vec<u8>) {
        self.request.raw().write(out);
        out.push(match self.action {
            Action::Accept => 0,
            Action::Reject => 1,
            Action::Modify => 2,
            Action::Cancel => 3,
        });
        self.cells.write(out);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        Some(Self {
            request: RequestId::from_raw(Outcome::read(input)?),
            action: match take(input)? {
                [0] => Action::Accept,
                [1] => Action::Reject,
                [2] => Action::Modify,
                [3] => Action::Cancel,
                _ => return None,
            },
            cells: Outcome::read(input)?,
        })
    }
    fn name(&self) -> &'static str {
        self.action.name()
    }
}

#[test]
fn an_answer_is_read_only_as_its_operation_gives_it() {
    let receipt = DecisionReceipt {
        request: RequestId::from_raw(1),
        action: Action::Reject,
        cells: BTreeMap::new(),
    };
    let kept = |outcome| Answered::of(outcome, &receipt);
    let read = |outcome, operation| kept(outcome).recover::<DecisionReceipt>(operation);
    assert_eq!(read("Rejected", "decide"), Some(Ok(receipt.clone())));
    // Another action, another way into the chain and another operation.
    for (outcome, operation) in [
        ("Accepted", "decide"),
        ("Allowed", "decide"),
        ("Rejected", "publish"),
        ("Refused.Conflict", "decide"),
        // An abort has no values beside it.
        ("Aborted.Conflict", "decide"),
        ("Aborted.Other", "decide"),
    ] {
        assert_eq!(read(outcome, operation), None, "{outcome} {operation}");
    }
    let empty = |outcome: &str, operation| Answered::of(outcome, &()).recover::<()>(operation);
    assert_eq!(empty("Done", "fund"), Some(Ok(())));
    assert_eq!(empty("Done", "review"), None);
    assert_eq!(
        empty("Aborted.Conflict", "fund"),
        Some(Err(Refusal::Broker(Error::Conflict)))
    );
    // One word is another refusal in an access and in a segment call.
    assert_eq!(
        empty("Refused.NotFound", "RIGHT_READ"),
        Some(Err(Refusal::Broker(Error::NotFound)))
    );
    assert_eq!(empty("Refused.NotFound", "release"), None);
    // Every kind of segment refusal comes back with its values.
    let id = ObjectId::from_bytes([7; 32]);
    for refused in [
        SegmentError::DigestMismatch {
            expected: id,
            actual: ObjectId::from_bytes([8; 32]),
        },
        SegmentError::TooLarge {
            limit: Bytes::new(1),
            size: Bytes::new(2),
        },
        SegmentError::Conflict {
            request: RequestId::from_raw(3),
        },
        SegmentError::UnknownHandle,
        SegmentError::Released,
        SegmentError::Damaged { id },
        SegmentError::Unavailable("why".into()),
    ] {
        let kept = Answered::segment::<SegmentHandle>(&Err(refused.clone()));
        assert_eq!(
            kept.recover::<SegmentHandle>("seal"),
            Some(Err(Refusal::Segment(refused)))
        );
    }
}

#[cfg(test)]
#[test]
fn a_full_catalog_reads_back_with_the_purpose_that_was_told() {
    let full = |purpose| Err::<(), _>(Error::CatalogFull(purpose));
    let back = |row: &Answered, name| row.recover::<()>(name);
    let told = |purpose| Some(Err(Refusal::Broker(Error::CatalogFull(purpose))));
    // Written out, for the code of a kept purpose never changes.
    let rows: [(_, _, &[u8]); 5] = [
        (Operation::Grant, Purpose::New, &[]),
        (Operation::GrantCancel, Purpose::Closing, &[2]),
        (Operation::Revoke, Purpose::Closing, &[]),
        (Operation::Release, Purpose::Closing, &[]),
        (Operation::RefusedRelease, Purpose::Read, &[1]),
    ];
    for (operation, purpose, kept) in rows {
        let mut row = Answered::update(&full(purpose), operation);
        assert_eq!(row.outcome, "Aborted.CatalogFull");
        assert_eq!(row.result, kept, "{operation:?}");
        // It takes no more room than the abort which is counted before.
        let counted = Answered::update::<()>(&Err(Error::RecoveryOnly), operation);
        let bytes = |row: &Answered| row.outcome.len() + row.result.len();
        assert!(bytes(&row) <= bytes(&counted));
        assert_eq!(back(&row, operation.name()), told(purpose));
        // A row from before has nothing there, and its name tells the purpose.
        row.result.clear();
        let by_name = Operation::named(operation.name()).unwrap().purpose();
        assert_eq!(back(&row, operation.name()), told(by_name));
        // An unknown purpose or one byte more is no answer.
        for wrong in [&[3][..], &[2, 0]] {
            row.result = wrong.into();
            assert_eq!(back(&row, operation.name()), None);
        }
    }
    // No other refusal keeps a purpose.
    let row = Answered::update::<()>(&Err(Error::Conflict), Operation::GrantCancel);
    assert!(row.result.is_empty());
}
