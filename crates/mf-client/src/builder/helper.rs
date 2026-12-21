#![forbid(unsafe_code)]
//! Bounded line adapter for a single draft. Never launches a service.
use mf_client::builder::{Builder, call_results, hex, unhex};
use mf_client::builder::{Lang, SourceArtifact, regenerate};
use mf_wire::MAX_BYTES;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

fn request(b: &mut Builder, line: &str, used: &mut usize) -> Result<Value, String> {
    let fields: Vec<Value> = serde_json::from_str(line).map_err(|_| "expected one JSON array")?;
    let language = |s: &str| match s {
        "rust" => Ok(Lang::Rust),
        "python" => Ok(Lang::Python),
        _ => Err("Unsupported"),
    };
    match fields.as_slice() {
        [Value::String(s), Value::String(lang)] if s == "source" => {
            Ok(Value::String(regenerate(b, language(lang)?)?.text))
        }
        [Value::String(s), Value::String(lang), Value::String(text)]
            if s == "reopen" || s == "diff" =>
        {
            let other = SourceArtifact {
                language: language(lang)?,
                text: text.clone(),
            }
            .reopen()?;
            if s == "diff" {
                let delta = other.diff(b);
                Ok(
                    json!({"semantic":delta.semantic,"editorial":delta.editorial,"floors":delta.floors.into_iter().map(|(ty,a,c)|(ty.0.to_string(),a.map(|n|n.to_string()),c.map(|n|n.to_string()))).collect::<Vec<_>>()}),
                )
            } else {
                *b = other;
                *used = text.len();
                Ok(Value::Null)
            }
        }
        [Value::String(s)] if s=="library"=>Ok(Value::Array(mf_client::builder::library().map(|e|
            json!({"name":e.name,"version":e.version.to_string(),"reference":hex(&e.reference),
              "contract":e.contract,"paper":e.paper,"licence":e.licence,"equivalents":e.equivalents})
        ).collect())),
        [Value::String(s)] if s == "describe" => Ok(call_results()),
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
    let mut b = Builder::default();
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
            .and_then(|line| request(&mut b, line, &mut used));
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
