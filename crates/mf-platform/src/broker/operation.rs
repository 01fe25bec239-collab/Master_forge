//! Every operation that writes to the control chain.
use super::Right;

macro_rules! operations {
    ($($(#[$a:meta])* $v:ident $name:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Operation { $($(#[$a])* $v,)* }
        impl Operation {
            #[cfg(test)]
            const ALL: &'static [Self] = &[$($(#[$a])* Self::$v,)*];
            /// The stored name. It is part of the chain and never changes.
            pub(crate) fn name(self) -> &'static str {
                match self { $($(#[$a])* Self::$v => $name,)* }
            }
            pub(super) fn named(name: &str) -> Option<Self> {
                match name { $($(#[$a])* $name => Some(Self::$v),)* _ => None }
            }
        }
    };
}
operations! {
    Create "create",
    Grant "grant",
    Revoke "revoke",
    Review "review",
    Decide "decide",
    ExpireReviews "expire reviews",
    AdvanceEvidence "advance evidence",
    AdvancePolicy "advance policy",
    PinCampaign "pin campaign",
    InvalidateCampaign "invalidate campaign",
    StartWork "start work",
    Fund "fund",
    Delegate "delegate",
    Reserve "reserve",
    Submit "submit",
    Publish "publish",
    RecordStop "record stop",
    Stop "stop",
    Fact "fact",
    Settle "settle",
    Close "close",
    Seal "seal",
    SealReplay "seal replay",
    Release "release",
    List "list",
    Cell "cell",
    Read "read",
    Cache "cache",
    Segment "segment",
    Campaign "campaign",
    RunningPin "running pin",
    Budget "budget",
    Holds "holds",
    RightRead "RIGHT_READ",
    RightExecute "RIGHT_EXECUTE",
    RightWriteNew "RIGHT_WRITE_NEW",
    RightTransfer "RIGHT_TRANSFER",
    RightShare "RIGHT_SHARE",
    RightProvision "RIGHT_PROVISION",
    RightPromote "RIGHT_PROMOTE",
    RightCancel "RIGHT_CANCEL",
    RightPolicyAdmin "RIGHT_POLICY_ADMIN",
    #[cfg(test)]
    Effect "effect",
    #[cfg(test)]
    WithdrawRead "withdraw read",
}
impl Operation {
    /// Whether it ends work or finds out what is still open. Such a write may
    /// use the catalog space that ordinary writes must leave alone.
    pub(super) fn closes(self) -> bool {
        match self {
            // Take back a permission or a pin.
            Self::Revoke | Self::InvalidateCampaign | Self::Release => true,
            // Stop work, learn how it ended and settle what it used.
            Self::RecordStop | Self::Stop | Self::Fact | Self::Settle | Self::Close => true,
            // The state of open budgets and assignments, and the check before a
            // cancellation is sent.
            Self::Budget | Self::Holds | Self::RightCancel => true,
            // New records, rights and work.
            Self::Create
            | Self::Grant
            | Self::Review
            | Self::Decide
            | Self::PinCampaign
            | Self::StartWork
            | Self::Fund
            | Self::Delegate
            | Self::Reserve
            | Self::Submit
            | Self::Publish
            | Self::Seal
            | Self::SealReplay => false,
            // They free nothing. A decision checks the deadline, the evidence
            // and the policy again.
            Self::ExpireReviews | Self::AdvanceEvidence | Self::AdvancePolicy => false,
            // Reads of finished records. No open work waits for them.
            Self::List
            | Self::Cell
            | Self::Read
            | Self::Cache
            | Self::Segment
            | Self::Campaign
            | Self::RunningPin => false,
            // A check before any other effect.
            Self::RightRead
            | Self::RightExecute
            | Self::RightWriteNew
            | Self::RightTransfer
            | Self::RightShare
            | Self::RightProvision
            | Self::RightPromote
            | Self::RightPolicyAdmin => false,
            #[cfg(test)]
            Self::Effect | Self::WithdrawRead => false,
        }
    }
    /// Whether the limit of the whole file binds it. It binds every operation,
    /// also one that closes work.
    pub(super) fn is_bound(self) -> bool {
        true
    }
    /// The check of one right. No operation stands for an unnamed right.
    pub(super) fn check_of(right: Right) -> Option<Self> {
        Some(match right {
            Right::Unspecified => return None,
            Right::Read => Self::RightRead,
            Right::Execute => Self::RightExecute,
            Right::WriteNew => Self::RightWriteNew,
            Right::Transfer => Self::RightTransfer,
            Right::Share => Self::RightShare,
            Right::Provision => Self::RightProvision,
            Right::Promote => Self::RightPromote,
            Right::Cancel => Self::RightCancel,
            Right::PolicyAdmin => Self::RightPolicyAdmin,
        })
    }
}

#[cfg(test)]
#[test]
fn stored_names_never_change() {
    // Written out, so that a changed name fails here and not in an old catalog.
    let closing = [
        "revoke",
        "invalidate campaign",
        "record stop",
        "stop",
        "fact",
        "settle",
        "close",
        "release",
        "budget",
        "holds",
        "RIGHT_CANCEL",
    ];
    let ordinary = [
        "create",
        "grant",
        "review",
        "decide",
        "expire reviews",
        "advance evidence",
        "advance policy",
        "pin campaign",
        "start work",
        "fund",
        "delegate",
        "reserve",
        "submit",
        "publish",
        "seal",
        "seal replay",
        "list",
        "cell",
        "read",
        "cache",
        "segment",
        "campaign",
        "running pin",
        "RIGHT_READ",
        "RIGHT_EXECUTE",
        "RIGHT_WRITE_NEW",
        "RIGHT_TRANSFER",
        "RIGHT_SHARE",
        "RIGHT_PROVISION",
        "RIGHT_PROMOTE",
        "RIGHT_POLICY_ADMIN",
        "effect",
        "withdraw read",
    ];
    let sorted = |mut names: Vec<&'static str>| {
        names.sort();
        names
    };
    for (closes, expected) in [(true, &closing[..]), (false, &ordinary[..])] {
        let found = Operation::ALL.iter().filter(|o| o.closes() == closes);
        assert_eq!(
            sorted(found.map(|o| o.name()).collect()),
            sorted(expected.to_vec())
        );
    }
    for &operation in Operation::ALL {
        assert_eq!(Operation::named(operation.name()), Some(operation));
    }
    for right in (1..=9).map(|n| Right::try_from(n).unwrap()) {
        let operation = Operation::check_of(right).unwrap();
        assert_eq!(operation.name(), right.as_str_name());
    }
    assert!(Right::try_from(10).is_err());
}
