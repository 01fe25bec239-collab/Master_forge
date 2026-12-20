#![forbid(unsafe_code)]
//! TEST ONLY. Reads design proposals on standard input and answers each one on
//! standard output. See the library for what an answer means.
use mf_wire::{ALL, Codec, Frame, MAX_BYTES, MAX_DEPTH, StreamError};

fn main() -> Result<(), StreamError> {
    let codec = Codec::new(MAX_BYTES, MAX_DEPTH, ALL).map_err(StreamError::Refused)?;
    let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
    while let Some(frame) = codec.receive(&mut input)? {
        let body = proposal_harness::answer(frame.body);
        codec.send(
            &mut output,
            Frame {
                request: frame.request,
                body,
            },
        )?;
    }
    Ok(())
}
