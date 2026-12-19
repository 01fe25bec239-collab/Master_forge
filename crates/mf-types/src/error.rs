//! Error codes. Each area owns its own range of 1,000 numbers, so lanes never collide.

use std::fmt;

/// The owner of a range of error codes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(u32)]
pub enum Area {
    /// `mf-types`: 1000–1999.
    Types = 1,
    /// `mf-wire`: 2000–2999.
    Wire = 2,
    /// `mf-air`: 3000–3999.
    Air = 3,
    /// `mf-check`: 4000–4999.
    Check = 4,
    /// `mf-daemon` research modules: 5000–5999.
    Research = 5,
    /// `mf-platform` store: 6000–6999.
    Store = 6,
    /// `mf-platform` outside the store: 7000–7999.
    Platform = 7,
    /// `mf-daemon` outside research: 8000–8999.
    Daemon = 8,
    /// `mf-client`: 9000–9999.
    Client = 9,
    /// `mf-evaluator`: 10000–10999.
    Evaluator = 10,
    /// `mf-site`: 11000–11999.
    Site = 11,
    /// `mf-os`: 12000–12999.
    Os = 12,
    /// Workers: 13000–13999.
    Workers = 13,
    /// Build tools (`xtask`): 14000–14999.
    Tools = 14,
}

const ALL: [Area; 14] = [
    Area::Types,
    Area::Wire,
    Area::Air,
    Area::Check,
    Area::Research,
    Area::Store,
    Area::Platform,
    Area::Daemon,
    Area::Client,
    Area::Evaluator,
    Area::Site,
    Area::Os,
    Area::Workers,
    Area::Tools,
];

impl Area {
    /// First and last code of this area.
    pub const fn range(self) -> (u32, u32) {
        let base = self as u32 * 1000;
        (base, base + 999)
    }
}

/// A numeric error code inside one area's range.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ErrorCode(u32);

impl ErrorCode {
    /// Code number `n` (0–999) of `area`. Fails to compile in a `const` if `n` is too large.
    pub const fn of(area: Area, n: u16) -> Self {
        assert!(n < 1000, "an error code number must be below 1000");
        Self(area as u32 * 1000 + n as u32)
    }

    /// The full number.
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Reads a full number. `None` if it lies in no area.
    pub fn from_number(n: u32) -> Option<Self> {
        ALL.iter()
            .any(|a| {
                let (lo, hi) = a.range();
                (lo..=hi).contains(&n)
            })
            .then_some(Self(n))
    }

    /// The area that owns this code.
    pub fn area(self) -> Area {
        let k = self.0 / 1000;
        ALL.into_iter()
            .find(|a| *a as u32 == k)
            .expect("codes are only built inside an area")
    }
}

/// An error with its code and a plain message: what happened and what to do.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Diagnostic {
    /// The code.
    pub code: ErrorCode,
    /// Plain words for a person.
    pub message: String,
}

impl Diagnostic {
    /// A new diagnostic.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MF{}: {}", self.code.0, self.message)
    }
}

impl std::error::Error for Diagnostic {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_do_not_overlap_and_codes_map_back() {
        for (i, a) in ALL.iter().enumerate() {
            for b in &ALL[i + 1..] {
                let (alo, ahi) = a.range();
                let (blo, bhi) = b.range();
                assert!(ahi < blo || bhi < alo);
            }
            let c = ErrorCode::of(*a, 999);
            assert_eq!(c.area(), *a);
            assert_eq!(ErrorCode::from_number(c.get()), Some(c));
        }
        assert_eq!(ErrorCode::from_number(999), None);
        assert_eq!(ErrorCode::from_number(15_000), None);
    }

    #[test]
    #[should_panic(expected = "below 1000")]
    fn number_too_large_is_refused() {
        let n = 1000;
        let _ = ErrorCode::of(Area::Air, n);
    }

    #[test]
    fn display_names_code() {
        let d = Diagnostic::new(
            ErrorCode::of(Area::Store, 7),
            "the file is damaged; read it again from a replica",
        );
        assert_eq!(
            d.to_string(),
            "MF6007: the file is damaged; read it again from a replica"
        );
    }
}
