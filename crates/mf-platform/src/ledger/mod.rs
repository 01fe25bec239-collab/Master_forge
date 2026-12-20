//! The budget tree, the control record and the four facts after a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Admitted,
    Waits,
    Stopped,
    Overflow,
    DeadlinePassed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Balance {
    pub spent: u128,
    pub held: u128,
    pub reserved: u128,
    pub excess: u128,
    pub inclusive: u128,
}
impl Balance {
    pub fn exposure(self) -> u128 {
        self.spent + self.held + self.reserved + self.excess
    }
}

/// One meter. Protect each earlier upper separately, so only its maximum matters.
pub fn assess(
    state: Balance,
    limit: u64,
    upper: u64,
    older: u64,
    covered: bool,
    expired: bool,
) -> Answer {
    if expired {
        return Answer::DeadlinePassed;
    }
    let Some(total) = u64::try_from(state.exposure())
        .ok()
        .and_then(|e| e.checked_add(upper))
    else {
        return Answer::Overflow;
    };
    if state.inclusive > u128::from(limit.saturating_sub(upper)) || upper > limit {
        Answer::Stopped
    } else if total > limit || (!covered && upper > 0 && older > limit - total) {
        Answer::Waits
    } else {
        Answer::Admitted
    }
}
