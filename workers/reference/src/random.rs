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
