//! The stable form of each verified result in the control chain. The form has
//! no names of Rust types in it, and every result can be read back in full.
use super::*;
use crate::ledger::{Answer, Balance, Key, Phase, State};
use mf_types::segment::{SegmentError, SegmentHandle};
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
    pub(super) fn update<T: Outcome>(result: &Result<T>) -> Self {
        match result {
            Ok(value) => Self::of(value.name(), value),
            Err(e) => Self::of(&format!("Aborted.{}", e.name()), &()),
        }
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
                out.extend(request.raw().to_le_bytes());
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
    pub(super) fn recover<T: Outcome>(&self) -> Result<T> {
        for refused in ["Aborted.", "Refused."] {
            if let Some(name) = self.outcome.strip_prefix(refused) {
                let known = ERRORS.iter().find(|(_, known)| *known == name);
                return Err(known.map_or(Error::RecoveryOnly, |&(e, _)| e));
            }
        }
        let mut input = self.result.as_slice();
        let value = T::read(&mut input).filter(|_| input.is_empty());
        value.ok_or(Error::RecoveryOnly)
    }
}

const ERRORS: [(Error, &str); 4] = [
    (Error::NotFound, "NotFound"),
    (Error::Conflict, "Conflict"),
    (Error::Unavailable, "Unavailable"),
    (Error::RecoveryOnly, "RecoveryOnly"),
];
impl Error {
    fn name(self) -> &'static str {
        ERRORS.iter().find(|(e, _)| *e == self).unwrap().1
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
impl Outcome for ObjectId {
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
// Name every field once. Its order in this list is the stored order.
macro_rules! fields {
    ($($t:ty { $($f:ident),* })*) => {$(
        impl Outcome for $t {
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
    Cell { generation, object }
    Listing { generation, entries }
    Occupancy { cpu, plain, shared }
    Holds { occupancy, money, quarantined, stopped, billed }
    Key { lease, generation, operation, attempt }
    Balance { spent, held, reserved, excess, inclusive }
    State { phase, stopped, frozen, waiting, ops, meters }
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
    fn write(&self, out: &mut Vec<u8>) {
        self.id().write(out);
        self.pin().write(out);
    }
    fn read(input: &mut &[u8]) -> Option<Self> {
        Some(Self::new(Outcome::read(input)?, Outcome::read(input)?))
    }
}
impl Outcome for DecisionReceipt {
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
