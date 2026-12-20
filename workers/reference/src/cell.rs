//! Independent four-channel state-step calculation. Carry is a value, so
//! a caller can checkpoint or reset without sharing mutable stream state.
use super::{Error, arithmetic, two_tap};

#[derive(Debug, Clone, Copy, Default)]
pub struct Carry {
    pub lag: [f64; 4],
    pub h: [f64; 4],
}
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub state: Carry,
    pub y: [f64; 4],
}
pub struct Readout {
    pub weights: [[f64; 4]; 4],
    pub bias: [f64; 4],
}
impl Readout {
    pub fn identity() -> Self {
        let mut weights = [[0.; 4]; 4];
        for (i, row) in weights.iter_mut().enumerate() {
            row[i] = 1.
        }
        Self {
            weights,
            bias: [0.; 4],
        }
    }
}
pub fn trace(model: &Readout, mut state: Carry, inputs: &[[f64; 4]]) -> Result<Vec<Frame>, Error> {
    arithmetic()?;
    let mut frames = Vec::with_capacity(inputs.len());
    for &x in inputs {
        let u = two_tap(x, state.lag);
        let h = std::array::from_fn(|j| {
            let old = state.h[j];
            let shifted = state.h[(j + 1) % 4];
            (old / 2. + u[j] / 4.) + (u[j] * shifted) / 8.
        });
        let mut y = model.bias;
        for (r, row) in y.iter_mut().zip(&model.weights) {
            for (&w, v) in row.iter().zip(h) {
                *r += w * v
            }
        }
        state = Carry { lag: x, h };
        frames.push(Frame { state, y });
    }
    Ok(frames)
}
