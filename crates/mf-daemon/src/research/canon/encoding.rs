//! The caller supplies the exact versioned identifiers and settings of the
//! grammar. Sharing is structural: uses point to the same resource node.
use super::Design;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub operation: Vec<u8>,
    /// Set only when the grammar permits all operand permutations.
    pub commutative: bool,
    pub dtype: Vec<u8>,
    pub shape: Vec<u64>,
    pub numeric: Vec<u8>,
    pub effects: Vec<u8>,
    pub rng: Vec<u8>,
    pub code: Vec<u8>,
    pub abi: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Operand,
    Parameter,
    Alias,
    State { delay: u64, initial: Vec<u8> },
}

#[derive(Clone, Debug)]
pub struct Connection {
    pub from: usize,
    pub output: u32,
    pub to: usize,
    /// Unique destination port within this role.
    pub input: u32,
    pub role: Role,
}

fn field(out: &mut Vec<u8>, data: &[u8]) {
    out.extend((data.len() as u64).to_be_bytes());
    out.extend(data);
}

impl Node {
    fn label(&self) -> Vec<u8> {
        let mut out = vec![1, self.commutative as u8];
        for part in [
            &self.operation,
            &self.dtype,
            &self.numeric,
            &self.effects,
            &self.rng,
            &self.code,
            &self.abi,
        ] {
            field(&mut out, part);
        }
        out.extend((self.shape.len() as u64).to_be_bytes());
        for dim in &self.shape {
            out.extend(dim.to_be_bytes());
        }
        out
    }
}

impl Design {
    /// One intermediate node per connection keeps source and destination
    /// ports together, even on parallel edges and feedback cycles. In a
    /// mapping, original nodes come first, followed by ports in input order.
    pub fn encode(nodes: &[Node], connections: &[Connection]) -> Result<Self, &'static str> {
        let mut labels = nodes.iter().map(Node::label).collect::<Vec<_>>();
        let mut edges = vec![];
        let mut used = BTreeSet::new();
        for link in connections {
            if link.from >= nodes.len() || link.to >= nodes.len() {
                return Err("Unknown connection endpoint. Refer to an original node.");
            }
            let tag = match link.role {
                Role::Operand => 0,
                Role::Parameter => 1,
                Role::Alias => 2,
                Role::State { .. } => 3,
            };
            if !used.insert((link.to, tag, link.input)) {
                return Err("Repeated input port. Give each connection a distinct port.");
            }
            let mut port = vec![2, tag];
            port.extend(link.output.to_be_bytes());
            if link.role != Role::Operand || !nodes[link.to].commutative {
                port.extend(link.input.to_be_bytes());
            }
            if let Role::State { delay, initial } = &link.role {
                port.extend(delay.to_be_bytes());
                field(&mut port, initial);
            }
            let i = labels.len();
            labels.push(port);
            edges.extend([(link.from, i), (i, link.to)]);
        }
        Self::build(labels, edges)
    }
}
