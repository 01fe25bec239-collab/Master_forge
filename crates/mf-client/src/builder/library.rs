//! Original designs built from the public operations. No execution here.
use super::*;
use mf_types::ObjectType;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mechanism {
    pub name: &'static str,
    pub version: u32,
    pub contract: &'static str,
    pub paper: &'static str,
    pub licence: &'static str,
    pub reference: [u8; 32],
    pub equivalents: &'static [(&'static str, u32)],
}

pub fn library() -> impl Iterator<Item = Mechanism> {
    include_str!("../../../../schemas/library/v1.tsv")
        .lines()
        .map(|line| {
            let [name, version, contract, paper, licence]: [&str; 5] = line
                .split('\t')
                .collect::<Vec<_>>()
                .try_into()
                .expect("five library columns");
            Mechanism {
                name,
                version: version.parse().expect("library version"),
                contract,
                paper,
                licence,
                reference: *ObjectType::BLOB.id_of(line.as_bytes()).as_bytes(),
                equivalents: &[],
            }
        })
}

impl Builder {
    pub fn origins(&self) -> &[Mechanism] {
        &self.origins
    }
    /// The library rows behind a design, each once, in order of first use. An
    /// origin counts while one of its nodes is still part of the design.
    pub(super) fn used_origins(&self, kept: &[u32]) -> Vec<LibraryOrigin> {
        let mut used: Vec<LibraryOrigin> = Vec::new();
        for (row, nodes) in self.origins.iter().zip(&self.origin_nodes) {
            let origin = LibraryOrigin {
                name: Some(row.name.into()),
                version: Some(row.version),
                reference: Some(row.reference.into()),
                licence: Some(row.licence.into()),
            };
            if kept.iter().any(|n| nodes.contains(n)) && !used.contains(&origin) {
                used.push(origin);
            }
        }
        used
    }
    fn number(&mut self, t: Ty, n: f32) -> Port {
        self.node("const", t, n.to_bits(), &[])
    }
    fn product(&mut self, ty: Ty, x: Port, y: Port) -> Port {
        let zero = self.number(ty, 0.);
        self.node("matmul", ty, 0, &[x, y, zero])
    }
    fn mean4(&mut self, s: Ty, x: Port) -> Port {
        let zero = self.number(s, 0.);
        let sum = self.node("reduce_sum", s, 1, &[x, zero]);
        let four = self.number(s, 4.);
        self.node("div", s, 0, &[sum, four])
    }

