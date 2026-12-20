//! Records between two local programs: the length as u32 little-endian, then
//! exactly that many bytes of one record. The length is checked before memory
//! is reserved, and memory grows only with the bytes that really arrive.
use crate::{Codec, Frame, Reason};
use std::io::{self, Read, Write};

#[derive(Debug)]
pub enum StreamError {
    Io(io::Error),
    /// The other side ended inside a record.
    Cut,
    /// The declared length is over the limit. Where the next record starts is
    /// unknown, so end this stream.
    TooLong,
    /// One whole record was read and refused. The stream can go on.
    Refused(Reason),
}
impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Cut => f.write_str("the stream ended inside a record, start the program again"),
            Self::TooLong => f.write_str("the record is longer than agreed, end this stream"),
            Self::Refused(why) => why.fmt(f),
        }
    }
}
impl std::error::Error for StreamError {}
impl From<io::Error> for StreamError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl Codec {
    /// The next record, or `None` if the other side ended between two records.
    pub fn receive(&self, input: &mut impl Read) -> Result<Option<Frame>, StreamError> {
        let mut bytes = vec![];
        match input.by_ref().take(4).read_to_end(&mut bytes)? {
            0 => return Ok(None),
            4 => {}
            _ => return Err(StreamError::Cut),
        }
        let len = u32::from_le_bytes(bytes[..].try_into().expect("four bytes")) as usize;
        self.check_length(len).map_err(|_| StreamError::TooLong)?;
        bytes.clear();
        if input.by_ref().take(len as u64).read_to_end(&mut bytes)? != len {
            return Err(StreamError::Cut);
        }
        self.decode(&bytes).map(Some).map_err(StreamError::Refused)
    }
    /// Writes one record and flushes it.
    pub fn send(&self, output: &mut impl Write, frame: Frame) -> Result<(), StreamError> {
        let record = self.encode(frame).map_err(StreamError::Refused)?;
        output.write_all(&(record.len() as u32).to_le_bytes())?;
        output.write_all(&record)?;
        Ok(output.flush()?)
    }
}
