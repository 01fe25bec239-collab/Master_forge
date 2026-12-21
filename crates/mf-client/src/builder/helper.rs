#![forbid(unsafe_code)]
//! Bounded line adapter for a single draft. Never launches a service.
use mf_client::builder::Field;
use mf_client::builder::{Builder, call_results, hex, unhex};
use mf_client::builder::{Lang, SourceArtifact, regenerate};
use mf_types::RequestId;
use mf_wire::{Codec, DESIGNS, Frame, MAX_BYTES, MAX_DEPTH, Message, record::ProposalAnswer};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

fn schema() -> &'static Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        let mut schema = call_results();
        for name in [
            "source",
            "submit",
            "answer",
            "diff",
            "library",
            "annotations",
        ] {
            schema[name] = Value::from(name);
        }
        schema["diff_submit"] = Value::from("diff_submit");
        schema["diff_answer"] = Value::from("diff");
        for name in ["reopen", "withdraw"] {
            schema[name] = Value::from("unit");
        }
        schema
    })
}

fn library_reply() -> Value {
    Value::Array(mf_client::builder::library().map(|e|
            json!({"name":e.name,"version":e.version.to_string(),"reference":hex(&e.reference),
              "contract":e.contract,"paper":e.paper,"licence":e.licence,"equivalents":e.equivalents})
        ).collect())
}

// Validate the received JSON through the same record types and codec as
// the producer. This also covers the bytes after they cross the pipe.
fn check(kind: &str, v: &Value) -> Option<()> {
    let codec = || Codec::new(MAX_BYTES, MAX_DEPTH, &[DESIGNS]).ok();
    match kind {
        // W2-Q15.3: the only immediate result is an unchecked recheck.
        "diff_submit" if v.is_object() => {
            check("diff", v)?;
            v.get("semantic")?.as_bool()?.then_some(())
        }
        "diff_submit" | "submit" => {
            let bytes = unhex(v.as_str()?)?;
            let mut input = &bytes[..];
            let frame = codec()?.receive(&mut input).ok()??;
            (input.is_empty() && matches!(frame.body, Message::Proposal(_))).then_some(())
        }
        "answer" => {
            if v.as_object()?.len() != 3 {
                return None;
            }
            let answer = ProposalAnswer {
                test_form: Some(<[u8; 32]>::read(v.get("form")?)?.into()),
                test_root: Option::<[u8; 32]>::read(v.get("root")?)?.map(Into::into),
                note: match v.get("note")? {
                    Value::Null => None,
                    text => Some(String::read(text)?),
                },
            };
            if answer.note.as_deref() == Some("") {
                return None;
            }
            codec()?
                .encode(Frame {
                    request: RequestId::from_raw(1),
                    body: Message::ProposalAnswer(answer),
                })
                .ok()?;
            Some(())
        }
        "diff" => {
            if v.as_object()?.len() != 3 {
                return None;
            }
            v.get("semantic")?.as_bool()?;
            v.get("editorial")?.as_bool()?;
            v.get("floors")?.as_array()?.is_empty().then_some(())
        }
        "annotations" => {
            let mut previous = None;
            for row in v.as_array()? {
                let [region, definition, result, name, comment, layout] =
                    row.as_array()?.as_slice()
                else {
                    return None;
                };
                let position = (
                    u32::read(region)?,
                    u32::read(definition)?,
                    u32::read(result)?,
                );
                if position.2 != 0 || previous.is_some_and(|p| p >= position) {
                    return None;
                }
                previous = Some(position);
                for field in [name, comment, layout] {
                    String::read(field)?;
                }
            }
            Some(())
        }
        "library" => (v == &library_reply()).then_some(()),
        "source" => v.as_str().map(|_| ()),
        "unit" => v.as_null(),
        "u32" => u32::read(v).map(|_| ()),
        "describe" => (v == schema()).then_some(()),
        _ => None,
    }
}

fn difference(old: &Builder, current: &Builder) -> Value {
    let delta = old.diff(current);
    json!({"semantic":delta.semantic, "editorial":delta.editorial, "floors":[]})
}

fn request(
    b: &mut Builder,
    baseline: &mut Option<Builder>,
    line: &str,
    used: &mut usize,
) -> Result<Value, String> {
    let fields: Vec<Value> = serde_json::from_str(line).map_err(|_| "expected one JSON array")?;
    let name = fields
        .first()
        .and_then(Value::as_str)
        .ok_or("missing call")?;
    let value = execute(b, baseline, line, used, &fields)?;
    let kind = if name == "describe" {
        "describe"
    } else {
        schema()[name].as_str().ok_or("unknown call")?
    };
    check(kind, &value).ok_or("invalid helper result")?;
    Ok(value)
}

