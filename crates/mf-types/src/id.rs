//! Plain identifiers. None of them grants anything: every use is checked by its owner.

macro_rules! id {
    ($(#[$m:meta])* $name:ident, $raw:ty) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub struct $name($raw);
        impl $name {
            /// Wraps a raw value.
            pub const fn from_raw(raw: $raw) -> Self {
                Self(raw)
            }
            /// The raw value.
            pub const fn raw(self) -> $raw {
                self.0
            }
        }
    };
}

id!(
    /// Local class of one in-process AIR store. Meaningless outside that store.
    RootId,
    u32
);
id!(
    /// Unique ID of one request. A repeated request carries the same ID.
    RequestId,
    u128
);
id!(
    /// A project, a row of the catalog.
    ProjectId,
    u64
);
id!(
    /// A storage domain. Issued by the broker as a token; callers never build paths from it.
    DomainId,
    u64
);
id!(
    /// One committed revision of a project.
    RevisionId,
    u64
);
id!(
    /// One immutable physical backing of stored bytes.
    BackingId,
    u64
);
