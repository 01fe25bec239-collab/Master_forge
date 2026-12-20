//! Replay of a one-sided, spread-adaptive test in the registered order.
//! The receipt slice must come from the independent immutable record. Only
//! IDs are registered before observation. Reading one prefix never scores
//! another block, and callers can resume with the same plan.
use super::{Probability, Unit, Value, require};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    pub id: u64,
    pub value: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Test for a mean strictly above the margin.
    Gain,
    /// Test for a mean strictly below the ceiling.
    Harm,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub order: Vec<u64>,
    pub unit: Unit,
    pub lower: f64,
    pub upper: f64,
    pub margin: f64,
    pub alpha: f64,
    pub direction: Direction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Continue,
    Pass,
    /// The plan ended without rejection or superiority is impossible under
    /// the registered bounds. Neither result implies harm or equality.
    Fail,
    Stop(&'static str),
}

// Each entry x brackets one factor between x and x.next_up(). The exact
// integer check below verifies (1000*x)^23 <= 980^j < (1000*next_up(x))^23.
pub(super) const FACTORS: [f64; 24] = [
    0.0009999999999999998,
    0.0013491284717082417,
    0.0018201476331738162,
    0.002455612994627164,
    0.003312937406548245,
    0.0044695781801614995,
    0.0060300351793817885,
    0.008135292145906286,
    0.01097555425970661,
    0.014807432744548862,
    0.019977129108575784,
    0.026951713663371075,
    0.03636132426458196,
    0.049056097834363266,
    0.06618297829924451,
    0.08928934036595947,
    0.12046279130776393,
    0.1625197815347524,
    0.21926006448433788,
    0.2958099957044053,
    0.3990856874207059,
    0.53841786355053,
    0.7263948693923432,
    0.98,
];

#[derive(Clone)]
struct Wealth {
    low: [f64; 24],
    high: [f64; 24],
    peak_low: f64,
    peak_high: f64,
}

impl Wealth {
    fn new() -> Self {
        Self {
            low: [1.; 24],
            high: [1.; 24],
            peak_low: 1.,
            peak_high: 1.,
        }
    }
    fn observe(&mut self, x: f64, d: f64, a: f64, b: f64) -> Result<(), &'static str> {
        if d >= b {
            return Ok(());
        }
        if d <= a {
            if x > d {
                self.peak_low = f64::INFINITY;
                self.peak_high = f64::INFINITY;
            }
            return Ok(());
        }
        if x == d {
            return Ok(());
        }
        let num = x - d;
        let den = d - a;
        let (den_lo, den_hi) = (den.next_down(), den.next_up());
        if den_lo <= 0. || !den_hi.is_finite() || !num.is_finite() {
            return Err("Indeterminate normalization. Rescale the registered inputs.");
        }
        let positive = x > d;
        let lo = (num.next_down() / if positive { den_hi } else { den_lo })
            .next_down()
            .max(-1.);
        let hi = (num.next_up() / if positive { den_lo } else { den_hi }).next_up();
        if !hi.is_finite() {
            return Err("Unbounded normalization. Rescale the registered inputs.");
        }
        let (mut lower, mut upper) = (0., 0.);
        // Monotone products of positive factors. Round every operation
        // outwards, reversing the lambda endpoints for a negative gain.
        for (j, &lambda) in FACTORS.iter().enumerate() {
            let (l, h) = if positive {
                (lambda, lambda.next_up())
            } else {
                (lambda.next_up(), lambda)
            };
            let fl = (1. + (l * lo).next_down()).next_down();
            let fh = (1. + (h * hi).next_up()).next_up();
            self.low[j] = (self.low[j] * fl).next_down().max(0.);
            self.high[j] = (self.high[j] * fh).next_up();
            lower = (lower + self.low[j]).next_down().max(0.);
            upper = (upper + self.high[j]).next_up();
        }
        self.peak_low = self.peak_low.max((lower / 24.).next_down());
        self.peak_high = self.peak_high.max((upper / 24.).next_up());
        Ok(())
    }
    fn p_upper(&self) -> f64 {
        if self.peak_low.is_infinite() {
            0.
        } else {
            (1. / self.peak_low).next_up().min(1.)
        }
    }
    fn decide(&self, alpha: f64, finished: bool) -> Decision {
        if self.p_upper() <= alpha {
            Decision::Pass
        } else if self.peak_high > 1. && (1. / self.peak_high).next_down() <= alpha {
            Decision::Stop("Unresolved numerical boundary. Withhold the decision.")
        } else if finished {
            Decision::Fail
        } else {
            Decision::Continue
        }
    }
}

