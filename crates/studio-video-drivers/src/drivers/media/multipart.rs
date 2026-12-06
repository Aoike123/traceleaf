//! Encode validated multipart parts with a boundary absent from the payload.

use crate::{
    DriverError,
    http::{Auth, HttpClient, Phase},
};
use reqwest::Method;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};

// The locked reqwest build omits its multipart feature. Names, filenames and MIME
// are checked before constructing the MIME headers. Delimiters cannot collide with data.
#[derive(Default)]
pub(in crate::drivers) struct Multipart {
    parts: Vec<(String, Vec<u8>)>,
}
impl Multipart {
    pub fn text(&mut self, name: &str, value: &str) -> Result<(), DriverError> {
        self.part(name, None, value.as_bytes().to_vec())
    }
    pub fn file(
        &mut self,
        name: &str,
        filename: &str,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<(), DriverError> {
        self.part(name, Some((filename, mime)), bytes)
    }
    fn part(
        &mut self,
        name: &str,
        file: Option<(&str, &str)>,
        bytes: Vec<u8>,
    ) -> Result<(), DriverError> {
        let safe = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.[]".contains(&b))
        };
        if !safe(name) {
            return Err(DriverError::permanent("invalid multipart field"));
        }
        let mut header = format!("Content-Disposition: form-data; name=\"{name}\"");
        if let Some((filename, mime)) = file {
            if !safe(filename)
                || !mime
                    .split_once('/')
                    .is_some_and(|(a, b)| safe(a) && b.split('+').all(safe))
            {
                return Err(DriverError::permanent("invalid multipart file metadata"));
            }
            header.push_str(&format!(
                "; filename=\"{filename}\"\r\nContent-Type: {mime}"
            ));
        }
        self.parts.push((header, bytes));
        Ok(())
    }
    fn boundary(&self, sequence: &AtomicU64) -> String {
        const PREFIX: &str = "meridian-form-";
        let next = || format!("{PREFIX}{:016x}", sequence.fetch_add(1, Ordering::Relaxed));
        let first = next();
        if self
            .parts
            .iter()
            .all(|(_, bytes)| !bytes.windows(first.len()).any(|w| w == first.as_bytes()))
        {
            return first;
        }
        // Index possible delimiters only on collision. Even a file containing
        // consecutive candidate IDs requires at most two passes over its bytes.
        let occupied: std::collections::HashSet<_> = self
            .parts
            .iter()
            .flat_map(|(_, bytes)| bytes.windows(first.len()))
            .filter(|w| w.starts_with(PREFIX.as_bytes()))
            .collect();
        loop {
            let candidate = next();
            if !occupied.contains(candidate.as_bytes()) {
                return candidate;
            }
        }
    }

    pub async fn post(self, http: &HttpClient, path: &str) -> Result<Value, DriverError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let boundary = self.boundary(&NEXT);
        let opening = format!("--{boundary}\r\n");
        let closing = format!("--{boundary}--\r\n");
        let length = closing.len()
            + self
                .parts
                .iter()
                .map(|(header, bytes)| {
                    opening.len() + header.len() + b"\r\n\r\n".len() + bytes.len() + b"\r\n".len()
                })
                .sum::<usize>();
        let mut body = Vec::with_capacity(length);
        for (header, data) in self.parts {
            body.extend_from_slice(opening.as_bytes());
            body.extend_from_slice(header.as_bytes());
            body.extend_from_slice(b"\r\n\r\n");
            body.extend_from_slice(&data);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(closing.as_bytes());
        let request = http
            .request(Method::POST, http.endpoint(path), Auth::Bearer)?
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body);
        http.json(request, Phase::Submit).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_skips_collisions_across_parts() {
        let mut form = Multipart::default();
        form.text("one", "meridian-form-0000000000000001").unwrap();
        form.text(
            "two",
            "meridian-form-0000000000000000 meridian-form-0000000000000002",
        )
        .unwrap();
        assert_eq!(
            form.boundary(&AtomicU64::new(0)),
            "meridian-form-0000000000000003"
        );
    }
}
