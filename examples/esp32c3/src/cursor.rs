//! Keep the newest second inclusive so late rows at that second survive a reboot.
use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};

const LIMIT: usize = 1024;

#[derive(Debug)]
pub struct InvalidCursor;

#[derive(Clone, Serialize, Deserialize)]
pub struct Cursor {
    from: i64,
    ids: Vec<String>,
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    overflow: bool,
}

impl Cursor {
    pub fn new(from: i64) -> Self {
        Self {
            from,
            ids: Vec::new(),
            dirty: false,
            overflow: false,
        }
    }

    pub fn from(&self) -> i64 {
        self.from
    }

    pub fn is_new(&self, time: i64, id: &str) -> bool {
        time > self.from || (time == self.from && !self.ids.iter().any(|s| s == id))
    }

    pub fn observe(&mut self, time: i64, id: &str) {
        if !self.is_new(time, id) {
            return;
        }
        if time > self.from {
            self.ids.clear();
            self.overflow = false;
            self.from = time;
        }
        self.dirty = true;
        if self.overflow || self.ids.iter().map(String::len).sum::<usize>() + id.len() > LIMIT {
            self.overflow = true;
        } else {
            self.ids.push(String::from(id));
        }
    }

    pub fn checkpoint(&mut self) -> Result<Option<Vec<u8>>, InvalidCursor> {
        if !self.dirty {
            return Ok(None);
        }
        if self.overflow {
            return Err(InvalidCursor);
        }
        let bytes = serde_json::to_vec(self).map_err(|_| InvalidCursor)?;
        if bytes.len() > LIMIT {
            return Err(InvalidCursor);
        }
        self.dirty = false;
        Ok(Some(bytes))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, InvalidCursor> {
        if bytes.len() > LIMIT {
            return Err(InvalidCursor);
        }
        serde_json::from_slice(bytes).map_err(|_| InvalidCursor)
    }
}

#[cfg(test)]
#[path = "cursor_tests.rs"]
mod tests;
