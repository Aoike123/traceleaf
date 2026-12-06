//! Read attachment bytes through the workspace path guard before encoding them.

use crate::{CanonicalMessage, RuntimeError, TurnInput, error, wire::ImageInput};
use std::path::Path;

pub(super) async fn user_message(
    root: &Path,
    prepared: &Path,
    input: TurnInput,
) -> Result<CanonicalMessage, RuntimeError> {
    let mut images = vec![];
    for path in input.image_paths {
        let file = studio_code::path_guard::open_workspace_file(root, &path)
            .or_else(|e| {
                if prepared != root && Path::new(&path).is_absolute() {
                    studio_code::path_guard::open_workspace_file(prepared, &path)
                } else {
                    Err(e)
                }
            })
            .map_err(error)?;
        let mut bytes = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut tokio::fs::File::from_std(file), &mut bytes)
            .await
            .map_err(error)?;
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(&[255, 216, 255]) {
            "image/jpeg"
        } else if bytes.starts_with(b"GIF8") {
            "image/gif"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else {
            return Err(error("unsupported image format"));
        };
        images.push(ImageInput {
            mime: mime.into(),
            base64: base64(&bytes),
        });
    }
    Ok(CanonicalMessage::User {
        text: input.text,
        images,
    })
}
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for b in bytes.chunks(3) {
        let v = (u32::from(b[0]) << 16)
            | (u32::from(*b.get(1).unwrap_or(&0)) << 8)
            | u32::from(*b.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i > b.len() {
                '='
            } else {
                ABC[((v >> shift) & 63) as usize] as char
            });
        }
    }
    out
}
