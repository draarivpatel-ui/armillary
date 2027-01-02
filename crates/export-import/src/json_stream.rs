use crate::scan::ExportError;
use std::io::Read;

pub const MAX_OBJECT_BYTES: usize = 128 * 1024 * 1024;

pub enum JsonObject {
    Value(Vec<u8>),
    TooLarge,
}

/// Direct objects of the top-level conversations array, or of the array under a top-level
/// `conversations` key. Objects are yielded one at a time; the rest of the document is never kept.
pub struct JsonObjects<R> {
    inner: R,
    buf: [u8; 16 * 1024],
    at: usize,
    len: usize,
    eof: bool,
    done: bool,
    stack: Vec<u8>,
    target_depth: Option<usize>,
    want_conversations: bool,
    in_string: bool,
    escaped: bool,
    key: Vec<u8>,
    collecting_key: bool,
    last_key: Option<String>,
    capture: Option<Capture>,
}

struct Capture {
    bytes: Vec<u8>,
    depth: usize,
    too_large: bool,
}

impl<R: Read> JsonObjects<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buf: [0; 16 * 1024],
            at: 0,
            len: 0,
            eof: false,
            done: false,
            stack: Vec::new(),
            target_depth: None,
            want_conversations: false,
            in_string: false,
            escaped: false,
            key: Vec::new(),
            collecting_key: false,
            last_key: None,
            capture: None,
        }
    }

    fn byte(&mut self) -> Result<Option<u8>, ExportError> {
        if self.at == self.len {
            if self.eof {
                return Ok(None);
            }
            self.at = 0;
            self.len = self.inner.read(&mut self.buf).map_err(ExportError::io)?;
            self.at = 0;
            if self.len == 0 {
                self.eof = true;
                return Ok(None);
            }
        }
        let b = self.buf[self.at];
        self.at += 1;
        Ok(Some(b))
    }

    fn feed_string_state(&mut self, b: u8) {
        if self.in_string {
            if self.escaped {
                self.escaped = false;
            } else if b == b'\\' {
                self.escaped = true;
            } else if b == b'"' {
                self.in_string = false;
                if self.collecting_key {
                    self.last_key = String::from_utf8(self.key.clone()).ok();
                }
                self.collecting_key = false;
            } else if self.collecting_key && self.key.len() < 256 {
                self.key.push(b);
            }
        } else if b == b'"' {
            self.in_string = true;
            self.escaped = false;
            self.key.clear();
            self.collecting_key = self.target_depth.is_none()
                && self.capture.is_none()
                && self.stack.len() == 1
                && self.stack[0] == b'{';
        }
    }

    fn step(&mut self, b: u8) -> Option<JsonObject> {
        let was_string = self.in_string;
        self.feed_string_state(b);
        if was_string || self.in_string {
            if let Some(capture) = &mut self.capture {
                if !capture.too_large {
                    if capture.bytes.len() >= MAX_OBJECT_BYTES {
                        capture.too_large = true;
                        capture.bytes.clear();
                    } else {
                        capture.bytes.push(b);
                    }
                }
            }
            return None;
        }

        if let Some(capture) = &mut self.capture {
            if !capture.too_large {
                if capture.bytes.len() >= MAX_OBJECT_BYTES {
                    capture.too_large = true;
                    capture.bytes.clear();
                } else {
                    capture.bytes.push(b);
                }
            }
            match b {
                b'{' | b'[' => capture.depth += 1,
                b'}' | b']' => {
                    capture.depth = capture.depth.saturating_sub(1);
                    if capture.depth == 0 {
                        let done = self.capture.take().expect("capture");
                        return Some(if done.too_large { JsonObject::TooLarge } else { JsonObject::Value(done.bytes) });
                    }
                }
                _ => {}
            }
            return None;
        }

        match b {
            b':' => {
                if self.stack.len() == 1 && self.stack[0] == b'{' {
                    self.want_conversations = self.last_key.as_deref() == Some("conversations");
                }
            }
            b'{' | b'[' => {
                let starts_target_array = b == b'[' && self.target_depth.is_none()
                    && (self.stack.is_empty() || (self.stack.len() == 1 && self.stack[0] == b'{' && self.want_conversations));
                if starts_target_array {
                    self.stack.push(b);
                    self.target_depth = Some(self.stack.len());
                    self.want_conversations = false;
                    return None;
                }
                self.want_conversations = false;
                if b == b'{' && self.target_depth.is_some_and(|depth| self.stack.len() == depth) {
                    self.capture = Some(Capture { bytes: vec![b], depth: 1, too_large: false });
                } else {
                    self.stack.push(b);
                }
            }
            b'}' | b']' => {
                if (b == b']' && self.stack.last() == Some(&b'[')) || (b == b'}' && self.stack.last() == Some(&b'{')) {
                    let closed = self.stack.pop();
                    if b == b']' && closed == Some(b'[') && self.target_depth == Some(self.stack.len() + 1) {
                        self.done = true;
                    }
                }
            }
            _ => {
                if !b.is_ascii_whitespace() {
                    self.want_conversations = false;
                }
            }
        }
        None
    }
}

impl<R: Read> Iterator for JsonObjects<R> {
    type Item = Result<JsonObject, ExportError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        loop {
            let b = match self.byte() {
                Ok(Some(b)) => b,
                Ok(None) => return None,
                Err(e) => return Some(Err(e)),
            };
            if let Some(object) = self.step(b) {
                return Some(Ok(object));
            }
        }
    }
}
