/// Threefry2x32-20. Keep both output words in counter order.
pub fn block([x, y]: [u32; 2], i: u64) -> [u32; 2] {
    let k = [x, y, x ^ y ^ 0x1bd11bda];
    let mut a = ((i >> 32) as u32).wrapping_add(x);
    let mut b = (i as u32).wrapping_add(y);
    for r in 0..20 {
        a = a.wrapping_add(b);
        b = b.rotate_left([13, 15, 26, 6, 17, 29, 16, 24][r % 8]) ^ a;
        if r % 4 == 3 {
            let s = (r + 1) / 4;
            a = a.wrapping_add(k[s % 3]);
            b = b.wrapping_add(k[(s + 1) % 3]).wrapping_add(s as u32);
        }
    }
    [a, b]
}

use super::Error;

/// Record the path itself for replay, even if two final keys agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathStep {
    Split(u64, u32),
    FoldIn(u32),
}
pub fn derive(mut root: [u32; 2], path: &[PathStep]) -> Result<[u32; 2], Error> {
    for &step in path {
        let index = match step {
            PathStep::Split(n, i) if n <= 1 << 32 && u64::from(i) < n => i,
            PathStep::Split(..) => return Err(Error::SettingInvalid),
            PathStep::FoldIn(d) => d,
        };
        root = block(root, index.into());
    }
    Ok(root)
}

/// Raw words only. No sampler is registered.
pub fn blocks(
    key: [u32; 2],
    start: u128,
    count: u128,
) -> Result<impl Iterator<Item = [u32; 2]>, Error> {
    let end = start
        .checked_add(count)
        .filter(|v| *v <= 1 << 64)
        .ok_or(Error::SettingInvalid)?;
    Ok((start..end).map(move |i| block(key, i as u64)))
}
