use mf_reference::{Error, PathStep::*, block, blocks, derive};
#[test]
fn published_vectors() {
    assert_eq!(block([0; 2], 0), [0x6b200159, 0x99ba4efe]);
    assert_eq!(block([u32::MAX; 2], u64::MAX), [0x1cb996fc, 0xbb002be7]);
    assert_eq!(
        block([0x13198a2e, 0x03707344], 0x243f6a8885a308d3),
        [0xc4923a9c, 0x483df7a0]
    );
}
#[test]
fn paths_and_last_block() {
    let root = [0, 42];
    assert_eq!(derive(root, &[]), Ok(root));
    assert_eq!(
        derive(root, &[Split(2, 1), FoldIn(5)]),
        Ok(block(block(root, 1), 5))
    );
    for step in [Split(0, 0), Split(1, 1), Split((1 << 32) + 1, 0)] {
        assert_eq!(derive(root, &[step]), Err(Error::SettingInvalid));
    }
    let end = 1u128 << 64;
    assert_eq!(
        blocks(root, end - 1, 1).unwrap().collect::<Vec<_>>(),
        [block(root, u64::MAX)]
    );
    assert_eq!(blocks(root, end, 0).unwrap().next(), None);
    for (start, n) in [(end, 1), (end + 1, 0), (end - 1, 2), (1, u128::MAX)] {
        assert!(blocks(root, start, n).is_err());
    }
}
