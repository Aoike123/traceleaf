//! Stream credentials through a bounded lookahead window that survives UTF-8 and transport chunk boundaries.

use zeroize::{Zeroize, Zeroizing};

const JSON_KEYS: [&str; 3] = [r#""access_token""#, r#""refresh_token""#, r#""id_token""#];
const MASK: &str = "****";
const SK_PREFIX_LEN: usize = 3 + 12;

#[derive(Default)]
enum Pattern {
    #[default]
    Text,
    Marker(usize, AfterMarker),
    Colon,
    Quote,
    JsonValue {
        escaped: bool,
    },
    BearerSpace,
    BearerValue,
    SkValue,
}

#[derive(Clone, Copy)]
enum AfterMarker {
    Json,
    Bearer,
}

fn sk_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn bearer_byte(b: u8) -> bool {
    sk_byte(b) || matches!(b, b'.' | b'~' | b'+' | b'/' | b'=')
}

fn json_space(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\r' | b'\t')
}

impl Pattern {
    // Called once per character with enough lookahead to recognize a complete marker.
    fn hidden(&mut self, text: &str) -> bool {
        let b = text.as_bytes()[0];
        loop {
            match self {
                Self::Text => {
                    if text.starts_with("sk-")
                        && text
                            .as_bytes()
                            .get(3..SK_PREFIX_LEN)
                            .is_some_and(|part| part.iter().copied().all(sk_byte))
                    {
                        *self = Self::SkValue;
                    } else if text
                        .as_bytes()
                        .get(..6)
                        .is_some_and(|s| s.eq_ignore_ascii_case(b"bearer"))
                        && matches!(text.as_bytes().get(6), Some(b' ' | b'\t'))
                    {
                        *self = Self::Marker(6, AfterMarker::Bearer);
                    } else if let Some(key) = JSON_KEYS.iter().find(|key| text.starts_with(**key)) {
                        *self = Self::Marker(key.len(), AfterMarker::Json);
                    } else {
                        return false;
                    }
                }
                Self::Marker(left, after) => {
                    *left -= 1;
                    if *left == 0 {
                        *self = match after {
                            AfterMarker::Json => Self::Colon,
                            AfterMarker::Bearer => Self::BearerSpace,
                        };
                    }
                    return false;
                }
                Self::Colon if b == b':' => {
                    *self = Self::Quote;
                    return false;
                }
                Self::Quote if b == b'"' => {
                    *self = Self::JsonValue { escaped: false };
                    return false;
                }
                Self::Colon | Self::Quote if json_space(b) => return false,
                Self::JsonValue { escaped } => {
                    if !*escaped && b == b'"' {
                        *self = Self::Text;
                        return false;
                    }
                    *escaped = !*escaped && b == b'\\';
                    return true;
                }
                Self::BearerSpace if matches!(b, b' ' | b'\t') => return false,
                Self::BearerSpace if bearer_byte(b) => *self = Self::BearerValue,
                Self::BearerValue if bearer_byte(b) => return true,
                Self::SkValue if sk_byte(b) => return true,
                _ => *self = Self::Text, // The delimiter may start another pattern.
            }
        }
    }
}

/// Streaming redactor for configured literals, API keys, OAuth JSON and bearer tokens.
/// Chunks may end at any UTF-8 character boundary. Call flush at end of stream.
pub struct RedactionDfa {
    secrets: Vec<Zeroizing<String>>,
    lookahead: usize,
    pending_tail: Zeroizing<String>,
    partial_utf8: Zeroizing<Vec<u8>>,
    pattern: Pattern,
    literal_remaining: usize,
    masking: bool,
}

impl std::fmt::Debug for RedactionDfa {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedactionDfa")
            .field("secret_count", &self.secrets.len())
            .field("lookahead", &self.lookahead)
            .field("masking", &self.masking)
            .finish_non_exhaustive()
    }
}

impl Default for RedactionDfa {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl RedactionDfa {
    pub fn new(mut secrets: Vec<Zeroizing<String>>) -> Self {
        secrets.retain(|s| !s.is_empty());
        let lookahead = secrets
            .iter()
            .map(|s| s.len())
            .max()
            .unwrap_or(0)
            .max(SK_PREFIX_LEN);
        Self {
            secrets,
            lookahead,
            pending_tail: Zeroizing::new(String::new()),
            partial_utf8: Zeroizing::new(Vec::new()),
            pattern: Pattern::Text,
            literal_remaining: 0,
            masking: false,
        }
    }

    pub fn push_chunk(&mut self, chunk: &str) -> String {
        if !chunk.is_empty() {
            self.finish_partial_utf8();
        }
        self.pending_tail.push_str(chunk);
        self.drain(false)
    }

    /// Accept raw transport chunks, including splits inside a UTF-8 scalar.
    /// Malformed UTF-8 is represented with the Unicode replacement character.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> String {
        let mut joined;
        let mut bytes = if self.partial_utf8.is_empty() {
            chunk
        } else {
            joined = std::mem::replace(&mut self.partial_utf8, Zeroizing::new(Vec::new()));
            joined.extend_from_slice(chunk);
            joined.as_slice()
        };
        while !bytes.is_empty() {
            match std::str::from_utf8(bytes) {
                Ok(valid) => {
                    self.pending_tail.push_str(valid);
                    break;
                }
                Err(error) => {
                    let (valid, rest) = bytes.split_at(error.valid_up_to());
                    self.pending_tail
                        .push_str(std::str::from_utf8(valid).expect("valid UTF-8 prefix"));
                    if let Some(len) = error.error_len() {
                        self.pending_tail.push(char::REPLACEMENT_CHARACTER);
                        bytes = &rest[len..];
                    } else {
                        self.partial_utf8.extend_from_slice(rest);
                        break;
                    }
                }
            }
        }
        self.drain(false)
    }

    fn finish_partial_utf8(&mut self) {
        if !self.partial_utf8.is_empty() {
            self.pending_tail.push(char::REPLACEMENT_CHARACTER);
            self.partial_utf8.zeroize();
        }
    }

    /// Emit the held suffix and reset both token recognition and overlapping literal matches.
    pub fn flush(&mut self) -> String {
        self.finish_partial_utf8();
        let output = self.drain(true);
        self.pattern = Pattern::Text;
        self.literal_remaining = 0;
        self.masking = false;
        output
    }

    fn drain(&mut self, finished: bool) -> String {
        let mut output = String::new();
        let mut pos = 0;
        for (i, ch) in self.pending_tail.char_indices() {
            let rest = &self.pending_tail[i..];
            if !finished && rest.len() < self.lookahead {
                break;
            }
            // Inspect overlapping matches even inside an already masked range.
            for secret in &self.secrets {
                if rest.starts_with(secret.as_str()) {
                    self.literal_remaining = self.literal_remaining.max(secret.len());
                }
            }
            let hidden = self.pattern.hidden(rest) || self.literal_remaining > 0;
            self.literal_remaining = self.literal_remaining.saturating_sub(ch.len_utf8());
            if !hidden {
                output.push(ch);
            } else if !self.masking {
                output.push_str(MASK);
            }
            self.masking = hidden;
            pos = i + ch.len_utf8();
        }
        if pos != 0 {
            let tail = self.pending_tail[pos..].to_owned();
            self.pending_tail.zeroize();
            *self.pending_tail = tail;
        }
        output
    }
}
