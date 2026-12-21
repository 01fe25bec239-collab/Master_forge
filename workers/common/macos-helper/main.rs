#![forbid(unsafe_code)]
//! Packaged child of a sandboxed parent. Exercise a checked object length
//! through the common loop, with no additional file or network entitlement.
use mf_worker::{Answer, Call, ObjectType, Worker};

#[derive(Default)]
struct LengthWorker(u64);

impl Worker for LengthWorker {
    const ARTIFACT: ObjectType = ObjectType::BLOB;
    fn load(&mut self, bytes: &[u8]) -> Result<Vec<String>, String> {
        self.0 = bytes.len() as u64;
        Ok(Vec::new())
    }

    fn run(&mut self, _: &Call, repeat: u32) -> Result<Answer, String> {
        Ok(Answer {
            blobs: vec![(format!("out.{repeat}"), self.0.to_le_bytes().to_vec())],
            ..Answer::default()
        })
    }

    fn unload(&mut self) {
        self.0 = 0;
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--check") {
        println!("Helper started. Sandbox qualification still required.");
        return;
    }
    if mf_worker::stdio(&mut LengthWorker::default()).is_err() {
        std::process::exit(1);
    }
}
