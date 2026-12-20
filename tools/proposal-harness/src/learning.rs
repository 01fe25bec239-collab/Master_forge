//! The learning record of a proposal. `mf-air` does not know it yet, so a
//! proposal with one is refused and never gets a root.
use crate::{Design, LEARNING, Refusal, refuse};
use mf_wire::record::Learning;

/// Checks the record and gives its normal form as text, with every node named
/// by its place in the built graph.
pub(crate) fn check(_record: &Learning, _design: &Design) -> Result<String, Refusal> {
    refuse(LEARNING, "learning records are not checked in this build")
}
