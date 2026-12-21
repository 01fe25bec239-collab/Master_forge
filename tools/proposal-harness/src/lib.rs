#![forbid(unsafe_code)]
//! TEST ONLY. Stands in for the service until it exists: builds a proposed
//! design and answers with test values. Nothing here is a stored identity, and
//! nothing may use an answer of this program as one.
//!
//! `test_form` is a digest of the design as this build holds it. Two proposals
//! of the same design give the same value, whatever the order of their tables.
//! `test_root` is the ordered root. It is missing, with the reason in `note`,
//! for a design that the present encoding cannot express.
mod build;
mod learning;

pub use build::{Design, Part};
use mf_air::{InfoFlow, Kind, Role, Row};
use mf_types::{Area, ErrorCode, ObjectType};
use mf_wire::Message;
use mf_wire::record::{Proposal, ProposalAnswer};

/// Why a proposal was refused, with the place of the fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: ErrorCode,
    pub detail: String,
}
/// The tables of the proposal do not fit together.
pub const TABLES: ErrorCode = ErrorCode::of(Area::Tools, 1);
/// The name and version are not in the registry.
pub const UNKNOWN_OPERATION: ErrorCode = ErrorCode::of(Area::Tools, 2);
/// The graph library refused the design.
pub const GRAPH: ErrorCode = ErrorCode::of(Area::Tools, 3);
/// The learning record was refused.
pub const LEARNING: ErrorCode = ErrorCode::of(Area::Tools, 4);
/// A library reference of the proposal is not in the pinned library.
pub const ORIGIN: ErrorCode = ErrorCode::of(Area::Tools, 6);
/// Only proposals are answered here.
pub const NOT_A_PROPOSAL: ErrorCode = ErrorCode::of(Area::Tools, 5);

pub(crate) fn refuse<T>(code: ErrorCode, detail: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal {
        code,
        detail: detail.into(),
    })
}

pub fn answer(message: Message) -> Message {
    let result = match &message {
        Message::Proposal(p) => check(p),
        _ => refuse(NOT_A_PROPOSAL, "send a design proposal"),
    };
    match result {
        Ok(answer) => Message::ProposalAnswer(answer),
        Err(Refusal { code, detail }) => Message::Failure { code, detail },
    }
}

/// Compare each origin with its library row. Origins change no digest.
fn origins(proposal: &Proposal) -> Result<(), Refusal> {
    for o in &proposal.origins {
        let known = include_str!("../../../schemas/library/v1.tsv")
            .lines()
            .any(|line| {
                let mut row = line.split('\t');
                row.next() == Some(o.name())
                    && row.next() == Some(&o.version().to_string())
                    && row.next_back() == Some(o.licence())
                    && ObjectType::BLOB.id_of(line.as_bytes()).as_bytes() == o.reference()
            });
        if !known {
            return refuse(ORIGIN, format!("unknown library reference {}", o.name()));
        }
    }
    Ok(())
}

/// The rows without the contract of each slot. The class and the writing axis
/// bind the use of a slot, and no digest may depend on them.
fn meaning(part: &Part) -> Vec<Row> {
    let mut rows = part.graph.rows().to_vec();
    for row in &mut rows {
        if let Kind::Op(op) = &mut row.kind
            && let Role::Mechanism(slot) = &mut op.role
        {
            slot.class = InfoFlow::DerivedFromRegions;
            slot.writing = None;
        }
    }
    rows
}

pub fn check(proposal: &Proposal) -> Result<ProposalAnswer, Refusal> {
    origins(proposal)?;
    let design = Design::build(proposal)?;
    let learning = match &proposal.learning {
        Some(record) => learning::check(record, &design)?,
        None => String::new(),
    };
    let root = design.root();
    let mut form = blake3::Hasher::new_derive_key("proposal-harness/1 normal form");
    form.update(format!("{:?}", meaning(root)).as_bytes());
    form.update(learning.as_bytes());
    let (test_root, note) = match root.graph.ordered(root.at) {
        Ok(digest) => (Some(digest.as_bytes().to_vec()), None),
        Err(mf_air::Error::Unsupported(why)) => {
            (None, Some(format!("no root in this profile: {why}")))
        }
        Err(e) => return refuse(GRAPH, e.to_string()),
    };
    Ok(ProposalAnswer {
        test_form: Some(form.finalize().as_bytes().to_vec()),
        test_root,
        note,
    })
}
