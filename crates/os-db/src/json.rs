use crate::DbError;
use rusqlite::{Row, types::Type};
use std::fmt;

const MAX_JSON_DEPTH: usize = 128;

#[derive(Debug)]
struct JsonParseError(String);

impl fmt::Display for JsonParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JsonParseError {}

/// Validate a required JSON text payload, surfacing malformed JSON as [`DbError::InvalidData`].
///
/// # Errors
/// Returns [`DbError::InvalidData`] if `raw` is empty, exceeds nesting limits, or is not valid RFC 8259 JSON.
pub fn validate_json(raw: &str, field: &str) -> Result<(), DbError> {
    parse_json_slice(raw.as_bytes())
        .map_err(|reason| DbError::InvalidData(format!("invalid json in `{field}`: {reason}")))
}

/// Validate an optional JSON text payload, surfacing malformed JSON as [`DbError::InvalidData`].
///
/// # Errors
/// Returns [`DbError::InvalidData`] if `Some(raw)` is not valid RFC 8259 JSON.
pub fn validate_optional_json(raw: Option<&str>, field: &str) -> Result<(), DbError> {
    if let Some(text) = raw {
        validate_json(text, field)?;
    }
    Ok(())
}

/// Read and validate a required JSON text column from a SQLite row without swallowing errors.
///
/// # Errors
/// Returns [`rusqlite::Error`] if the column is missing, has a non-text type, or contains invalid JSON.
pub fn row_valid_json(row: &Row<'_>, column: &str) -> rusqlite::Result<String> {
    let raw: String = row.get(column)?;
    parse_row_json(raw, row, column)
}

/// Read and validate an optional JSON text column from a SQLite row without swallowing errors.
///
/// # Errors
/// Returns [`rusqlite::Error`] if the column has a non-text type or contains invalid JSON.
pub fn row_optional_valid_json(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<String>> {
    let raw: Option<String> = row.get(column)?;
    raw.map(|text| parse_row_json(text, row, column))
        .transpose()
}

fn parse_row_json(raw: String, row: &Row<'_>, column: &str) -> rusqlite::Result<String> {
    if let Err(reason) = parse_json_slice(raw.as_bytes()) {
        let index = row.as_ref().column_index(column).unwrap_or(0);
        return Err(rusqlite::Error::FromSqlConversionFailure(
            index,
            Type::Text,
            Box::new(JsonParseError(reason)),
        ));
    }
    Ok(raw)
}

struct Scanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), String> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            Some(other) => Err(format!(
                "expected '{}' at byte {}, found '{}'",
                expected as char, self.pos, other as char
            )),
            None => Err(format!(
                "expected '{}' at byte {}, found EOF",
                expected as char, self.pos
            )),
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_JSON_DEPTH {
            return Err(format!("nesting exceeds {MAX_JSON_DEPTH} levels"));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => self.parse_string(),
            Some(b't') => self.expect_literal(b"true"),
            Some(b'f') => self.expect_literal(b"false"),
            Some(b'n') => self.expect_literal(b"null"),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(format!(
                "unexpected byte '{}' at byte {}",
                other as char, self.pos
            )),
            None => Err("unexpected EOF".into()),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!("invalid literal at byte {}", self.pos))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<(), String> {
        self.expect_byte(b'{')?;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.skip_ws();
            self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            self.parse_value(depth)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<(), String> {
        self.expect_byte(b'[')?;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.parse_value(depth)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<(), String> {
        self.expect_byte(b'"')?;
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(()),
                b'\\' => match self.peek() {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {
                        self.pos += 1;
                    }
                    Some(b'u') => {
                        self.pos += 1;
                        for _ in 0..4 {
                            match self.peek() {
                                Some(h) if h.is_ascii_hexdigit() => self.pos += 1,
                                _ => {
                                    return Err(format!(
                                        "invalid unicode escape at byte {}",
                                        self.pos
                                    ));
                                }
                            }
                        }
                    }
                    _ => return Err(format!("invalid escape sequence at byte {}", self.pos)),
                },
                0x00..=0x1F => {
                    return Err(format!("unescaped control byte at byte {}", self.pos - 1));
                }
                _ => {}
            }
        }
        Err("unterminated string".into())
    }

    fn parse_number(&mut self) -> Result<(), String> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("invalid number at byte {}", self.pos)),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("expected fraction digit at byte {}", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("expected exponent digit at byte {}", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Ok(())
    }
}

fn parse_json_slice(bytes: &[u8]) -> Result<(), String> {
    let mut scanner = Scanner::new(bytes);
    scanner.parse_value(0)?;
    scanner.skip_ws();
    if scanner.pos != bytes.len() {
        return Err(format!("trailing bytes at byte {}", scanner.pos));
    }
    Ok(())
}