#[derive(Clone)]
pub struct Sequential<'a> {
    plan: Plan,
    receipts: &'a [Block],
    seen: usize,
    wealth: Wealth,
    stopped: Option<&'static str>,
}

impl<'a> Sequential<'a> {
    pub fn new(plan: &Plan, receipts: &'a [Block]) -> Result<Self, &'static str> {
        if plan.order.is_empty()
            || plan.order.len() != receipts.len()
            || plan.order.iter().copied().collect::<BTreeSet<_>>().len() != plan.order.len()
        {
            return Err(
                "Missing or repeated evidence. Bind one receipt for each distinct planned block.",
            );
        }
        if !plan.lower.is_finite()
            || !plan.upper.is_finite()
            || !plan.margin.is_finite()
            || plan.lower >= plan.upper
            || !(0. < plan.alpha && plan.alpha < 1.)
        {
            return Err(
                "Invalid plan. Supply ordered finite bounds, a finite margin and a level in (0,1).",
            );
        }
        Ok(Self {
            plan: plan.clone(),
            receipts,
            seen: 0,
            wealth: Wealth::new(),
            stopped: None,
        })
    }

    /// Conservative p for the current prefix. An invalid slot has value
    /// one for the family ledger and cannot itself be called a pass.
    pub fn p_upper(&self) -> f64 {
        if self.stopped.is_some() {
            1.
        } else {
            self.wealth.p_upper()
        }
    }

    /// An outward-rounded bound converted to its exact binary fraction for
    /// the full Holm family. Keep empty or invalid slots as missing.
    pub fn evidence(&self) -> Option<Probability> {
        (self.seen != 0 && self.stopped.is_none()).then(|| Probability::dyadic(self.p_upper()))
    }
    fn consume(&mut self, blocks: &[Block]) -> Result<Decision, &'static str> {
        let plan = &self.plan;
        if blocks.is_empty() {
            return Err("Missing block. Supply the next registered receipt.");
        }
        let mut decision = Decision::Continue;
        for block in blocks {
            if plan.order.get(self.seen) != Some(&block.id)
                || self.receipts.get(self.seen) != Some(block)
            {
                return Err("Skipped, reordered or replaced block. Restore the original evidence.");
            }
            let x = require(block.value, plan.unit)?;
            if x < plan.lower || x > plan.upper {
                return Err("Observation outside registered bounds. Withhold the test.");
            }
            let (x, d, a, b) = match plan.direction {
                Direction::Gain => (x, plan.margin, plan.lower, plan.upper),
                Direction::Harm => (-x, -plan.margin, -plan.upper, -plan.lower),
            };
            self.wealth.observe(x, d, a, b)?;
            self.seen += 1;
            // No legal continuation can exceed the upper bound. This
            // exact exclusion needs no reciprocal or threshold rounding.
            decision = if d >= b {
                Decision::Fail
            } else {
                self.wealth
                    .decide(plan.alpha, self.seen == plan.order.len())
            };
            if let Decision::Stop(reason) = decision {
                return Err(reason);
            }
        }
        Ok(decision)
    }

    /// Append the next chunk. An invalidation persists across further calls.
    pub fn update(&mut self, blocks: &[Block], plan: &Plan) -> Decision {
        if plan != &self.plan {
            self.stopped = Some("Plan changed. Start a fresh registered test.");
        }
        self.advance(blocks)
    }

    /// Continue under the originally registered plan, without resubmission.
    pub fn advance(&mut self, blocks: &[Block]) -> Decision {
        if let Some(reason) = self.stopped {
            return Decision::Stop(reason);
        }
        match self.consume(blocks) {
            Ok(result) => result,
            Err(reason) => {
                self.stopped = Some(reason);
                Decision::Stop(reason)
            }
        }
    }
}

/// Evaluate a prefix or continuation without mutating the registered state.
pub fn sequential_test(blocks: &[Block], plan: &Sequential<'_>) -> Decision {
    plan.clone().advance(blocks)
}
