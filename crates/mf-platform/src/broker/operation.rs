//! Every operation that writes to the control chain.
use super::{Purpose, Right};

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
            /// The first operation with this stored name.
            pub(super) fn named(name: &str) -> Option<Self> {
                let all = [$($(#[$a])* Self::$v,)*];
                all.into_iter().find(|operation| operation.name() == name)
            }
        }
    };
}
operations! {
    Create "create",
    Grant "grant",
    // A grant of the right to cancel alone.
    GrantCancel "grant",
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
    // A release without its right or without an active pin.
    RefusedRelease "release",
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
    /// What it uses the catalog for. Only a closing write may use the space that
    /// ordinary writes must leave alone. So nobody may write a closing row
    /// without a right: each of them checks the right before its reservation, or
    /// it comes from the controller itself, as a grant and its withdrawal do.
    pub(super) fn purpose(self) -> Purpose {
        match self {
            // Take back a permission, a review or a pin.
            Self::Revoke
            | Self::AdvancePolicy
            | Self::AdvanceEvidence
            | Self::InvalidateCampaign
            | Self::Release => Purpose::Closing,
            // Stop work, learn how it ended and settle what it used.
            Self::RecordStop | Self::Stop | Self::Fact | Self::Settle | Self::Close => {
                Purpose::Closing
            }
            // The right to stop, and no other one. Every old grant can have ended
            // when the catalog is full, and then somebody must still get it.
            Self::GrantCancel => Purpose::Closing,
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
            | Self::SealReplay => Purpose::New,
            // It takes nothing away. A decision checks the deadline again.
            Self::ExpireReviews => Purpose::New,
            // Reads. No stop, settlement or release waits for one of them.
            Self::List
            | Self::Cell
            | Self::Read
            | Self::Cache
            | Self::Segment
            | Self::Campaign
            | Self::RunningPin
            | Self::Budget
            | Self::Holds => Purpose::Read,
            // A check before any other effect. A stop checks its right itself.
            Self::RightRead
            | Self::RightExecute
            | Self::RightWriteNew
            | Self::RightTransfer
            | Self::RightShare
            | Self::RightProvision
            | Self::RightPromote
            | Self::RightCancel
            | Self::RightPolicyAdmin => Purpose::Read,
            // It ends nothing.
            Self::RefusedRelease => Purpose::Read,
            #[cfg(test)]
            Self::Effect | Self::WithdrawRead => Purpose::New,
        }
    }
    pub(super) fn closes(self) -> bool {
        self.purpose() == Purpose::Closing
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
        "grant",
        "revoke",
        "advance evidence",
        "advance policy",
        "invalidate campaign",
        "record stop",
        "stop",
        "fact",
        "settle",
        "close",
        "release",
    ];
    // A grant of more than the right to cancel, and a release that fails.
    let ordinary = [
        "release",
        "create",
        "grant",
        "review",
        "decide",
        "expire reviews",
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
        "budget",
        "holds",
        "RIGHT_READ",
        "RIGHT_EXECUTE",
        "RIGHT_WRITE_NEW",
        "RIGHT_TRANSFER",
        "RIGHT_SHARE",
        "RIGHT_PROVISION",
        "RIGHT_PROMOTE",
        "RIGHT_CANCEL",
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
    for right in (1..=9).map(|n| Right::try_from(n).unwrap()) {
        let operation = Operation::check_of(right).unwrap();
        assert_eq!(operation.name(), right.as_str_name());
    }
    assert!(Right::try_from(10).is_err());
}
