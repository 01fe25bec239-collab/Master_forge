#![forbid(unsafe_code)]
//! Bounded line adapter for a single draft. Never launches a service.
use mf_client::builder::{Builder, CALLS, hex, unhex};
use mf_wire::MAX_BYTES;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

fn request(b: &mut Builder, line: &str, used: &mut usize) -> Result<Value, String> {
    let fields: Vec<Value> = serde_json::from_str(line).map_err(|_| "expected one JSON array")?;
    match fields.as_slice() {
        [Value::String(s)] if s == "describe" => Ok(json!(CALLS)),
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
        let mut line = String::new();
        if input
            .by_ref()
            .take(MAX_BYTES as u64 + 1)
            .read_line(&mut line)?
            == 0
        {
            return Ok(());
        }
        if line.len() > MAX_BYTES || !line.ends_with('\n') {
            writeln!(output, "{}", json!({"error":"invalid or oversized line"}))?;
            return Ok(());
        }
        let reply = match request(&mut b, &line, &mut used) {
            Ok(value) => json!({"ok":value}),
            Err(reason) => json!({"error":reason}),
        };
        writeln!(output, "{reply}")?;
        output.flush()?;
    }
}
