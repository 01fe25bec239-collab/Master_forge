#![forbid(unsafe_code)]
//! JOIN Replace the framing loop with the shared supervised worker loop.
use mf_reference::{Design, Element, Error, Number, Report, Tensor, Type, arithmetic, reference};
use mf_types::{ObjectId, RequestId};
use mf_wire::{
    Codec, Frame, JOBS, MAX_BYTES, MAX_DEPTH, MAX_OBJECTS, Message, StreamError, record::*,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    time::Instant,
};

fn reason(e: Error) -> String {
    match e {
        Error::Unsupported(name) => format!("Unsupported({name})"),
        other => other.kind().into(),
    }
}

fn load(call: &Call, a: &Assignment) -> Result<(ObjectId, Design), String> {
    let id = ObjectId::from_bytes(call.artifact().try_into().map_err(|_| "InvalidArtifact")?);
    let entry = a
        .inputs
        .iter()
        .find(|o| o.object() == id.as_bytes())
        .ok_or("UnassignedArtifact")?;
    let path = id.to_hex();
    let info = fs::symlink_metadata(&path).map_err(|_| "MissingArtifact")?;
    if !info.is_file() || info.len() != entry.length() || info.len() > MAX_BYTES as u64 {
        return Err("InvalidArtifact".into());
    }
    let mut bytes = vec![];
    fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| "InvalidArtifact")?;
    Ok((id, Design::decode(&bytes, id).map_err(reason)?))
}

fn inputs(call: &Call) -> Result<BTreeMap<String, Tensor>, &'static str> {
    call.inputs
        .iter()
        .map(|v| {
            if v.element() != Element::F32 {
                return Err("ShapeMismatch");
            }
            let ty = Type::Array(Element::F32, v.shape.iter().map(|&d| d as usize).collect());
            let data = v
                .words()
                .chunks_exact(4)
                .map(|b| Number::Float(f32::from_le_bytes(b.try_into().unwrap()) as f64))
                .collect();
            Ok((v.name().into(), Tensor { ty, data }))
        })
        .collect()
}

fn capture(c: &mut Capture, r: Report) -> Result<(), &'static str> {
    // The current sealed profile has only f32 tensors and no state roles.
    if !r.state.is_empty() {
        return Err("Unsupported(state)");
    }
    if r.outputs.len() > MAX_OBJECTS
        || r.outputs.iter().map(|o| o.data.len()).sum::<usize>() > MAX_BYTES / 8
    {
        return Err("OutputTooLarge");
    }
    let mut outputs = vec![];
    for (i, t) in r.outputs.iter().enumerate() {
        let Type::Array(_, d) = &t.ty else {
            return Err("ShapeMismatch");
        };
        let mut words = Vec::with_capacity(t.data.len() * 8);
        for &x in t.data.iter() {
            let Number::Float(f) = x else {
                return Err("ShapeMismatch");
            };
            words.extend(f.to_le_bytes())
        }
        outputs.push(Value {
            name: Some(format!("out.{i}")),
            element: Some(Element::F64 as i32),
            shape: d.iter().map(|&n| n as u32).collect(),
            words: Some(words),
        });
    }
    c.outputs = outputs;
    c.nonfinite = Some(r.nonfinite);
    Ok(())
}

