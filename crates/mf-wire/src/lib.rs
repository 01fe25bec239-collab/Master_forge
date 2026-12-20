#![forbid(unsafe_code)]
//! Versioned, uncompressed protobuf records. Framing belongs to the transport:
//! check the declared size with [Codec::check_length] before reserving memory.
//! Bind a new codec to the agreed features after the hello. Neither negotiation
//! nor a decoded record conveys authorization. Never hash frames as identities.
use mf_types::{
    Amount, ErrorCode, Intent, ObjectId, ProjectId, Reason, Receipt, RequestId, RevisionId, VERSION,
};
use prost::Message as _;
pub mod record;
mod scan;
mod stream;
mod pb {
    include!("../generated/forge.v1.rs");
}
use pb::frame::Body;
pub use stream::StreamError;

pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DEPTH: usize = 32;
pub const MAX_FEATURES: usize = 64;
pub const MAX_OBJECTS: usize = 1024;
/// Entries of one table of a design proposal (choice).
pub const MAX_NODES: usize = 65_536;
/// Operands, parts or parameters of one entry (choice).
pub const MAX_LINKS: usize = 4096;
/// Bytes of one text field (choice).
pub const MAX_TEXT: usize = 4096;
/// Bytes of one piece of output or of one contract (choice).
pub const MAX_PART_BYTES: usize = 1024 * 1024;
pub const SUBMIT: u32 = 1;
pub const WATCH: u32 = 2;
pub const VIEW: u32 = 3;
pub const WORKER: u32 = 4;
pub const SITE: u32 = 5;
/// Grants, leases, reservations and campaign pins.
pub const LEDGER: u32 = 6;
/// The worker protocol and the facts after a stop.
pub const JOBS: u32 = 7;
/// Obligations, contracts and evidence.
pub const CHECKS: u32 = 8;
/// Design proposals and the answers of the test transport.
pub const DESIGNS: u32 = 9;
pub const ALL: &[u32] = &[
    SUBMIT, WATCH, VIEW, WORKER, SITE, LEDGER, JOBS, CHECKS, DESIGNS,
];

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub request: RequestId,
    pub body: Message,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHello {
    pub offered: Vec<u32>,
    pub required: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterRecord([u8; 68]);
impl WriterRecord {
    pub fn read(&self) -> Receipt<'_> {
        Receipt::read(&self.0).expect("validated on receipt")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Negotiate(ClientHello),
    Features(Vec<u32>),
    Submit(Intent),
    Receipt(WriterRecord),
    Watch {
        project: ProjectId,
        incarnation: u64,
        after_seq: u64,
    },
    Event {
        project: ProjectId,
        incarnation: u64,
        sequence: u64,
        detail: String,
    },
    GetView {
        project: ProjectId,
        viewport: u64,
        page: u64,
    },
    Summary {
        objects: Vec<ObjectId>,
        watermark: u64,
    },
    Worker {
        attempt: u64,
        input: ObjectId,
    },
    Site {
        attempt: u64,
        sequence: u64,
        output: ObjectId,
    },
    Failure {
        code: ErrorCode,
        detail: String,
    },
    Grant(record::Grant),
    Lease(record::Lease),
    Reservation(record::Reservation),
    Pin(record::Pin),
    Assignment(record::Assignment),
    Call(record::Call),
    Heartbeat(record::Heartbeat),
    Chunk(record::Chunk),
    Final(record::Final),
    Capture(record::Capture),
    Fact(record::Fact),
    Obligation(record::Obligation),
    Contract(record::Contract),
    Evidence(record::Evidence),
    Proposal(record::Proposal),
    ProposalAnswer(record::ProposalAnswer),
}

#[derive(Debug)]
pub struct Codec {
    bytes: usize,
    depth: usize,
    features: Vec<u32>,
}
fn unique(ids: &[u32]) -> Result<(), Reason> {
    if ids.len() > MAX_FEATURES {
        return Err(Reason::Count);
    }
    for (i, id) in ids.iter().enumerate() {
        if ids[..i].contains(id) {
            return Err(Reason::Duplicate);
        }
    }
    Ok(())
}
fn subset(required: &[u32], available: &[u32]) -> Result<(), Reason> {
    unique(required)?;
    if !required.iter().all(|n| available.contains(n)) {
        return Err(Reason::Required);
    }
    Ok(())
}
impl Codec {
    pub fn new(bytes: usize, depth: usize, features: &[u32]) -> Result<Self, Reason> {
        if !(1..=MAX_BYTES).contains(&bytes) {
            return Err(Reason::Size);
        }
        if !(1..=MAX_DEPTH).contains(&depth) {
            return Err(Reason::Depth);
        }
        subset(features, ALL)?;
        Ok(Self {
            bytes,
            depth,
            features: features.to_vec(),
        })
    }
    pub fn check_length(&self, len: usize) -> Result<(), Reason> {
        if len > self.bytes {
            return Err(Reason::Size);
        }
        Ok(())
    }
    pub fn negotiate(&self, hello: &ClientHello) -> Result<Vec<u32>, Reason> {
        unique(&hello.offered)?;
        subset(&hello.required, &hello.offered)?;
        subset(&hello.required, &self.features)?;
        Ok(hello
            .offered
            .iter()
            .filter(|id| self.features.contains(id))
            .copied()
            .collect())
    }
    /// Check a decoded reply against the original offer before using it.
    pub fn check_reply(&self, hello: &ClientHello, reply: &[u32]) -> Result<(), Reason> {
        let available = self.negotiate(hello)?;
        subset(reply, &available)?;
        subset(&hello.required, reply)
    }
    fn validate(&self, frame: &Frame) -> Result<(), Reason> {
        use Message::*;
        let (feature, depth) = match &frame.body {
            Negotiate(h) => {
                self.negotiate(h)?;
                (None, 2)
            }
            Features(ids) => {
                subset(ids, &self.features)?;
                (None, 2)
            }
            Submit(i) => {
                if i.request != frame.request {
                    return Err(Reason::Malformed);
                }
                (Some(SUBMIT), 4)
            }
            Receipt(r) => {
                if r.read().request() != frame.request {
                    return Err(Reason::InvalidReceipt);
                }
                (Some(SUBMIT), 2)
            }
            Watch { .. } | Event { .. } => (Some(WATCH), 2),
            Summary { objects, .. } => {
                if objects.len() > MAX_OBJECTS {
                    return Err(Reason::Count);
                }
                (Some(VIEW), 2)
            }
            GetView { .. } => (Some(VIEW), 2),
            Worker { .. } => (Some(WORKER), 2),
            Site { .. } => (Some(SITE), 2),
            Failure { .. } => (None, 2),
            Grant(_) | Lease(_) | Reservation(_) | Pin(_) => (Some(LEDGER), 4),
            Assignment(_) | Call(_) | Heartbeat(_) | Chunk(_) | Final(_) | Capture(_) | Fact(_) => {
                (Some(JOBS), 4)
            }
            Obligation(_) | Contract(_) | Evidence(_) => (Some(CHECKS), 4),
            Proposal(_) | ProposalAnswer(_) => (Some(DESIGNS), 4),
        };
        if depth > self.depth {
            return Err(Reason::Depth);
        }
        if feature.is_some_and(|n| !self.features.contains(&n)) {
            return Err(Reason::Required);
        }
        record::check(&frame.body)
    }
    pub fn encode(&self, frame: Frame) -> Result<Vec<u8>, Reason> {
        self.validate(&frame)?;
        let raw = pb::Frame {
            version: Some(VERSION),
            request_id: Some(frame.request.raw().to_le_bytes().to_vec()),
            body: Some(frame.body.into()),
        };
        self.check_length(raw.encoded_len())?;
        let bytes = raw.encode_to_vec();
        // The same limits hold in both directions.
        scan::check(&bytes, self.depth)?;
        Ok(bytes)
    }
    pub fn decode(&self, bytes: &[u8]) -> Result<Frame, Reason> {
        self.check_length(bytes.len())?;
        scan::check(bytes, self.depth)?;
        let raw = pb::Frame::decode(bytes).map_err(|_| Reason::Malformed)?;
        if need(raw.version)? != VERSION {
            return Err(Reason::Version);
        }
        let request = RequestId::from_raw(u128::from_le_bytes(array(raw.request_id)?));
        let frame = Frame {
            request,
            body: unpack(need(raw.body)?, request)?,
        };
        self.validate(&frame)?;
        Ok(frame)
    }
}

impl From<Message> for Body {
    fn from(msg: Message) -> Self {
        use Message::*;
        match msg {
            Negotiate(ClientHello { offered, required }) => {
                Self::Negotiate(pb::ClientHello { offered, required })
            }
            Features(agreed) => Self::Features(pb::Features { agreed }),
            Submit(intent) => {
                let unit = match intent.amount {
                    Amount::Bytes(_) => pb::Unit::Bytes,
                    Amount::Tokens(_) => pb::Unit::Tokens,
                    Amount::Joules(_) => pb::Unit::Joules,
                    Amount::Seconds(_) => pb::Unit::Seconds,
                };
                let (m, e) = intent.amount.parts();
                let amount = pb::Amount {
                    unit: Some(unit as i32),
                    mantissa: Some(m.to_le_bytes().to_vec()),
                    exponent: Some(e),
                };
                let command = pb::Command {
                    project: Some(intent.project.raw()),
                    object: Some(intent.object.as_bytes().to_vec()),
                    amount: Some(amount),
                };
                Self::Submit(pb::Submit {
                    command: Some(command),
                    if_match: Some(intent.if_match.raw()),
                })
            }
            Receipt(r) => Self::Receipt(pb::Receipt {
                writer_record: Some(r.0.to_vec()),
            }),
            Watch {
                project,
                incarnation,
                after_seq,
            } => Self::Watch(pb::Watch {
                project: Some(project.raw()),
                incarnation: Some(incarnation),
                after_seq: Some(after_seq),
            }),
            Event {
                project,
                incarnation,
                sequence,
                detail,
            } => Self::Event(pb::Event {
                project: Some(project.raw()),
                incarnation: Some(incarnation),
                sequence: Some(sequence),
                detail: Some(detail),
            }),
            GetView {
                project,
                viewport,
                page,
            } => Self::GetView(pb::GetView {
                project: Some(project.raw()),
                viewport: Some(viewport),
                page: Some(page),
            }),
            Summary { objects, watermark } => Self::Summary(pb::Summary {
                objects: objects.iter().map(|id| id.as_bytes().to_vec()).collect(),
                watermark: Some(watermark),
            }),
            Worker { attempt, input } => Self::Worker(pb::Worker {
                attempt: Some(attempt),
                input_object: Some(input.as_bytes().to_vec()),
            }),
            Site {
                attempt,
                sequence,
                output,
            } => Self::Site(pb::Site {
                attempt: Some(attempt),
                sequence: Some(sequence),
                output_object: Some(output.as_bytes().to_vec()),
            }),
            Failure { code, detail } => Self::Failure(pb::Failure {
                code: Some(code.get()),
                detail: Some(detail),
            }),
            Grant(r) => Self::Grant(r),
            Lease(r) => Self::Lease(r),
            Reservation(r) => Self::Reservation(r),
            Pin(r) => Self::Pin(r),
            Assignment(r) => Self::Assignment(r),
            Call(r) => Self::Call(r),
            Heartbeat(r) => Self::Heartbeat(r),
            Chunk(r) => Self::Chunk(r),
            Final(r) => Self::Final(r),
            Capture(r) => Self::Capture(r),
            Fact(r) => Self::Fact(r),
            Obligation(r) => Self::Obligation(r),
            Contract(r) => Self::Contract(r),
            Evidence(r) => Self::Evidence(r),
            Proposal(r) => Self::Proposal(r),
            ProposalAnswer(r) => Self::ProposalAnswer(r),
        }
    }
}
fn need<T>(v: Option<T>) -> Result<T, Reason> {
    v.ok_or(Reason::Missing)
}
fn array<const N: usize>(v: Option<Vec<u8>>) -> Result<[u8; N], Reason> {
    need(v)?.try_into().map_err(|_| Reason::Malformed)
}
fn object(data: Option<Vec<u8>>) -> Result<ObjectId, Reason> {
    Ok(ObjectId::from_bytes(
        array(data).map_err(|_| Reason::Digest)?,
    ))
}
fn unpack(body: Body, request: RequestId) -> Result<Message, Reason> {
    use Message::*;
    Ok(match body {
        Body::Negotiate(h) => Negotiate(ClientHello {
            offered: h.offered,
            required: h.required,
        }),
        Body::Features(f) => Features(f.agreed),
        Body::Submit(s) => {
            let cmd = need(s.command)?;
            let a = need(cmd.amount)?;
            let unit = a.unit.ok_or(Reason::Unit)?;
            pb::Unit::try_from(unit).map_err(|_| Reason::UnknownEnum)?;
            let amount = Amount::from_parts(
                unit as u32,
                i128::from_le_bytes(array(a.mantissa)?),
                need(a.exponent)?,
            )?;
            Submit(Intent {
                project: ProjectId::from_raw(need(cmd.project)?),
                request,
                if_match: RevisionId::from_raw(need(s.if_match)?),
                object: object(cmd.object)?,
                amount,
            })
        }
        Body::Receipt(r) => {
            let raw = array(r.writer_record)?;
            mf_types::Receipt::read(&raw)?;
            Receipt(WriterRecord(raw))
        }
        Body::Watch(w) => Watch {
            project: ProjectId::from_raw(need(w.project)?),
            incarnation: need(w.incarnation)?,
            after_seq: need(w.after_seq)?,
        },
        Body::Event(e) => Event {
            project: ProjectId::from_raw(need(e.project)?),
            incarnation: need(e.incarnation)?,
            sequence: need(e.sequence)?,
            detail: need(e.detail)?,
        },
        Body::GetView(v) => GetView {
            project: ProjectId::from_raw(need(v.project)?),
            viewport: need(v.viewport)?,
            page: need(v.page)?,
        },
        Body::Summary(s) => Summary {
            objects: s
                .objects
                .into_iter()
                .map(|id| object(Some(id)))
                .collect::<Result<_, _>>()?,
            watermark: need(s.watermark)?,
        },
        Body::Worker(w) => Worker {
            attempt: need(w.attempt)?,
            input: object(w.input_object)?,
        },
        Body::Site(s) => Site {
            attempt: need(s.attempt)?,
            sequence: need(s.sequence)?,
            output: object(s.output_object)?,
        },
        Body::Failure(f) => Failure {
            code: ErrorCode::from_number(need(f.code)?).ok_or(Reason::UnknownEnum)?,
            detail: need(f.detail)?,
        },
        Body::Grant(r) => Grant(r),
        Body::Lease(r) => Lease(r),
        Body::Reservation(r) => Reservation(r),
        Body::Pin(r) => Pin(r),
        Body::Assignment(r) => Assignment(r),
        Body::Call(r) => Call(r),
        Body::Heartbeat(r) => Heartbeat(r),
        Body::Chunk(r) => Chunk(r),
        Body::Final(r) => Final(r),
        Body::Capture(r) => Capture(r),
        Body::Fact(r) => Fact(r),
        Body::Obligation(r) => Obligation(r),
        Body::Contract(r) => Contract(r),
        Body::Evidence(r) => Evidence(r),
        Body::Proposal(r) => Proposal(r),
        Body::ProposalAnswer(r) => ProposalAnswer(r),
    })
}
