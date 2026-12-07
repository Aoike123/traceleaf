use std::io;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt};

/// Default byte limit for a single NDJSON/CLI/SSE line (4 MiB).
pub const DEFAULT_MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Reads a single `\n`-terminated line up to `max_bytes`, returning `Ok(None)` at EOF.
///
/// Fails with [`io::ErrorKind::InvalidData`] if the line exceeds `max_bytes` so unbounded
/// output without newlines cannot exhaust memory.
///
/// # Errors
///
/// Returns [`io::ErrorKind::InvalidData`] if the line exceeds `max_bytes` or is not valid UTF-8,
/// or propagates underlying I/O errors from `reader`.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            let line = String::from_utf8(buf)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(Some(line));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() + take > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("line exceeded maximum length of {max_bytes} bytes"),
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            if buf.ends_with(b"\n") {
                buf.pop();
                if buf.ends_with(b"\r") {
                    buf.pop();
                }
            }
            let line = String::from_utf8(buf)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            return Ok(Some(line));
        }
        if buf.len() + available.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("line exceeded maximum length of {max_bytes} bytes"),
            ));
        }
        let len = available.len();
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

/// Drains an async reader up to `max_bytes`, returning `(bytes, truncated)`.
///
/// # Errors
///
/// Propagates underlying I/O errors from `reader`.
pub async fn read_bounded_to_end<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<(Vec<u8>, bool)> {
    const CHUNK_SIZE: usize = 8192;
    let mut out = Vec::new();
    let mut buf = [0u8; CHUNK_SIZE];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining > 0 {
            let take = remaining.min(n);
            out.extend_from_slice(&buf[..take]);
            if take < n {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((out, truncated))
}