fn execute(
    b: &mut Builder,
    baseline: &mut Option<Builder>,
    line: &str,
    used: &mut usize,
    fields: &[Value],
) -> Result<Value, String> {
    let language = |s: &str| match s {
        "rust" => Ok(Lang::Rust),
        "python" => Ok(Lang::Python),
        _ => Err("Unsupported"),
    };
    match fields {
        [Value::String(s), Value::String(lang)] if s == "source" => {
            Ok(Value::String(regenerate(b, language(lang)?)?.text))
        }
        [Value::String(s), Value::String(lang), Value::String(text)]
            if matches!(s.as_str(), "reopen" | "diff" | "diff_submit") =>
        {
            let mut other = SourceArtifact {
                language: language(lang)?,
                text: text.clone(),
            }
            .reopen()?;
            *baseline = None;
            match s.as_str() {
                "diff" => Ok(difference(&other, b)),
                // W2-Q15.3, architecture 1703 and 1711. A reopened draft
                // without a root can be compared but cannot be submitted.
                "diff_submit" if other.inspect().root.is_none() => Ok(difference(&other, b)),
                "diff_submit" => {
                    // The baseline has its own request. Checking it must not
                    // consume a pending answer for the current draft.
                    let mut bytes = vec![];
                    other.submit(&mut bytes)?;
                    *baseline = Some(other);
                    Ok(Value::String(hex(&bytes)))
                }
                _ => {
                    *b = other;
                    *used = text.len();
                    Ok(Value::Null)
                }
            }
        }
        [Value::String(s), Value::String(data)] if s == "diff_answer" => {
            let mut other = baseline.take().ok_or("no comparison pending")?;
            other.answer(&unhex(data).ok_or("invalid frame")?)?;
            Ok(difference(&other, b))
        }
        [Value::String(s)] if s == "annotations" => {
            let mut rows = Vec::new();
            let mut remaining = MAX_BYTES;
            for ((region, definition, result), label) in b.annotations() {
                let row = json!([
                    u32::write(region),
                    u32::write(definition),
                    u32::write(result),
                    label.name,
                    label.comment,
                    label.layout
                ]);
                remaining = remaining
                    .checked_sub(row.to_string().len())
                    .ok_or("oversized response")?;
                rows.push(row);
            }
            Ok(Value::Array(rows))
        }
        [Value::String(s)] if s == "library" => Ok(library_reply()),
        [Value::String(s)] if s == "describe" => Ok(schema().clone()),
        [Value::String(s)] if s == "withdraw" => {
            b.withdraw();
            Ok(Value::Null)
        }
        [Value::String(s)] if s == "submit" => {
            let mut bytes = vec![];
            b.submit(&mut bytes)?;
            Ok(Value::String(hex(&bytes)))
        }
        [Value::String(s), Value::String(data)] if s == "answer" => {
            let a = b.answer(&unhex(data).ok_or("invalid frame")?)?;
            Ok(
                json!({"form":hex(a.test_form()),"root":a.test_root.as_deref().map(hex),"note":a.note}),
            )
        }
        _ => {
            let n = *used + line.len();
            if n > MAX_BYTES {
                return Err("ProposalTooLarge".into());
            }
            let result = b.apply_json(line)?;
            *used = n;
            Ok(result)
        }
    }
}
fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--check-reply") {
        let kind = args.next().unwrap_or_default();
        let mut data = Vec::new();
        input
            .by_ref()
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut data)?;
        if data.len() <= MAX_BYTES
            && let Ok(reply) = serde_json::from_slice::<Value>(&data)
            && let Some(value) = reply.get("ok")
            && check(&kind, value).is_some()
        {
            writeln!(output, "ok")?;
        }
        return Ok(());
    }
    let mut b = Builder::default();
    let mut baseline = None;
    let mut used = 0;
    loop {
        let mut data = Vec::new();
        if input
            .by_ref()
            .take(MAX_BYTES as u64 + 1)
            .read_until(b'\n', &mut data)?
            == 0
        {
            return Ok(());
        }
        if data.len() > MAX_BYTES || !data.ends_with(b"\n") {
            writeln!(output, "{}", json!({"error":"invalid or oversized line"}))?;
            return Ok(());
        }
        let request = std::str::from_utf8(&data)
            .map_err(|_| String::from("invalid UTF-8"))
            .and_then(|line| request(&mut b, &mut baseline, line, &mut used));
        let reply = match request {
            Ok(value) => json!({"ok":value}),
            Err(reason) => json!({"error":reason}),
        };
        let text = reply.to_string();
        if text.len() >= MAX_BYTES {
            writeln!(output, "{}", json!({"error":"oversized response"}))?;
            return Ok(());
        }
        writeln!(output, "{text}")?;
        output.flush()?;
    }
}
