//! Typed 32-byte digests. The kind is part of the type, so a digest of one
//! kind can never be passed where another kind is expected.

use std::fmt;
use std::marker::PhantomData;

/// The kind of a digest. Implemented only by the marker types below.
pub trait DigestKind: Copy + Eq + Ord + std::hash::Hash + fmt::Debug {
    /// Short name used in diagnostics.
    const NAME: &'static str;
}

/// A 32-byte digest of kind `K`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest<K: DigestKind> {
    bytes: [u8; 32],
    kind: PhantomData<K>,
}

impl<K: DigestKind> Digest<K> {
    /// Wraps 32 raw bytes. A digest is a fingerprint, not a permission.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self {
            bytes,
            kind: PhantomData,
        }
    }

    /// The 32 raw bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }

    /// Fixed-length lowercase hex, 64 characters.
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for b in self.bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
        out
    }
}

impl<K: DigestKind> fmt::Debug for Digest<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", K::NAME, self.to_hex())
    }
}

impl<K: DigestKind> fmt::Display for Digest<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

macro_rules! kind {
    ($(#[$m:meta])* $name:ident, $text:literal) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub enum $name {}
        impl DigestKind for $name {
            const NAME: &'static str = $text;
        }
    };
}

kind!(
    /// air-se/2 ordered root. Matching views use a distinct kind.
    Sem,
    "sem"
);
kind!(
    /// Digest of one operation meaning (`M(op)`).
    Meaning,
    "meaning"
);
kind!(
    /// W4 object ID, see [`crate::object`].
    Object,
    "object"
);

kind!(
    /// Candidate matching only. This kind has no external identity codec.
    NanView,
    "nan-view"
);
pub type NanViewDigest = Digest<NanView>;

/// air-se/2 semantic digest.
pub type SemDigest = Digest<Sem>;
/// Digest of one operation meaning.
pub type MeaningDigest = Digest<Meaning>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_fixed_length_lowercase() {
        let mut b = [0u8; 32];
        b[0] = 0xAB;
        b[31] = 0x01;
        let d = SemDigest::from_bytes(b);
        let h = d.to_hex();
        assert_eq!(h.len(), 64);
        assert!(h.starts_with("ab00"));
        assert!(h.ends_with("01"));
        assert_eq!(format!("{d:?}"), format!("sem:{h}"));
    }
}
