//! W4 object ID: BLAKE3-256 over a versioned type tag, the u64 logical length and the
//! canonical uncompressed bytes.
//!
//! Exact preimage, scheme version 1:
//!
//! ```text
//! u64_le(len(tag)) ‖ tag ‖ u64_le(logical_length) ‖ bytes
//! tag = "mf-object/1 " ‖ type name        (ASCII)
//! ```
//!
//! The length prefix makes the tag self-delimiting. All integers are little-endian.
//! The hash is plain BLAKE3-256 (not keyed, not derive-key). A new scheme gets
//! `mf-object/2`. An object ID is never a semantic identity.

use crate::digest::{Digest, Object};
use std::fmt;

/// W4 object ID.
pub type ObjectId = Digest<Object>;

/// The scheme prefix of every type tag.
pub const SCHEME: &str = "mf-object/1 ";

/// The type of stored bytes. Only the types listed here exist; a new type is a
/// contract change made in an opening commit.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ObjectType(&'static str);

impl ObjectType {
    /// Opaque bytes.
    pub const BLOB: Self = Self("blob");
    /// A chunk manifest.
    pub const MANIFEST: Self = Self("manifest");
    /// A finished, sealed segment of an AIR store.
    pub const AIR_SEGMENT: Self = Self("air-segment");

    /// Every type of this version.
    pub const ALL: [Self; 3] = [Self::BLOB, Self::MANIFEST, Self::AIR_SEGMENT];

    /// The type name, for example `blob`.
    pub const fn name(self) -> &'static str {
        self.0
    }

    /// The full tag bytes, for example `mf-object/1 blob`.
    pub fn tag(self) -> Vec<u8> {
        let mut t = SCHEME.as_bytes().to_vec();
        t.extend_from_slice(self.0.as_bytes());
        t
    }

    /// The bytes hashed before the content: tag with its length, then the content length.
    pub fn header(self, logical_length: u64) -> Vec<u8> {
        let tag = self.tag();
        let mut h = Vec::with_capacity(16 + tag.len());
        h.extend_from_slice(&(tag.len() as u64).to_le_bytes());
        h.extend_from_slice(&tag);
        h.extend_from_slice(&logical_length.to_le_bytes());
        h
    }

    /// The object ID of complete bytes.
    pub fn id_of(self, bytes: &[u8]) -> ObjectId {
        let mut h = ObjectIdHasher::new(self, bytes.len() as u64);
        h.update(bytes);
        h.finish().expect("the length was taken from the bytes")
    }
}

/// The streamed length did not match the declared length.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LengthMismatch {
    /// Declared before streaming.
    pub declared: u64,
    /// Actually streamed.
    pub streamed: u64,
}

impl fmt::Display for LengthMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} bytes were declared but {} arrived; the object was not accepted",
            self.declared, self.streamed
        )
    }
}

impl std::error::Error for LengthMismatch {}

/// Streams bytes of a declared length into an object ID.
pub struct ObjectIdHasher {
    hasher: blake3::Hasher,
    declared: u64,
    streamed: u64,
}

impl ObjectIdHasher {
    /// Starts an object of type `ty` with `declared` logical bytes.
    pub fn new(ty: ObjectType, declared: u64) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&ty.header(declared));
        Self {
            hasher,
            declared,
            streamed: 0,
        }
    }

    /// Adds the next bytes.
    pub fn update(&mut self, bytes: &[u8]) {
        self.streamed = self.streamed.saturating_add(bytes.len() as u64);
        self.hasher.update(bytes);
    }

    /// The object ID, refused if the streamed length differs from the declared one.
    pub fn finish(self) -> Result<ObjectId, LengthMismatch> {
        if self.streamed != self.declared {
            return Err(LengthMismatch {
                declared: self.declared,
                streamed: self.streamed,
            });
        }
        Ok(ObjectId::from_bytes(*self.hasher.finalize().as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded example, computed independently from the BLAKE3 specification.
    pub const EXAMPLE_PREIMAGE_HEX: &str =
        "10000000000000006d662d6f626a6563742f3120626c6f620300000000000000616263";
    pub const EXAMPLE_ID_HEX: &str =
        "7ea6588c4331c5c1dff7ad61c33a626209f2d55900301faa79c9611c3fb75ca2";

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn recorded_example() {
        let mut pre = ObjectType::BLOB.header(3);
        pre.extend_from_slice(b"abc");
        assert_eq!(hex(&pre), EXAMPLE_PREIMAGE_HEX);
        assert_eq!(ObjectType::BLOB.id_of(b"abc").to_hex(), EXAMPLE_ID_HEX);
    }

    #[test]
    fn type_and_length_change_the_id() {
        let ids: Vec<_> = ObjectType::ALL.iter().map(|t| t.id_of(b"abc")).collect();
        assert_ne!(ids[0], ids[1]);
        assert_ne!(ids[1], ids[2]);
        assert_ne!(ids[0], ids[2]);
        assert_ne!(ObjectType::BLOB.id_of(b""), ObjectType::BLOB.id_of(b"\0"));
    }

    #[test]
    fn streaming_equals_whole_and_wrong_length_is_refused() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let mut h = ObjectIdHasher::new(ObjectType::BLOB, data.len() as u64);
        for c in data.chunks(777) {
            h.update(c);
        }
        assert_eq!(h.finish().unwrap(), ObjectType::BLOB.id_of(&data));
        let mut short = ObjectIdHasher::new(ObjectType::BLOB, 4);
        short.update(b"abc");
        assert_eq!(
            short.finish(),
            Err(LengthMismatch {
                declared: 4,
                streamed: 3
            })
        );
    }
}
