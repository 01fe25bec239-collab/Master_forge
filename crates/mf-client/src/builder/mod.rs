//! Inactive proposal builder. All languages use the same typed calls.
use mf_types::{Reason, RequestId};
use mf_wire::record::*;
pub use mf_wire::record::{
    Direction, ElementType, FlowClass, PartGroup, RoleKind, Scope, SignalKind,
};
use mf_wire::{Codec, DESIGNS, Frame, MAX_BYTES, MAX_DEPTH, Message};
use serde_json::Value;
mod args;
mod library;
pub use library::{Mechanism, library};
mod occurrence;
pub use occurrence::Position;
mod pruning;
mod reachable;
use reachable::Unread;
mod source;
pub use args::{Block, Dim, Field, Param, Port, State, Ty, hex, unhex};
pub use source::*;

enum DraftError {
    Invalid(Reason),
    /// The draft number of a node that no root reaches.
    Unread(u32),
}
impl std::fmt::Display for DraftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(reason) => reason.fmt(f),
            Self::Unread(n) => write!(f, "node {n} is never read; use it or remove it"),
        }
    }
}
impl From<Reason> for DraftError {
    fn from(reason: Reason) -> Self {
        Self::Invalid(reason)
    }
}

#[derive(Default, Clone, Debug)]
pub struct Builder {
    proposal: Proposal,
    calls: Vec<Value>,
    // In-memory comparison only. The service owns persistent identities.
    ordered_root: Option<[u8; 32]>,
    error: Option<&'static str>,
    withdrawn: bool,
    pending: Pending,
    origins: Vec<Mechanism>,
    /// The draft nodes that each origin added.
    origin_nodes: Vec<std::ops::Range<u32>>,
    // Draft handles survive root edits and source replay. Bind labels to
    // positions only once the caller selects the current roots.
    source_labels: std::collections::BTreeMap<u32, Annotation>,
}

// Cloning a draft never duplicates an outstanding request.
#[derive(Default, Debug)]
struct Pending(Option<(RequestId, bool)>);
impl Clone for Pending {
    fn clone(&self) -> Self {
        Self::default()
    }
}
fn push<T>(rows: &mut Vec<T>, row: T) -> u32 {
    let id = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    rows.push(row);
    id
}

