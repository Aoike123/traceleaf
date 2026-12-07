//! RFC 4648 standard alphabet, required padding and canonical zero pad bits.
use base64::{Engine, engine::general_purpose::STANDARD};
use thiserror::Error;

pub fn encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid RFC 4648 base64")]
pub struct DecodeError;

pub fn decode(input: &str) -> Result<Vec<u8>, DecodeError> {
    STANDARD.decode(input).map_err(|_| DecodeError)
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
