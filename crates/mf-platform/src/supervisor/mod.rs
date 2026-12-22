//! Starts, limits, watches and stops every outside program. It frees nothing.
mod grant;
pub use grant::{Input, Permit};
mod observe;
pub use observe::Observation;
mod placement;
pub use placement::*;
mod limits;
pub use limits::{Limits, MARGIN, Usage};
mod report;
pub use report::{Facts, Output};
mod job;
pub use job::{Handle, JobManifest, UsageReport, launch, reconcile, run, spawn};