/// Define typed methods, their line adapter and their replay arguments together.
macro_rules! calls {
    ($( $(#[$meta:meta])* fn $name:ident($b:ident $(,$arg:ident:$ty:ty)* $(,)?) -> $ret:ty $body:block)*)=>{
        pub const CALLS:&[&str]=&[$(stringify!($name)),*];
        pub fn call_results()->Value{
            Value::Object([$( (stringify!($name).into(),Value::from(<$ret as args::Reply>::KIND)) ),*].into_iter().collect())
        }
        impl Builder{
            $( $(#[$meta])* pub fn $name(&mut $b,$($arg:<$ty as Field>::View<'_>),*)->$ret{
                $b.pending.0=None;
                if !matches!(stringify!($name), "annotate" | "count") {
                    $b.ordered_root=None;
                }
                $b.calls.push(Value::Array(vec![Value::from(stringify!($name)),$(<$ty>::write($arg)),*]));
                $body
            })*
            pub fn apply_json(&mut self,line:&str)->Result<Value,&'static str>{
                if line.len()>MAX_BYTES{return Err("ProposalTooLarge")}
                let fields:Vec<Value>=serde_json::from_str(line).map_err(|_|"expected one JSON array")?;
                let (call,args)=fields.split_first().ok_or("missing call")?;
                let mut it=args.iter();
                let reply=match call.as_str().ok_or("invalid call")?{
                    $(stringify!($name)=>{
                        $(let $arg=<$ty>::read(it.next().ok_or("missing argument")?).ok_or(concat!("invalid ",stringify!($arg)))?;)*
                        if it.next().is_some(){return Err("extra argument")}
                        <$ret>::write(self.$name($($arg.view()),*))
                    })*
                    _=>return Err("unknown builder call")
                };
                match self.error{Some(e)=>Err(e),None=>Ok(reply)}
            }
        }
    };
}

impl Builder {
    fn node(&mut self, name: &str, ty: Ty, word: u32, inputs: &[Port]) -> Port {
        Port(push(
            &mut self.proposal.nodes,
            Node {
                operation: Some(name.into()),
                version: Some(1),
                r#type: Some(ty.0),
                setting: Some(word.into()),
                operands: inputs.iter().map(|p| p.0).collect(),
                ..Default::default()
            },
        ))
    }
    fn value(
        &mut self,
        kind: ValueKind,
        element: ElementType,
        floor: Option<ElementType>,
        shape: &[Dim],
    ) -> Ty {
        Ty(push(
            &mut self.proposal.types,
            ValueType {
                kind: Some(kind as i32),
                element: Some(element as i32),
                floor: floor.map(|x| x as i32),
                dimensions: shape.iter().map(|d| d.0).collect(),
                ..Default::default()
            },
        ))
    }
    fn edit(&mut self, p: Port, f: impl FnOnce(&mut Node)) {
        if let Some(n) = self.proposal.nodes.get_mut(p.0 as usize) {
            f(n)
        } else {
            self.error = Some("unknown node")
        }
    }
    pub fn inspect(&self) -> &Proposal {
        &self.proposal
    }
    /// Refuses a node that no root reaches. `submit` names it.
    pub fn finish(self) -> Result<Proposal, Reason> {
        self.finish_checked().map_err(|e| match e {
            DraftError::Invalid(reason) => reason,
            DraftError::Unread(_) => Reason::Malformed,
        })
    }

    fn finish_checked(mut self) -> Result<Proposal, DraftError> {
        if self.error.is_some() {
            return Err(Reason::Malformed.into());
        }
        let kept = reachable::compact(&mut self.proposal, Unread::Refuse)?;
        self.proposal.origins = self.used_origins(&kept);
        Codec::new(MAX_BYTES, MAX_DEPTH, &[DESIGNS])?.encode(Frame {
            request: RequestId::from_raw(1),
            body: Message::Proposal(self.proposal.clone()),
        })?;
        Ok(self.proposal)
    }
}

calls! {
    fn annotate(self, port:Port, name:String, comment:String, layout:String) -> () {
        if self.proposal.nodes.get(port.0 as usize).is_none(){self.error=Some("unknown annotation port");return}
        if [name,comment,layout].iter().any(|s|s.len()>mf_wire::MAX_TEXT){self.error=Some("annotation too long");return}
        self.source_labels.insert(port.0,Annotation{name:name.into(),comment:comment.into(),layout:layout.into()});
    }
    fn mechanism(self,name:String,reference:[u8;32],licence:String) -> Block {
        let Some(entry)=library().find(|e|e.name==name && e.reference==reference && e.licence==licence) else {
            self.error=Some("unknown mechanism, reference or licence");
            return Block(u32::MAX)
        };
        self.origins.push(entry);
        let keep=self.calls.len();
        let first=self.proposal.nodes.len() as u32;
        let block=self.build_entry(name);
        self.origin_nodes.push(first..self.proposal.nodes.len() as u32);
        // Regeneration replays the pinned library call once.
        self.calls.truncate(keep);
        block
    }
    fn variable(self, name: String) -> Dim {
        Dim(push(
            &mut self.proposal.dimensions,
            Dimension {
                kind: Some(DimensionKind::Variable as i32),
                name: Some(name.into()),
                ..Default::default()
            },
        ))
    }
    fn literal(self, n: u32) -> Dim {
        Dim(push(
            &mut self.proposal.dimensions,
            Dimension {
                kind: Some(DimensionKind::Literal as i32),
                number: Some(n.into()),
                ..Default::default()
            },
        ))
    }
    fn dimension(
        self,
        kind: String,
        left: Dim,
        right: Option<Dim>,
        number: Option<i64>,
    ) -> Dim {
        let k = match kind {
            "scale" => DimensionKind::Scale,
            "add" => DimensionKind::Add,
            "product" => DimensionKind::Product,
            "floordiv" => DimensionKind::FloorDiv,
            "mod" => DimensionKind::Modulo,
            _ => {
                self.error = Some("unknown dimension expression");
                return Dim(u32::MAX);
            }
        };
        if matches!(k, DimensionKind::FloorDiv | DimensionKind::Modulo)
            && number.is_none_or(|n| n <= 0)
        {
            self.error = Some("dimension expression: divisor must be positive")
        }
        Dim(push(
            &mut self.proposal.dimensions,
            Dimension {
                kind: Some(k as i32),
                left: Some(left.0),
                right: right.map(|x| x.0),
                number,
                ..Default::default()
            },
        ))
    }
    fn range(self, name: String, least: u32, most: u32) -> Dim {
        Dim(push(
            &mut self.proposal.dimensions,
            Dimension {
                kind: Some(DimensionKind::Range as i32),
                name: Some(name.into()),
                least: Some(least),
                most: Some(most),
                ..Default::default()
            },
        ))
    }
    fn tensor(self, element: ElementType, floor: Option<ElementType>, shape: Vec<Dim>) -> Ty {
        self.value(ValueKind::Tensor, element, floor, shape)
    }
    fn scalar(self, element: ElementType, floor: Option<ElementType>) -> Ty {
        self.value(ValueKind::Scalar, element, floor, &[])
    }
    fn key(self, name: String, version: u32) -> Ty {
        Ty(push(
            &mut self.proposal.types,
            ValueType {
                kind: Some(ValueKind::Key as i32),
                name: Some(name.into()),
                version: Some(version),
                ..Default::default()
            },
        ))
    }
    fn token(self, name: String) -> Ty {
        Ty(push(
            &mut self.proposal.types,
            ValueType {
                kind: Some(ValueKind::Token as i32),
                name: Some(name.into()),
                ..Default::default()
            },
        ))
    }
    fn tuple(self, parts: Vec<Ty>) -> Ty {
        Ty(push(
            &mut self.proposal.types,
            ValueType {
                kind: Some(ValueKind::Tuple as i32),
                parts: parts.iter().map(|p| p.0).collect(),
                ..Default::default()
            },
        ))
    }
    fn state(self, ty: Ty) -> State {
        State(push(
            &mut self.proposal.types,
            ValueType {
                kind: Some(ValueKind::State as i32),
                parts: vec![ty.0],
                ..Default::default()
            },
        ))
    }
    fn input(self, ty: Ty, slot: u32) -> Port {
        self.node("input", ty, slot, &[])
    }
    fn count(self, n: u32) -> u32 {
        n
    }
    fn implementation(self, abi: u32) -> () {
        if abi != mf_types::VERSION {
            self.error = Some("implementation resolution: unknown ABI")
        }
    }
    fn guard(self, ty: Ty, width: u32) -> Port {
        let last = self
            .proposal
            .types
            .get(ty.0 as usize)
            .and_then(|v| v.dimensions.last())
            .and_then(|d| self.proposal.dimensions.get(*d as usize));
        if width==0 || last.and_then(|d| d.number) != Some(width.into())
            || !last.is_some_and(|d| d.kind() == DimensionKind::Literal)
        {
            self.error = Some("guard declaration: wrong width");
            return Port(u32::MAX)
        }
        // The frozen profile has a positive literal length. Materialize the
        // predicate in the graph, with no independent flag input.
        let length=last.unwrap().number() as u32;
        let integer=self.value(ValueKind::Scalar,ElementType::U32,None,&[]);
        let boolean=self.value(ValueKind::Scalar,ElementType::Bool,None,&[]);
        let bound=self.node("const",integer,width,&[]);
        let n=self.node("const",integer,length,&[]);
        self.node("ge",boolean,0,&[bound,n])
    }
    fn floor(self, ty: Ty, element: ElementType) -> () {
        if let Some(t) = self.proposal.types.get_mut(ty.0 as usize) {
            t.floor = Some(element as i32)
        } else {
            self.error = Some("unknown type")
        }
    }
    fn constant(self, ty: Ty, bits: String) -> Port {
        let Some(word) = unhex(bits).filter(|v| v.len() == 4) else {
            self.error = Some("constant needs eight hexadecimal digits");
            return Port(u32::MAX);
        };
        self.node(
            "const",
            ty,
            u32::from_be_bytes(word.try_into().expect("four bytes")),
            &[],
        )
    }
    fn param(self, ty: Ty, position: u32) -> Port {
        self.node("param", ty, position, &[])
    }
    fn weight(self, ty: Ty, slot: u32, instance: u32) -> Port {
        let p = self.node("weight", ty, slot, &[]);
        self.edit(p, |n| {
            n.role = Some(Role {
                kind: Some(RoleKind::Parameter as i32),
                slot: Some(slot),
                instance: Some(instance),
                ..Default::default()
            })
        });
        p
    }
    fn op(self, name: String, ty: Ty, setting: u32, inputs: Vec<Port>) -> Port {
        self.node(name, ty, setting, inputs)
    }
    fn bind(self, port: Port, derivative: [u8; 32]) -> () {
        self.edit(port, |n| n.derivative = Some(derivative.to_vec()))
    }
    fn role(self, port: Port, role: RoleKind, name: String) -> () {
        self.edit(port, |n| {
            n.role = Some(Role {
                kind: Some(role as i32),
                name: (!name.is_empty()).then(|| name.into()),
                ..Default::default()
            })
        })
    }
    /// Tag a part as a mechanism slot. The kind names it, such as attention.
    /// The class is the information flow that every replacement must keep.
    fn slot(self, port: Port, kind: String, class: FlowClass) -> () {
        self.edit(port, |n| {
            n.role = Some(Role {
                kind: Some(RoleKind::Mechanism as i32),
                name: Some(kind.into()),
                class: Some(class as i32),
                ..Default::default()
            })
        })
    }
    /// Declare a slot autoregressive. It writes over one axis of one of its
    /// operands. Every scan over that axis must run in the same direction.
    fn writes(self, port: Port, operand: u32, axis: u32, direction: Direction) -> () {
        let mut found = false;
        self.edit(port, |n| {
            if let Some(role) = n.role.as_mut().filter(|r| r.kind() == RoleKind::Mechanism) {
                role.writing_port = Some(operand);
                role.writing_axis = Some(axis);
                role.writing = Some(direction as i32);
                found = true;
            }
        });
        if !found {
            self.error = Some("declare the mechanism slot first")
        }
    }
    fn state_in(self, state: State, name: String) -> Port {
        let p = self.node("state_in", Ty(state.0), 0, &[]);
        self.edit(p, |n| n.role = Some(state_role(name)));
        p
    }
    fn state_out(
        self,
        state: State,
        name: String,
        prior: Port,
        value: Port,
        delay: u32,
    ) -> Port {
        let p = self.node("state_out", Ty(state.0), 0, &[prior, value]);
        self.edit(p, |n| {
            n.role = Some(state_role(name));
            n.flow = Some(Flow {
                kind: Some(FlowKind::State as i32),
                delay: Some(delay),
                ..Default::default()
            })
        });
        p
    }
    fn call(self, ty: Ty, body: Block, instance: u32, args: Vec<Port>) -> Port {
        let p = self.node("call", ty, 0, args);
        self.edit(p, |n| {
            n.regions.push(body.0);
            n.setting = Some(u64::from(instance) << 32)
        });
        p
    }
    fn branch(self, ty: Ty, yes: Block, no: Block, args: Vec<Port>) -> Port {
        // The AIR join resolves dimension expressions and constraints.
        let p = self.node("cond", ty, 0, args);
        self.edit(p, |n| {
            n.regions = vec![yes.0, no.0];
            n.flow = Some(Flow {
                kind: Some(FlowKind::Cond as i32),
                ..Default::default()
            })
        });
        p
    }
    fn repeat(
        self,
        ty: Ty,
        test: Block,
        body: Block,
        maximum: u64,
        carry: u32,
        args: Vec<Port>,
    ) -> Port {
        let p = self.node("while", ty, 0, args);
        self.edit(p, |n| {
            n.regions = vec![test.0, body.0];
            n.flow = Some(Flow {
                kind: Some(FlowKind::While as i32),
                maximum: Some(maximum),
                carry: Some(carry),
                ..Default::default()
            })
        });
        p
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "each scan attribute is explicit on both routes"
    )]
    fn scan(
        self,
        ty: Ty,
        body: Block,
        steps: Dim,
        axis: u32,
        reverse: bool,
        carry: u32,
        args: Vec<Port>,
    ) -> Port {
        let p = self.node("scan", ty, 0, args);
        self.edit(p, |n| {
            n.regions.push(body.0);
            n.flow = Some(Flow {
                kind: Some(FlowKind::Scan as i32),
                steps: Some(steps.0),
                axis: Some(axis),
                reverse: Some(reverse),
                carry: Some(carry),
                ..Default::default()
            })
        });
        p
    }
    fn region(self, params: Vec<Ty>, results: Vec<Port>) -> Block {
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
    fn learning(self, model: Block, objective: Option<Block>) -> () {
        self.proposal.root = Some(model.0);
        let record=self.proposal.learning.get_or_insert_default();
        record.model=Some(model.0);
        record.objective=objective.map(|r|r.0);
    }
    fn signal(self, kind: SignalKind, node: Port, port: u32, ty: Ty) -> u32 {
        push(
            &mut self.proposal.learning.get_or_insert_default().signals,
            Signal {
                kind: Some(kind as i32),
                node: Some(node.0),
                port: Some(port),
                r#type: Some(ty.0),
            },
        )
    }
    fn part(self, slot: u32, instance: u32, group: PartGroup) -> Param {
        Param(push(
            &mut self.proposal.learning.get_or_insert_default().parts,
            Part {
                slot: Some(slot),
                instance: Some(instance),
                group: Some(group as i32),
            },
        ))
    }
    fn context(self, name: String, scope: Scope, ty: Ty) -> u32 {
        push(
            &mut self.proposal.learning.get_or_insert_default().contexts,
            Context {
                name: Some(name.into()),
                scope: Some(scope as i32),
                r#type: Some(ty.0),
            },
        )
    }
    fn update(
        self,
        rule: Block,
        signals: Vec<u32>,
        writes: Vec<Param>,
        contexts: Vec<u32>,
        after: Option<u32>,
    ) -> u32 {
        push(
            &mut self.proposal.learning.get_or_insert_default().updates,
            Update {
                rule: Some(rule.0),
                signals: signals.to_vec(),
                writes: writes.iter().map(|p| p.0).collect(),
                contexts: contexts.to_vec(),
                after,
            },
        )
    }
}
fn state_role(name: &str) -> Role {
    Role {
        kind: Some(RoleKind::State as i32),
        name: Some(name.into()),
        ..Default::default()
    }
}

pub fn scan(
    builder: &mut Builder,
    ty: Ty,
    body: Block,
    steps: Dim,
    carry: u32,
    args: &[Port],
) -> Port {
    builder.scan(ty, body, steps, 0, false, carry, args)
}

impl Builder {
    pub fn withdraw(&mut self) {
        self.pending.0 = None;
        self.ordered_root = None;
        self.withdrawn = true
    }
    pub fn submit(&mut self, output: &mut impl std::io::Write) -> Result<(), String> {
        if self.withdrawn {
            return Err("draft canceled".into());
        }
        use std::hash::{BuildHasher, RandomState};
        use std::sync::LazyLock;
        use std::sync::atomic::{AtomicU64, Ordering};
        // A process session and a non-wrapping sequence identify replies.
        // This is a correlation ID only. It carries no authority.
        static SESSION: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.pending.0 = None;
        self.ordered_root = None;
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| "request IDs exhausted")?;
        let session = SESSION.hash_one(std::process::id());
        let request = RequestId::from_raw((u128::from(session) << 64) | u128::from(id));
        let proposal = self.clone().finish_checked().map_err(|e| e.to_string())?;
        // The ordered primal does not bind the learning record or explicit
        // derivatives.
        let covers_design = proposal.learning.is_none()
            && proposal.nodes.iter().all(|node| node.derivative.is_none());
        Codec::new(MAX_BYTES, MAX_DEPTH, &[DESIGNS])
            .map_err(|e| e.to_string())?
            .send(
                output,
                Frame {
                    request,
                    body: Message::Proposal(proposal),
                },
            )
            .map_err(|e| e.to_string())?;
        self.pending.0 = Some((request, covers_design));
        Ok(())
    }
    /// The reply’s `test_form` is test only, until air-se/3. Never store it or use it as an identity.
    pub fn answer(&mut self, mut bytes: &[u8]) -> Result<mf_wire::record::ProposalAnswer, String> {
        if self.withdrawn {
            return Err("draft canceled".into());
        }
        let frame = Codec::new(MAX_BYTES, MAX_DEPTH, &[DESIGNS])
            .map_err(|e| e.to_string())?
            .receive(&mut bytes)
            .map_err(|e| e.to_string())?
            .ok_or("missing answer")?;
        let (request, covers_design) = self.pending.0.ok_or("wrong request or trailing answer")?;
        if frame.request != request || !bytes.is_empty() {
            return Err("wrong request or trailing answer".into());
        }
        self.pending.0 = None;
        match frame.body {
            Message::Failure { code, detail } => Err(format!("{}: {detail}", code.get())),
            Message::ProposalAnswer(a) => {
                if covers_design {
                    self.ordered_root =
                        a.test_root.as_deref().and_then(|root| root.try_into().ok());
                }
                Ok(a)
            }
            _ => Err("expected proposal answer".into()),
        }
    }
}
