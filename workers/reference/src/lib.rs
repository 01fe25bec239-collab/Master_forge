#![forbid(unsafe_code)]
//! The slow exact interpreter that judges every fast route. It shares no code
//! with an engine, the compiler or the comparison library.

/// One causal convolution step. The next lag is the current input.
pub fn two_tap<const N: usize>(x: [f64; N], lag: [f64; N]) -> [f64; N] {
    let mut u = [0.; N];
    for i in 0..N {
        u[i] = (3. * x[i] + lag[i]) / 4.;
    }
    u
}
