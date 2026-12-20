use mf_reference::{Design, Element, Error, Number, Tensor, Type, reference};
use mf_types::ObjectType;

const SUB: &[u8] = include_bytes!("sub.air");

#[test]
fn inspected_subtract_with_dynamic_length() {
    let id = ObjectType::AIR_SEGMENT.id_of(SUB);
    let design = Design::decode(SUB, id).unwrap();
    let tensor = |v: [f64; 2]| Tensor {
        ty: Type::Array(Element::F32, vec![1, 2]),
        data: v.map(Number::Float).into(),
    };
    let mut inputs = std::collections::BTreeMap::from([
        ("input.0".into(), tensor([0.5, -0.0])),
        ("weight.1".into(), tensor([0.25, 0.])),
    ]);
    let (program, slots) = design.program(&inputs).unwrap();
    let y = reference(&program, &slots).unwrap();
    assert_eq!(y.outputs[0].data[0], Number::Float(0.25));
    assert!(matches!(y.outputs[0].data[1],Number::Float(x) if x.is_sign_negative() && x==0.));
    inputs.get_mut("weight.1").unwrap().ty = Type::Array(Element::F32, vec![2, 1]);
    assert_eq!(design.program(&inputs).unwrap_err(), Error::ShapeMismatch);
    let mut corrupt = SUB.to_vec();
    corrupt[12] ^= 1;
    assert!(matches!(
        Design::decode(&corrupt, id),
        Err(Error::InvalidArtifact)
    ));
    assert!(matches!(
        Design::decode(&corrupt, ObjectType::AIR_SEGMENT.id_of(&corrupt)),
        Err(Error::InvalidArtifact)
    ));
}