    pub(super) fn build_entry(&mut self, name: &str) -> Block {
        let one = self.literal(1);
        let four = self.literal(4);
        let t = ElementType::F32;
        let v = self.tensor(t, None, &[four]);
        let s = self.tensor(t, None, &[]);
        let m = self.tensor(t, None, &[four, four]);
        let col = self.tensor(t, None, &[four, one]);
        let row = self.tensor(t, None, &[one, four]);
        let params: &[Ty] = match name {
            "empty" | "rms" => &[v],
            "affine" => &[m, col, col],
            "diagonal" => &[v, v, v, v],
            "gated" => &[v, v, v],
            "delta" => &[m, col, col, s],
            "linear_attention" => &[m, col, col, col, col],
            "causal_attention" => &[row, m, m],
            "channel_mix" => &[col, m, m],
            "two_tap" | "previous" => {
                let len = self.variable("T");
                let seq = self.tensor(t, None, &[len, four]);
                let prev = self.param(v, 0);
                let x = self.param(v, 1);
                let y = if name == "previous" {
                    prev
                } else {
                    let three = self.number(v, 3.);
                    let a = self.node("mul", v, 0, &[three, x]);
                    let sum = self.node("add", v, 0, &[a, prev]);
                    let divisor = self.number(v, 4.);
                    self.node("div", v, 0, &[sum, divisor])
                };
                let body = self.region(&[v, v], &[x, y]);
                let xs = self.param(seq, 0);
                let init = self.number(v, 0.);
                let pair = self.tuple(&[v, seq]);
                let result = self.scan(pair, body, len, 0, false, 1, &[init, xs]);
                let carry = self.node("proj", v, 0, &[result]);
                let ys = self.node("proj", seq, 1, &[result]);
                return self.region(&[seq], &[carry, ys]);
            }
            _ => &[v, v],
        };
        let p = params
            .iter()
            .enumerate()
            .map(|(i, &ty)| self.param(ty, i as u32))
            .collect::<Vec<_>>();
        let x = p[0];
        let y = match name {
            "empty" => x,
            "residual" => self.node("add", v, 0, &p),
            "affine" => self.node("matmul", col, 0, &p),
            "threshold" => self.node("ge", v, 0, &p),
            "cyclic" => {
                let shift = self.node("roll", v, 256, &[x]);
                let cross = self.node("mul", v, 0, &[p[1], shift]);
                let [a, b, c] = [(x, 2.), (p[1], 4.), (cross, 8.)].map(|(z, n)| {
                    let k = self.number(v, n);
                    self.node("div", v, 0, &[z, k])
                });
                let sum = self.node("add", v, 0, &[a, b]);
                self.node("add", v, 0, &[sum, c])
            }
            "leaky" => {
                let sum = self.node("add", v, 0, &p);
                let two = self.number(v, 2.);
                self.node("div", v, 0, &[sum, two])
            }
            "diagonal" => {
                let a = self.node("mul", v, 0, &[p[2], x]);
                let b = self.node("mul", v, 0, &[p[3], p[1]]);
                self.node("add", v, 0, &[a, b])
            }
            "gated" => {
                let one = self.number(v, 1.);
                let neg = self.node("neg", v, 0, &[p[2]]);
                let exp = self.node("exp", v, 0, &[neg]);
                let den = self.node("add", v, 0, &[one, exp]);
                let gate = self.node("div", v, 0, &[one, den]);
                let diff = self.node("sub", v, 0, &[p[1], x]);
                let change = self.node("mul", v, 0, &[gate, diff]);
                self.node("add", v, 0, &[x, change])
            }
            "delta" => {
                let pred = self.product(col, x, p[1]);
                let diff = self.node("sub", col, 0, &[p[2], pred]);
                let beta = self.node("broadcast", col, 3, &[p[3]]);
                let correction = self.node("mul", col, 0, &[beta, diff]);
                let kt = self.node("transpose", row, 1, &[p[1]]);
                let update = self.product(m, correction, kt);
                self.node("add", m, 0, &[x, update])
            }
            "linear_attention" => {
                let vt = self.node("transpose", row, 1, &[p[3]]);
                let outer = self.product(m, p[2], vt);
                let next = self.node("add", m, 0, &[x, outer]);
                let z = self.node("add", col, 0, &[p[1], p[2]]);
                let qt = self.node("transpose", row, 1, &[p[4]]);
                let num = self.product(row, qt, next);
                let dot = self.tensor(t, None, &[one, one]);
                let score = self.product(dot, qt, z);
                let den = self.node("broadcast", row, 1 << 17, &[score]);
                let output = self.node("div", row, 0, &[num, den]);
                return self.region(params, &[next, z, output]);
            }
            "causal_attention" => {
                let kt = self.node("transpose", m, 1, &[p[1]]);
                let logits = self.product(row, x, kt);
                let two = self.number(row, 2.);
                let scaled = self.node("div", row, 0, &[logits, two]);
                let peak = self.node("reduce_max", s, 3, &[scaled]);
                let bias = self.node("broadcast", row, 3, &[peak]);
                let centered = self.node("sub", row, 0, &[scaled, bias]);
                let scores = self.node("exp", row, 0, &[centered]);
                let zero = self.number(s, 0.);
                let total = self.node("reduce_sum", s, 3, &[scores, zero]);
                let den = self.node("broadcast", row, 3, &[total]);
                let probs = self.node("div", row, 0, &[scores, den]);
                self.product(row, probs, p[2])
            }
            "rms" => {
                let sq = self.node("square", v, 0, &[x]);
                let avg = self.mean4(s, sq);
                let root = self.node("sqrt", s, 0, &[avg]);
                let den = self.node("broadcast", v, 1, &[root]);
                self.node("div", v, 0, &[x, den])
            }
            "channel_mix" => {
                let a = self.product(col, p[1], x);
                let zero = self.number(col, 0.);
                let mask = self.node("ge", col, 0, &[a, zero]);
                let pos = self.node("mul", col, 0, &[mask, a]);
                let sq = self.node("square", col, 0, &[pos]);
                self.product(col, p[2], sq)
            }
            "squared_error" | "prediction" => {
                let target = if name == "prediction" {
                    self.node("stop_gradient", v, 0, &[p[1]])
                } else {
                    p[1]
                };
                let diff = self.node("sub", v, 0, &[x, target]);
                let sq = self.node("square", v, 0, &[diff]);
                if name == "prediction" {
                    self.mean4(s, sq)
                } else {
                    sq
                }
            }
            _ => unreachable!("checked library name"),
        };
        self.region(params, &[y])
    }
}
