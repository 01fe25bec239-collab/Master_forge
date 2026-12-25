use mf_types::{ObjectType, RequestId};
use mf_wire::{
    Codec, Frame, Message,
    record::{Call, CallKind, Capture, Certainty, ExecReport, Fact, FactKind, Outcome},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

pub(super) fn codec() -> Codec {
    Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::JOBS]).expect("contract bounds")
}

/// JOIN: no observation authorizes a release. Each source reports its own fact.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub tree: Fact,
    pub mount: Fact,
    pub device: Fact,
    pub bill: Fact,
    conflicts: BTreeSet<FactKind>,
}
impl Facts {
    pub fn new(attempt: u64, epoch: u64, now: u64) -> Self {
        let unknown = |kind: FactKind, n| Fact {
            attempt: Some(attempt),
            epoch: Some(epoch),
            sequence: Some(n),
            kind: Some(kind as i32),
            certainty: Some(Certainty::Unknown as i32),
            at_ms: Some(now),
            ..Default::default()
        };
        Self {
            tree: unknown(FactKind::TreeGone, 1),
            mount: unknown(FactKind::MountReleased, 2),
            device: unknown(FactKind::DeviceQuiet, 3),
            bill: unknown(FactKind::BillFinal, 4),
            conflicts: BTreeSet::new(),
        }
    }
    pub fn record(&mut self, f: Fact) -> io::Result<()> {
        let bad = io::ErrorKind::InvalidData;
        codec()
            .encode(Frame {
                request: RequestId::from_raw(0),
                body: Message::Fact(f.clone()),
            })
            .map_err(io::Error::other)?;
        let slot = match f.kind() {
            FactKind::TreeGone => &mut self.tree,
            FactKind::MountReleased => &mut self.mount,
            FactKind::DeviceQuiet => &mut self.device,
            FactKind::BillFinal => &mut self.bill,
            _ => return Err(bad.into()),
        };
        if f.attempt != slot.attempt || f.epoch != slot.epoch || self.conflicts.contains(&f.kind())
        {
            return Err(bad.into());
        }
        if slot.certainty() != Certainty::Unknown && *slot != f {
            self.conflicts.insert(f.kind());
            slot.certainty = Some(Certainty::Unknown as i32);
            slot.used.clear();
            return Err(bad.into());
        }
        *slot = f;
        Ok(())
    }
}
/// The last case, summed up from its captures. A report may only repeat this
/// sum, once. It is no second measurement.
struct Case {
    case: u64,
    repeats: u32,
    nonfinite: Option<u64>,
    refused: bool,
    reported: bool,
}
impl Case {
    fn add(last: &mut Option<Self>, c: &Capture) {
        if last.as_ref().is_none_or(|l| l.case != c.case()) {
            *last = Some(Self {
                case: c.case(),
                repeats: 0,
                nonfinite: Some(0),
                refused: false,
                reported: false,
            });
        }
        let Some(l) = last else { return };
        l.repeats += 1;
        l.nonfinite = l.nonfinite.and_then(|n| n.checked_add(c.nonfinite()));
        l.refused |= c.refusal.is_some();
    }
    fn agrees(last: &mut Option<Self>, r: &ExecReport) -> bool {
        last.as_mut().is_some_and(|l| {
            !std::mem::replace(&mut l.reported, true)
                && l.case == r.case()
                && l.repeats == r.repeats()
                && l.nonfinite == Some(r.nonfinite())
                && l.refused == r.p95_ns.is_none()
        })
    }
}
/// Retained bytes are always available for diagnosis, including after stop.
#[derive(Default, Debug)]
pub struct Output {
    bytes: Vec<u8>,
    fenced: bool,
}
impl Output {
    pub fn append(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data)
    }
    pub fn raw(&self) -> &[u8] {
        &self.bytes
    }
    pub fn fence(&mut self) {
        self.fenced = true
    }
    pub fn accepted(&self, attempt: u64) -> bool {
        self.check(attempt, None)
    }
    pub fn matches_calls(&self, attempt: u64, calls: &[Call]) -> bool {
        self.check(attempt, Some(calls))
    }
    fn check(&self, attempt: u64, calls: Option<&[Call]>) -> bool {
        // A report occupies its own place among run replies. Expand repeats lazily.
        let mut replies = Vec::new();
        let mut design = None;
        let mut case = 0;
        for (i, call) in calls.unwrap_or_default().iter().enumerate() {
            if call.attempt != Some(attempt) || call.sequence != Some(i as u64 + 1) {
                return false;
            }
            match call.kind() {
                CallKind::Load if design.is_none() => design = call.artifact.as_deref(),
                CallKind::Unload => design = None,
                CallKind::Run if call.repeats() > 0 => {
                    let (Some(id), Some(seed)) = (design, call.seed) else {
                        return false;
                    };
                    replies.push((Some((case, id, seed)), call.repeats()));
                    case += 1;
                }
                CallKind::Report => replies.push((None, 1)),
                _ => return false,
            }
        }
        let mut expected = replies.into_iter().flat_map(|(run, n)| {
            (0..n).map(move |repeat| run.map(|(case, id, seed)| (case, repeat, id, seed)))
        });
        if self.fenced {
            return false;
        }
        let codec = codec();
        let mut stream = self.raw();
        let mut seq = 1;
        let mut chunks: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut last = None;
        while let Ok(Some(frame)) = codec.receive(&mut stream) {
            match frame.body {
                Message::Heartbeat(h) if h.attempt() == attempt && h.sequence() == seq => {
                    if calls.is_some() && expected.next() != Some(None)
                        || h.report.is_some_and(|r| !Case::agrees(&mut last, &r))
                    {
                        return false;
                    }
                }
                Message::Capture(c) if c.attempt() == attempt && c.sequence() == seq => {
                    if matches!(
                        c.refusal.as_deref(),
                        Some("WrongArithmetic" | "ZeroRepeats" | "NotLoaded" | "AlreadyLoaded")
                    ) || !c.outputs.iter().all(|v| {
                        v.name()
                            .strip_prefix("out.")
                            .and_then(|s| s.parse::<usize>().ok())
                            .is_some_and(|i| i < c.outputs.len() && v.name() == format!("out.{i}"))
                    }) || !c.state.iter().all(|v| {
                        v.name()
                            .strip_prefix("state.")
                            .is_some_and(|s| !s.is_empty())
                    }) || (calls.is_some()
                        && expected.next()
                            != Some(Some((c.case(), c.repeat(), c.design(), c.seed()))))
                    {
                        return false;
                    }
                    Case::add(&mut last, &c);
                }
                Message::Chunk(c) if c.attempt() == attempt && c.sequence() == seq => {
                    let bytes = chunks.entry(c.name().to_owned()).or_default();
                    if c.offset() != bytes.len() as u64 {
                        return false;
                    }
                    bytes.extend_from_slice(c.data());
                }
                Message::Final(f)
                    if f.attempt() == attempt
                        && f.sequence() == seq
                        && f.outcome() == Outcome::Complete
                        && stream.is_empty() =>
                {
                    for item in f.outputs {
                        let bytes = chunks.remove(item.name()).unwrap_or_default();
                        if item.length() != bytes.len() as u64
                            || item.object() != ObjectType::BLOB.id_of(&bytes).as_bytes()
                        {
                            return false;
                        }
                    }
                    return chunks.is_empty() && expected.next().is_none();
                }
                _ => return false,
            }
            seq += 1;
        }
        false
    }
}
