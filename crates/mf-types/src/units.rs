//! Amounts with their unit. Different units are different types and never mix.
//! Amounts are never negative.

use crate::dyadic::Dyadic;
use std::fmt;

/// Why an amount was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnitError {
    /// The amount was below zero.
    Negative,
    /// The result does not fit.
    Overflow,
}

impl fmt::Display for UnitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Negative => {
                f.write_str("an amount below zero was refused; amounts are never negative")
            }
            Self::Overflow => f.write_str("the amount is too large to be represented exactly"),
        }
    }
}

impl std::error::Error for UnitError {}

macro_rules! count {
    ($(#[$m:meta])* $name:ident, $unit:literal) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
        pub struct $name(u64);
        impl $name {
            /// An amount of whole units.
            pub const fn new(n: u64) -> Self {
                Self(n)
            }
            /// The number of whole units.
            pub const fn get(self) -> u64 {
                self.0
            }
            /// Sum, refused on overflow.
            pub fn checked_add(self, other: Self) -> Result<Self, UnitError> {
                self.0.checked_add(other.0).map(Self).ok_or(UnitError::Overflow)
            }
            /// Difference, refused below zero.
            pub fn checked_sub(self, other: Self) -> Result<Self, UnitError> {
                self.0.checked_sub(other.0).map(Self).ok_or(UnitError::Negative)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{} {}", self.0, $unit)
            }
        }
    };
}

count!(
    /// A number of bytes.
    Bytes,
    "bytes"
);
count!(
    /// A number of tokens.
    Tokens,
    "tokens"
);

macro_rules! exact {
    ($(#[$m:meta])* $name:ident, $unit:literal) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub struct $name(Dyadic);
        impl $name {
            /// An exact amount. Refused below zero.
            pub fn new(value: Dyadic) -> Result<Self, UnitError> {
                if value.is_negative() {
                    Err(UnitError::Negative)
                } else {
                    Ok(Self(value))
                }
            }
            /// The exact value.
            pub const fn get(self) -> Dyadic {
                self.0
            }
            /// Sum, refused if it cannot be represented exactly.
            pub fn checked_add(self, other: Self) -> Result<Self, UnitError> {
                self.0.checked_add(other.0).map(Self).map_err(|_| UnitError::Overflow)
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{} {}", self.0, $unit)
            }
        }
    };
}

exact!(
    /// An exact number of seconds.
    Seconds,
    "s"
);
exact!(
    /// An exact number of joules.
    Joules,
    "J"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_refuse_overflow_and_negative() {
        assert_eq!(
            Bytes::new(u64::MAX).checked_add(Bytes::new(1)),
            Err(UnitError::Overflow)
        );
        assert_eq!(
            Tokens::new(1).checked_sub(Tokens::new(2)),
            Err(UnitError::Negative)
        );
        assert_eq!(Bytes::new(2).checked_add(Bytes::new(3)), Ok(Bytes::new(5)));
    }

    #[test]
    fn exact_amounts_refuse_negative() {
        let neg = Dyadic::from_int(-1);
        assert_eq!(Seconds::new(neg), Err(UnitError::Negative));
        assert_eq!(Joules::new(neg), Err(UnitError::Negative));
        let half = Dyadic::from_parts(1, -1).unwrap();
        let s = Seconds::new(half).unwrap();
        assert_eq!(s.checked_add(s).unwrap().get(), Dyadic::from_int(1));
    }
}
