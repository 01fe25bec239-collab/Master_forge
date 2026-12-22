//! Tier P calibration. The frozen evaluator decides the rational inequality.
use super::Precision::{self, *};

#[derive(Clone, Copy, Debug)]
pub struct Scope<'a> {
    pub op: &'a str,
    pub implementation: &'a str,
    pub device: &'a str,
    pub torch_version: &'a str,
    pub t: usize,
    pub d: usize,
    pub chunk: usize,
    pub precision: Precision,
    pub lambda: f64,
    pub iid_normal_f32: bool,
    pub attested: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NoCalibratedPolicyForScope;

/// Sequential, single-precision-mode calibration on normal f32 inputs,
/// seeds 0, 1 and 2. The population attestation is specific to this workload.
pub fn tier_p_threshold(scope: &Scope<'_>) -> Result<f64, NoCalibratedPolicyForScope> {
    if scope.op != "linrec"
        || scope.implementation != "seq"
        || scope.torch_version != "2.15.0"
        || !matches!(scope.device, "cpu" | "mps")
        || (scope.device == "mps" && scope.t > 4096)
        || scope.d != 256
        || scope.chunk != 1
        || !scope.attested
        || !scope.iid_normal_f32
        || !(1024..=65536).contains(&scope.t)
    {
        return Err(NoCalibratedPolicyForScope);
    }
    let c = match (scope.precision, scope.lambda) {
        (F32, 1.) => 0.258,
        (Bf16, 1.) => 0.273,
        (F16, 1.) => 0.261,
        (F32, 0.9) => 0.310,
        (F32, 0.99) => 0.122,
        (F32, 0.999) => 0.153,
        (F16, 0.9) => 0.208,
        _ => return Err(NoCalibratedPolicyForScope),
    };
    let factor = if scope.lambda == 1. {
        (scope.t as f64).sqrt()
    } else {
        1. / (1. - scope.lambda)
    };
    Ok(4. * c * scope.precision.u() * factor)
}
