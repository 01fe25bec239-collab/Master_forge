//! Write the reproducible preimage stream specified in tests/data/bank-v1.txt.
use mf_air::*;
use std::io::{BufWriter, Write};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = BufWriter::new(std::io::stdout().lock());
    for seed in [103u32, 107, 109, 113, 127] {
        for i in 0..20000 {
            let k = 20000 * seed + i;
            let ty = Type::f32([Dim::Lit(1)]);
            let mut b = AirBuilder::new();
            let mut root = b.op(Op::builtin("input", ty.clone(), k), &[]);
            for j in 0..1 + k % 7 {
                let z = k
                    .wrapping_mul(2654435761)
                    .wrapping_add(j.wrapping_mul(2246822519));
                let c = b.op(Op::builtin("const", ty.clone(), z), &[]);
                let name = ["add", "mul", "sub"][(z % 3) as usize];
                let args = if z % 2 == 0 { [root, c] } else { [c, root] };
                root = b.op(Op::builtin(name, ty.clone(), 0), &args);
            }
            let records = b.encode(root)?;
            out.write_all(&(records.len() as u32).to_le_bytes())?;
            for r in records {
                out.write_all(&(r.bytes.len() as u32).to_le_bytes())?;
                out.write_all(&r.bytes)?;
                out.write_all(r.digest().as_bytes())?;
            }
        }
    }
    out.flush()?;
    Ok(())
}
