use mf_client::builder::*;
#[test]
fn same_calls() {
    let mut b = Builder::default();
    for command in [
        r#"["variable","T"]"#,
        r#"["tensor","f32",null,["0"]]"#,
        r#"["input","0","0"]"#,
        r#"["input","0","1"]"#,
        r#"["op","add","0","0",["0","1"]]"#,
        r#"["region",[],["2"]]"#,
    ] {
        b.apply_json(command).unwrap();
    }
    let p = b.finish().unwrap();
    let root = proposal_harness::check(&p).unwrap().test_root.unwrap();
    assert_eq!(
        blake3::Hash::from_bytes(root.try_into().unwrap())
            .to_hex()
            .as_str(),
        "41d7325edb042d6981b035e69cf0ef42e903ae7e7708ef6103c60a9c30592c52"
    );
}
#[test]
fn exact_arguments() {
    let mut b = Builder::default();
    for bad in [
        r#"["literal",true]"#,
        r#"["literal",1]"#,
        r#"["literal","-1"]"#,
        r#"["literal","01"]"#,
        r#"["literal","4294967296"]"#,
        r#"["literal","0","1"]"#,
        r#"["tensor","bad",null,[]]"#,
    ] {
        assert!(b.apply_json(bad).is_err(), "{bad}");
    }
    assert_eq!(b.literal(1), Dim(0));
}

#[test]
fn diagnoses_before_submission() {
    let mut b = Builder::default();
    let d = b.literal(2);
    let ty = b.tensor(ElementType::F32, None, &[d]);
    assert!(b.apply_json(r#"["guard","0",0]"#).is_err());
    assert!(
        b.apply_json(r#"["guard","0","5"]"#)
            .unwrap_err()
            .contains("guard declaration")
    );
    assert!(b.finish().is_err());
    let mut b = Builder::default();
    assert!(
        b.apply_json(r#"["implementation","99"]"#)
            .unwrap_err()
            .contains("implementation resolution")
    );
    assert_eq!(ty, Ty(0));
}

#[test]
fn only_reachable_entries_are_submitted() {
    let mut b = Builder::default();
    let unused = b.literal(999);
    let scratch = b.tensor(ElementType::F64, None, &[unused]);
    let dead = b.input(scratch, 7);
    b.region(&[], &[dead]);
    let used = b.literal(2);
    let ty = b.tensor(ElementType::F32, None, &[used]);
    let x = b.input(ty, 0);
    b.region(&[], &[x]);
    let p = b.finish().unwrap();
    assert_eq!(p.types.len(), 1);
    proposal_harness::check(&p).unwrap();
}