struct Sender<W> {
    pipe: W,
    codec: Codec,
    request: RequestId,
    attempt: u64,
    sequence: u64,
}
impl<W: Write> Sender<W> {
    fn send(&mut self, body: Message) -> Result<(), StreamError> {
        self.codec.send(
            &mut self.pipe,
            Frame {
                request: self.request,
                body,
            },
        )?;
        self.sequence += 1;
        Ok(())
    }
    fn finish(&mut self, outcome: Outcome, reason: &str) -> Result<(), StreamError> {
        self.send(Message::Final(Final {
            attempt: Some(self.attempt),
            sequence: Some(self.sequence),
            outcome: Some(outcome as i32),
            outputs: vec![],
            reason: (outcome != Outcome::Complete).then(|| reason.to_owned()),
        }))
    }
    fn serve(&mut self, input: &mut impl Read, a: &Assignment) -> Result<(), StreamError> {
        let start = Instant::now();
        let mut loaded = None;
        let mut case = 0;
        for sequence in 1u64.. {
            let frame = match self.codec.receive(input) {
                Ok(Some(f)) => f,
                Ok(None) => return self.finish(Outcome::Complete, ""),
                Err(StreamError::Refused(_)) => {
                    return self.finish(Outcome::Refused, "InvalidCall");
                }
                Err(_) => return self.finish(Outcome::Failed, "BrokenStream"),
            };
            self.request = frame.request;
            let Message::Call(c) = frame.body else {
                return self.finish(Outcome::Refused, "ExpectedCall");
            };
            if c.attempt() != self.attempt || c.sequence() != sequence {
                return self.finish(Outcome::Refused, "WrongAttemptOrSequence");
            }
            match c.kind() {
                CallKind::Load => {
                    if loaded.is_some() {
                        return self.finish(Outcome::Refused, "AlreadyLoaded");
                    }
                    match load(&c, a) {
                        Ok(pair) => loaded = Some(pair),
                        Err(reason) => return self.finish(Outcome::Refused, &reason),
                    }
                }
                CallKind::Run => {
                    let Some((id, design)) = &loaded else {
                        return self.finish(Outcome::Refused, "NotLoaded");
                    };
                    if c.repeats() == 0 {
                        return self.finish(Outcome::Refused, "ZeroRepeats");
                    }
                    if arithmetic().is_err() {
                        return self.finish(Outcome::Failed, "WrongArithmetic");
                    }
                    let args = match inputs(&c) {
                        Ok(v) => v,
                        Err(s) => return self.finish(Outcome::Refused, s),
                    };
                    let (p, slots) = match design.program(&args) {
                        Ok(v) => v,
                        Err(e) => return self.finish(Outcome::Refused, &reason(e)),
                    };
                    for repeat in 0..c.repeats() {
                        let mut result = Capture {
                            attempt: c.attempt,
                            sequence: Some(self.sequence),
                            design: Some(id.as_bytes().to_vec()),
                            case: Some(case),
                            repeat: Some(repeat),
                            seed: c.seed,
                            nonfinite: Some(0),
                            ..Default::default()
                        };
                        result.refusal = match reference(&p, &slots) {
                            Ok(r) => capture(&mut result, r).err().map(String::from),
                            Err(Error::WrongArithmetic) => {
                                return self.finish(Outcome::Failed, "WrongArithmetic");
                            }
                            Err(e) => Some(reason(e)),
                        };
                        match self.send(Message::Capture(result.clone())) {
                            Err(StreamError::Refused(_)) => {
                                result.outputs.clear();
                                result.nonfinite = Some(0);
                                result.refusal = Some("OutputTooLarge".into());
                                self.send(Message::Capture(result))?;
                            }
                            r => r?,
                        }
                    }
                    case += 1;
                }
                CallKind::Report => self.send(Message::Heartbeat(Heartbeat {
                    attempt: c.attempt,
                    sequence: Some(self.sequence),
                    used: vec![Charge {
                        meter: Some(Meter::WallNanoseconds as i32),
                        amount: Some(start.elapsed().as_nanos() as u64),
                    }],
                }))?,
                CallKind::Unload => loaded = None,
                CallKind::Stop => return self.finish(Outcome::Stopped, "Stopped"),
                _ => return self.finish(Outcome::Refused, "InvalidCall"),
            }
        }
        unreachable!()
    }
}
/// The interpreter runs a region inside the call that names it. A debug build
/// needs up to 1.25 MiB for the deepest nesting that the registry seals, which
/// is more than some systems give the first thread. This is over six times that.
const STACK: usize = 8 << 20;

fn main() -> Result<(), StreamError> {
    let worker = std::thread::Builder::new().stack_size(STACK).spawn(work)?;
    worker
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}
fn work() -> Result<(), StreamError> {
    let codec = Codec::new(MAX_BYTES, MAX_DEPTH, &[JOBS]).map_err(StreamError::Refused)?;
    let mut input = io::stdin().lock();
    let Some(Frame {
        request,
        body: Message::Assignment(a),
    }) = codec.receive(&mut input)?
    else {
        return Err(StreamError::Cut);
    };
    Sender {
        pipe: io::stdout().lock(),
        codec,
        request,
        attempt: a.attempt(),
        sequence: 1,
    }
    .serve(&mut input, &a)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refusal_names_operation() {
        assert_eq!(
            reason(Error::Unsupported("sample".into())),
            "Unsupported(sample)"
        );
        assert_eq!(reason(Error::ShapeMismatch), "ShapeMismatch");
    }
}
