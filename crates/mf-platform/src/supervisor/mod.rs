//! Starts, limits, watches and stops every outside program. It frees nothing.
mod grant;
pub use grant::{Input, Permit};
mod placement;
pub use placement::*;
