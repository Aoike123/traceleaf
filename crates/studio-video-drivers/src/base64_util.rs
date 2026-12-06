//! RFC 4648 standard alphabet, required padding and canonical zero pad bits.
use thiserror::Error;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let [a, b, c] = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        for (i, index) in [
            a >> 2,
            (a << 4 | b >> 4) & 63,
            (b << 2 | c >> 6) & 63,
            c & 63,
        ]
        .into_iter()
        .enumerate()
        {
            out.push(if i > chunk.len() {
                '='
            } else {
                ALPHABET[index as usize] as char
            });
        }
    }
    out
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid RFC 4648 base64")]
pub struct DecodeError;

fn sextet(c: u8) -> Result<u8, DecodeError> {
    match c {
        b'A'..=b'Z' => Ok(c - b'A'),
        b'a'..=b'z' => Ok(c - b'a' + 26),
        b'0'..=b'9' => Ok(c - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(DecodeError),
    }
}

pub fn decode(input: &str) -> Result<Vec<u8>, DecodeError> {
    let (quanta, remainder) = input.as_bytes().as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(DecodeError);
    }
    let mut bytes = Vec::with_capacity(input.len() / 4 * 3);
    let mut chunks = quanta.iter().peekable();
    while let Some(q) = chunks.next() {
        let (a, b) = (sextet(q[0])?, sextet(q[1])?);
        bytes.push(a << 2 | b >> 4);
        if q[2] == b'=' {
            if q[3] != b'=' || b & 15 != 0 || chunks.peek().is_some() {
                return Err(DecodeError);
            }
        } else {
            let c = sextet(q[2])?;
            bytes.push(b << 4 | c >> 2);
            if q[3] == b'=' {
                if c & 3 != 0 || chunks.peek().is_some() {
                    return Err(DecodeError);
                }
            } else {
                bytes.push(c << 6 | sextet(q[3])?);
            }
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rfc4648_vectors() {
        for (raw, b64) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode(raw.as_bytes()), b64);
            assert_eq!(decode(b64).unwrap(), raw.as_bytes());
        }
    }
    #[test]
    fn binary_round_trip() {
        let bytes: Vec<_> = (0..=255).collect();
        for len in 0..=bytes.len() {
            assert_eq!(decode(&encode(&bytes[..len])).unwrap(), bytes[..len]);
        }
        assert_eq!(encode(&[251, 255, 255]), "+///");
    }
    #[test]
    fn rejects_bad_padding_alphabet_and_trailing_bits() {
        for bad in [
            "=", "Zg", "Zg==Zg==", "Z===", "Zh==", "Zm9=", "Zm=8", "Zm9_", "Z g=", "Ａ", "====",
        ] {
            assert_eq!(decode(bad), Err(DecodeError), "{bad}");
        }
    }
}
