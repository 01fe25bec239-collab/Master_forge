#![forbid(unsafe_code)]
//! Test inputs, gradient probes and the calibrated screen.

mod generator;
pub use generator::*;
mod gradient;
pub use gradient::*;

pub mod bounds;
pub mod screen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precision {
    F32,
    Bf16,
    F16,
}

impl Precision {
    fn u(self) -> f64 {
        match self {
            Self::F32 => 1. / 16777216.,
            Self::Bf16 => 1. / 256.,
            Self::F16 => 1. / 2048.,
        }
    }
}
