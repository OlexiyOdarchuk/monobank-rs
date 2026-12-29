use alloc::vec::Vec;
use serde::de::Error as _;
use serde_json::{Error, Result};

#[derive(Default)]
enum State {
    #[default]
    Start,
    First,
    Next,
    Done,
}

/// Incremental framing of a JSON array. The callback parses each element before
/// the buffer is reused. Discard the splitter on the first error.
pub struct Rows {
    state: State,
    row: Vec<u8>,
    depth: usize,
    quoted: bool,
    escaped: bool,
    limit: usize,
}

impl Rows {
    /// Limit the number of buffered bytes per element.
    #[must_use]
    pub fn new(limit: usize) -> Self {
        Self {
            state: State::Start,
            row: Vec::new(),
            depth: 0,
            quoted: false,
            escaped: false,
            limit,
        }
    }

    /// Pass a piece of the array and a decoder for a complete element.
    ///
    /// # Errors
    /// Invalid framing, a row over the limit or the decoder's error.
    pub fn feed(
        &mut self,
        bytes: &[u8],
        mut decode: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        for &byte in bytes {
            if self.row.is_empty() && matches!(byte, b' ' | b'\r' | b'\n' | b'\t') {
                continue;
            }
            match self.state {
                State::Start if byte == b'[' => {
                    self.state = State::First;
                    continue;
                }
                State::Start | State::Done => {
                    return Err(Error::custom("expected a single JSON array"));
                }
                _ => {}
            }
            if self.quoted {
                if self.escaped {
                    self.escaped = false;
                } else if byte == b'\\' {
                    self.escaped = true;
                } else if byte == b'"' {
                    self.quoted = false;
                }
            } else {
                match byte {
                    b',' | b']' if self.depth == 0 => {
                        if !self.row.is_empty() {
                            decode(&self.row)?;
                            self.row.clear();
                        } else if byte == b',' || matches!(self.state, State::Next) {
                            return Err(Error::custom("missing array element"));
                        }
                        self.state = if byte == b',' {
                            State::Next
                        } else {
                            State::Done
                        };
                        continue;
                    }
                    b'"' => self.quoted = true,
                    b'[' | b'{' => self.depth += 1,
                    b']' | b'}' => {
                        self.depth = self
                            .depth
                            .checked_sub(1)
                            .ok_or_else(|| Error::custom("unexpected closing delimiter"))?;
                    }
                    _ => {}
                }
            }
            if self.row.len() >= self.limit {
                return Err(Error::custom("array element too large"));
            }
            self.row.push(byte);
        }
        Ok(())
    }

    /// End the input.
    ///
    /// # Errors
    /// The outer array did not close.
    pub fn finish(self) -> Result<()> {
        if matches!(self.state, State::Done) {
            Ok(())
        } else {
            Err(Error::custom("incomplete array"))
        }
    }
}
