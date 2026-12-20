//! The one list of builder calls behind every language. Makes proposals only.
use mf_types::{Reason, RequestId};
pub use mf_wire::record::ElementType;
use mf_wire::record::*;
use mf_wire::{Codec, DESIGNS, Frame, MAX_BYTES, MAX_DEPTH, Message};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dim(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ty(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block(pub u32);

#[derive(Default, Clone, Debug)]
pub struct Builder {
    proposal: Proposal,
}

fn push<T>(rows: &mut Vec<T>, row: T) -> u32 {
    let id = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    rows.push(row);
    id
}

impl Builder {
    pub fn variable(&mut self, name: &str) -> Dim {
        Dim(push(
            &mut self.proposal.dimensions,
            Dimension {
                kind: Some(DimensionKind::Variable as i32),
                name: Some(name.into()),
                ..Default::default()
            },
        ))
    }
    pub fn literal(&mut self, n: u32) -> Dim {
        Dim(push(
            &mut self.proposal.dimensions,
            Dimension {
                kind: Some(DimensionKind::Literal as i32),
                number: Some(n.into()),
                ..Default::default()
            },
        ))
    }
    pub fn tensor(
        &mut self,
        element: ElementType,
        floor: Option<ElementType>,
        shape: &[Dim],
    ) -> Ty {
        Ty(push(
            &mut self.proposal.types,
            ValueType {
                kind: Some(ValueKind::Tensor as i32),
                element: Some(element as i32),
                floor: floor.map(|x| x as i32),
                dimensions: shape.iter().map(|d| d.0).collect(),
                ..Default::default()
            },
        ))
    }
    pub fn input(&mut self, ty: Ty, slot: u32) -> Port {
        self.op("input", ty, slot, &[])
    }
    pub fn op(&mut self, name: &str, ty: Ty, setting: u32, inputs: &[Port]) -> Port {
        Port(push(
            &mut self.proposal.nodes,
            Node {
                operation: Some(name.into()),
                version: Some(1),
                r#type: Some(ty.0),
                setting: Some(setting.into()),
                operands: inputs.iter().map(|p| p.0).collect(),
                ..Default::default()
            },
        ))
    }
    /// The last region is the default entry point.
    pub fn region(&mut self, params: &[Ty], results: &[Port]) -> Block {
        let id = push(
            &mut self.proposal.regions,
            Region {
                parameters: params.iter().map(|t| t.0).collect(),
                results: results.iter().map(|p| p.0).collect(),
            },
        );
        self.proposal.root = Some(id);
        Block(id)
    }
    pub fn finish(self) -> Result<Proposal, Reason> {
        Codec::new(MAX_BYTES, MAX_DEPTH, &[DESIGNS])?.encode(Frame {
            request: RequestId::from_raw(1),
            body: Message::Proposal(self.proposal.clone()),
        })?;
        Ok(self.proposal)
    }
}
