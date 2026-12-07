//! Read attachment bytes through the workspace path guard before encoding them.

use crate::{CanonicalMessage, RuntimeError, TurnInput, error, wire::ImageInput};
use os_core::path_guard::open_workspace_file;
use std::path::Path;

pub(super) async fn user_message(
    root: &Path,
    prepared: &Path,
    input: TurnInput,
) -> Result<CanonicalMessage, RuntimeError> {
    let mut images = vec![];
    for path in input.image_paths {
        let file = open_workspace_file(root, &path)
            .or_else(|e| {
                if prepared != root && Path::new(&path).is_absolute() {
                    open_workspace_file(prepared, &path)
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
            base64: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes),
        });
    }
    Ok(CanonicalMessage::User {
        text: input.text,
        images,
    })
}
