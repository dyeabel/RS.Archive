use base64::Engine;
use std::path::Path;

use crate::model::PreviewContent;

pub const MAX_TEXT_PREVIEW_BYTES: usize = 512 * 1024;
pub const MAX_IMAGE_PREVIEW_BYTES: usize = 10 * 1024 * 1024;

/// Build a bounded, safe preview payload from raw extracted entry bytes.
pub fn build_preview(entry_path: &str, bytes: &[u8], total_size: u64) -> PreviewContent {
    let ext = Path::new(entry_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if let Some(mime) = image_mime(&ext) {
        if bytes.len() <= MAX_IMAGE_PREVIEW_BYTES && total_size <= MAX_IMAGE_PREVIEW_BYTES as u64 {
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            return PreviewContent::Image {
                mime: mime.to_owned(),
                base64_data: encoded,
                size: total_size,
            };
        }
    }

    let check_len = bytes.len().min(8192);
    let looks_binary = bytes[..check_len].contains(&0);

    if !looks_binary {
        let cap = bytes.len().min(MAX_TEXT_PREVIEW_BYTES);
        let slice = &bytes[..cap];
        if let Ok(text) = std::str::from_utf8(slice) {
            return PreviewContent::Text {
                text: text.to_owned(),
                language: language_for_ext(entry_path, &ext).to_owned(),
                truncated: total_size as usize > cap || bytes.len() > cap,
                total_size,
            };
        }
        // Fallback lossy preview if predominantly printable text
        let non_text = slice
            .iter()
            .filter(|&&b| b < 0x09 || (b > 0x0D && b < 0x20 && b != 0x1B))
            .count();
        if non_text * 20 <= slice.len().max(1) {
            return PreviewContent::Text {
                text: String::from_utf8_lossy(slice).into_owned(),
                language: language_for_ext(entry_path, &ext).to_owned(),
                truncated: total_size as usize > cap || bytes.len() > cap,
                total_size,
            };
        }
    }

    let hex_len = bytes.len().min(256);
    let hex_head = format_hex_dump(&bytes[..hex_len]);
    PreviewContent::Binary {
        size: total_size,
        hex_head,
        message: if total_size > MAX_IMAGE_PREVIEW_BYTES as u64 && image_mime(&ext).is_some() {
            "Image exceeds 10 MB inline preview cap. Extract file to open externally.".to_owned()
        } else {
            "Binary content preview (first 256 bytes shown).".to_owned()
        },
    }
}

pub fn max_preview_bytes_for_entry(entry_path: &str) -> usize {
    let ext = Path::new(entry_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if image_mime(&ext).is_some() {
        MAX_IMAGE_PREVIEW_BYTES
    } else {
        MAX_TEXT_PREVIEW_BYTES
    }
}

fn image_mime(ext: &str) -> Option<&'static str> {
    match ext {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        "svg" => Some("image/svg+xml"),
        "avif" => Some("image/avif"),
        _ => None,
    }
}

fn language_for_ext(entry_path: &str, ext: &str) -> &'static str {
    let file_name = Path::new(entry_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match file_name.as_str() {
        "cargo.toml" | "cargo.lock" => return "toml",
        "dockerfile" => return "dockerfile",
        "makefile" => return "makefile",
        _ => {}
    }

    match ext {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "css" | "scss" => "css",
        "py" => "python",
        "sh" | "bash" | "zsh" => "shell",
        "ps1" | "psm1" => "powershell",
        "c" | "h" | "cpp" | "hpp" | "cc" => "cpp",
        "go" => "go",
        "java" | "kt" => "java",
        "sql" => "sql",
        "xml" | "svg" => "xml",
        "ini" | "conf" | "cfg" | "env" => "ini",
        "log" | "txt" | "csv" => "plaintext",
        _ => "plaintext",
    }
}

fn format_hex_dump(bytes: &[u8]) -> String {
    let mut lines = Vec::new();
    for (row_idx, chunk) in bytes.chunks(16).enumerate() {
        let offset = row_idx * 16;
        let hex_cols: Vec<String> = chunk.iter().map(|b| format!("{b:02X}")).collect();
        let ascii: String = chunk
            .iter()
            .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' })
            .collect();
        lines.push(format!("{offset:08X}  {:<47}  |{ascii}|", hex_cols.join(" ")));
    }
    lines.join("\n")
}
