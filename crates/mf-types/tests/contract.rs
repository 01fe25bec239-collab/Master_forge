use mf_types::{MeaningDigest, ObjectId, SemDigest};

#[test]
fn typed_digest_round_trip() {
    let expected = [b"\x07\0\0\0\0\0\0\0meaning".as_slice(), &[0x5a; 32]].concat();
    let digest = MeaningDigest::from_bytes([0x5a; 32]);
    assert_eq!(digest.encode_external(), expected);
    assert_eq!(MeaningDigest::decode_external(&expected).unwrap(), digest);
}

use mf_types::{Amount, Bytes, Dyadic, Joules, OrderedRoot, Reason, Receipt, Seconds, Tokens};

#[test]
fn reject_wrong_kind_size_or_suffix() {
    let object = ObjectId::from_bytes([9; 32]);
    let raw = object.encode_external();
    assert_eq!(&raw[..14], b"\x06\0\0\0\0\0\0\0object");
    assert_eq!(ObjectId::decode_external(&raw), Ok(object));
    assert!(MeaningDigest::decode_external(&raw).is_err());
    for i in 0..raw.len() {
        assert!(ObjectId::decode_external(&raw[..i]).is_err());
    }
    for index in [0, 7, 8] {
        let mut bad = raw.clone();
        bad[index] ^= 0xff;
        assert!(ObjectId::decode_external(&bad).is_err());
    }
    assert!(ObjectId::decode_external(&[raw, vec![0]].concat()).is_err());
    let root = OrderedRoot(SemDigest::from_bytes([3; 32]));
    let encoded = root.encode_external();
    assert_eq!(&encoded[..11], b"\x03\0\0\0\0\0\0\0sem");
    assert_eq!(OrderedRoot::decode_external(&encoded), Ok(root));
}

#[test]
fn amounts_are_exact_or_refused() {
    assert_eq!(Amount::Bytes(Bytes::new(12)).parts(), (12, 0));
    assert_eq!(Amount::Tokens(Tokens::new(8)).parts(), (8, 0));
    assert_eq!(
        Amount::Seconds(Seconds::new(Dyadic::from_parts(3, -1).unwrap()).unwrap()).parts(),
        (3, -1)
    );
    assert!(Joules::new(Dyadic::from_int(-1)).is_err());
    assert_eq!(Amount::from_parts(0, 3, 0), Err(Reason::Unit));
    assert_eq!(Amount::from_parts(3, -3, 0), Err(Reason::Negative));
    assert_eq!(Amount::from_parts(1, 1, -1), Err(Reason::Inexact));
    assert_eq!(Amount::from_parts(2, i128::MAX, 0), Err(Reason::Inexact));
    assert_eq!(Amount::from_parts(4, 2, -1), Err(Reason::Inexact));
}

#[test]
fn read_only_receipt_layout() {
    let mut raw = [0; 68];
    raw[0] = 1;
    raw[4] = 2;
    raw[12] = 3;
    raw[28] = 4;
    raw[36..].fill(5);
    let r = Receipt::read(&raw).unwrap();
    assert_eq!(
        (r.project().raw(), r.request().raw(), r.revision().raw()),
        (2, 3, 4)
    );
    assert_eq!(r.object().as_bytes(), &[5; 32]);
    assert!(Receipt::read(&raw[..67]).is_err());
    raw[0] = 2;
    assert_eq!(Receipt::read(&raw).unwrap_err(), Reason::Version);
}

#[test]
fn view_kind_is_distinct() {
    let view = mf_types::NanViewDigest::from_bytes([1; 32]);
    assert_eq!(view.as_bytes(), &[1; 32]);
    assert_ne!(
        std::any::TypeId::of::<mf_types::NanViewDigest>(),
        std::any::TypeId::of::<SemDigest>()
    );
}
