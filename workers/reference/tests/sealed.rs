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

#[test]
fn supplied_id_must_match_valid_bytes() {
    let other = ObjectType::AIR_SEGMENT.id_of(b"another segment");
    assert!(matches!(
        Design::decode(SUB, other),
        Err(Error::InvalidArtifact)
    ));
}

#[test]
fn call_instances_survive_inspection() {
    let input = Tensor {
        ty: Type::Array(Element::F32, vec![]),
        data: [Number::Float(1.)].into(),
    };
    let inputs = std::collections::BTreeMap::from([("input.0".into(), input)]);
    for (instance, bytes) in [
        (0, include_bytes!("call-0.air")),
        (1, include_bytes!("call-1.air")),
        (17, include_bytes!("call-17.air")),
    ] {
        let design = Design::decode(bytes, ObjectType::AIR_SEGMENT.id_of(bytes)).unwrap();
        let (program, slots) = design.program(&inputs).unwrap();
        let call = program.regions["main"]
            .nodes
            .iter()
            .find(|n| n.op == "call")
            .unwrap();
        assert_eq!(call.word, instance);
        assert_eq!(
            reference(&program, &slots).unwrap().outputs[0].data[0],
            Number::Float(-1.)
        );
    }
}

#[test]
fn inspection_projects_literal_and_variable_dimensions() {
    use mf_air::inspection;
    let limits = inspection::Limits {
        bytes: SUB.len(),
        nodes: mf_wire::MAX_NODES,
        items: SUB.len(),
        depth: mf_wire::MAX_DEPTH,
    };
    let reader = inspection::decode(
        SUB,
        ObjectType::AIR_SEGMENT.id_of(SUB),
        &inspection::lock(),
        limits,
    )
    .unwrap();
    for (index, view) in reader.views().enumerate() {
        let dims = inspection::dimensions(&reader, index);
        match view.kind {
            inspection::Kind::Op(_) => assert_eq!(dims.unwrap(), [None, Some(2)]),
            inspection::Kind::Region(_) => assert!(dims.is_err()),
        }
    }
    assert!(inspection::dimensions(&reader, reader.views().len()).is_err());
}

#[test]
fn a_sealed_tuple_binds_each_field() {
    let bytes = include_bytes!("tuple.air");
    let design = Design::decode(bytes, ObjectType::AIR_SEGMENT.id_of(bytes)).unwrap();
    let field = |x| Tensor {
        ty: Type::Array(Element::F32, vec![1]),
        data: [Number::Float(x)].into(),
    };
    let inputs = std::collections::BTreeMap::from([
        ("input.0".into(), field(0.75)),
        ("input.1".into(), field(0.25)),
    ]);
    let (program, slots) = design.program(&inputs).unwrap();
    let report = reference(&program, &slots).unwrap();
    assert_eq!(report.outputs[0].data[..], [Number::Float(0.5)]);
}

#[test]
fn a_sealed_float_condition_selects_each_element() {
    let bytes = include_bytes!("where.air");
    let id = ObjectType::AIR_SEGMENT.id_of(bytes);
    // The registry test seals the same bytes.
    assert_eq!(
        id.to_string(),
        "d235f82a921ce76737b0337b2329312dfd3c135a527a453a2c86836cd896998e"
    );
    let design = Design::decode(bytes, id).unwrap();
    let field = |v: [f64; 3]| Tensor {
        ty: Type::Array(Element::F32, vec![3]),
        data: v.map(Number::Float).into(),
    };
    let inputs = std::collections::BTreeMap::from([
        ("input.0".into(), field([-0.0, 0.5, f64::NAN])),
        ("input.1".into(), field([1., 2., 3.])),
        ("input.2".into(), field([-1., -2., -3.])),
    ]);
    let (program, slots) = design.program(&inputs).unwrap();
    let report = reference(&program, &slots).unwrap();
    // As in the frozen cases, NaN is not zero.
    assert_eq!(report.outputs[0].data[..], [-1., 2., 3.].map(Number::Float));
}

#[test]
fn unbound_forms_are_refused_by_name() {
    for (name, bytes) in [
        ("scan", &include_bytes!("scan.air")[..]),
        ("while", &include_bytes!("while.air")[..]),
    ] {
        assert_eq!(
            Design::decode(bytes, ObjectType::AIR_SEGMENT.id_of(bytes))
                .err()
                .unwrap(),
            Error::Unsupported(name.into())
        );
    }
}

/// The registry seals a chain of any length. Only the number of nodes bounds it,
/// the nesting of a message does not.
#[test]
fn a_sealed_chain_may_be_longer_than_a_message_is_deep() {
    for (rows, bytes) in [
        (33, &include_bytes!("chain-33.air")[..]),
        (130, include_bytes!("chain-130.air")),
    ] {
        let design = Design::decode(bytes, ObjectType::AIR_SEGMENT.id_of(bytes));
        let x = Tensor {
            ty: Type::Array(Element::F32, vec![1]),
            data: [Number::Float(0.5)].into(),
        };
        let inputs = std::collections::BTreeMap::from([("input.0".into(), x)]);
        let result = design
            .and_then(|design| design.program(&inputs))
            .and_then(|(program, slots)| reference(&program, &slots))
            .map(|report| report.outputs[0].data[0]);
        // One row is the input and one is the region, the others change the sign.
        let sign = if rows % 2 == 0 { 1. } else { -1. };
        assert_eq!(result, Ok(Number::Float(0.5 * sign)), "{rows}");
    }
}

/// The registry seals and opens 64 levels. An older one sealed the second file.
#[test]
fn a_sealed_design_nests_at_most_64_regions() {
    let open = |bytes: &[u8]| Design::decode(bytes, ObjectType::AIR_SEGMENT.id_of(bytes));
    let design = open(include_bytes!("nested-call-64.air")).unwrap();
    let x = Tensor {
        ty: Type::Array(Element::F32, vec![1]),
        data: [Number::Float(0.5)].into(),
    };
    let inputs = std::collections::BTreeMap::from([("input.0".into(), x)]);
    let (program, slots) = design.program(&inputs).unwrap();
    let report = reference(&program, &slots).unwrap();
    assert_eq!(report.outputs[0].data[..], [Number::Float(0.5)]);
    assert_eq!(
        open(include_bytes!("nested-call-65.air")).err(),
        Some(Error::Unsupported(
            "regions run one another more than 64 levels deep, \
             put the inner ones into the regions that run them"
                .into()
        ))
    );
}

/// A slot that is read as `f32[T]` and as `f32[2]` makes T two. The registry seals an
/// addition of both forms, and it runs at this length only.
#[test]
fn a_sealed_design_may_need_the_length_that_a_slot_gives() {
    let bytes = include_bytes!("tied.air");
    let design = Design::decode(bytes, ObjectType::AIR_SEGMENT.id_of(bytes)).unwrap();
    for (size, fits) in [(2, true), (3, false)] {
        let value = |size: usize| Tensor {
            ty: Type::Array(Element::F32, vec![size]),
            data: vec![Number::Float(0.5); size].into(),
        };
        let inputs = [("weight.0", 2), ("weight.1", size), ("weight.2", 2)];
        let inputs = inputs.map(|(name, size)| (name.into(), value(size)));
        let program = design.program(&inputs.into_iter().collect());
        let report = program.and_then(|(program, slots)| reference(&program, &slots));
        let sum = report.map(|report| report.outputs[2].data.to_vec());
        let expected = if fits {
            Ok(vec![Number::Float(1.); 2])
        } else {
            Err(Error::ShapeMismatch)
        };
        assert_eq!(sum, expected, "{size}");
    }
}
