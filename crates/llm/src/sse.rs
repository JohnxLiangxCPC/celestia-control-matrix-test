//! Incremental SSE framing. A network read may end in the middle of a UTF-8
//! character, a CRLF pair, a data line, or a JSON string.
use serde_json::Value;

#[derive(Debug, PartialEq)]
pub enum Event {
    Chunk(Value),
    Done,
}

#[derive(Debug, PartialEq)]
pub enum Error {
    TooLarge,
    InvalidUtf8,
    InvalidJson,
    Interrupted,
    AfterDone,
}

#[derive(Default)]
pub struct Decoder {
    line: Vec<u8>,
    data: String,
    after_cr: bool,
    done: bool,
}

impl Decoder {
    pub const LIMIT: usize = 256 * 1024;

    /// Emit immediately so a malformed later frame cannot erase a prior event.
    pub fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(Event)) -> Result<(), Error> {
        for &byte in bytes {
            let skip = self.after_cr && byte == b'\n';
            self.after_cr = byte == b'\r';
            if skip {
                continue;
            }
            if byte == b'\r' || byte == b'\n' {
                self.end_line(&mut emit)?;
                self.line.clear();
            } else if self.line.len() + self.data.len() < Self::LIMIT {
                self.line.push(byte);
            } else {
                return Err(Error::TooLarge);
            }
        }
        Ok(())
    }

    fn end_line(&mut self, emit: &mut impl FnMut(Event)) -> Result<(), Error> {
        let line = std::str::from_utf8(&self.line).map_err(|_| Error::InvalidUtf8)?;
        if line.is_empty() {
            if self.data.is_empty() {
                return Ok(());
            }
            if self.done {
                return Err(Error::AfterDone);
            }
            self.data.pop();
            if self.data == "[DONE]" {
                self.done = true;
                emit(Event::Done);
            } else {
                let value = serde_json::from_str(&self.data).map_err(|_| Error::InvalidJson)?;
                emit(Event::Chunk(value));
            }
            self.data.clear();
        } else {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            if field == "data" {
                self.data.push_str(value.strip_prefix(' ').unwrap_or(value));
                self.data.push('\n');
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Result<(), Error> {
        std::str::from_utf8(&self.line).map_err(|_| Error::InvalidUtf8)?;
        if self.done && self.line.is_empty() && self.data.is_empty() {
            Ok(())
        } else {
            Err(Error::Interrupted)
        }
    }
}
