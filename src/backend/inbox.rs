//! Local email drop-folder scanner (`./inbox/`).
//!
//! Drop `.eml`, `.txt`, or `.html` booking confirmations exported from Gmail,
//! live.com, or Apple Mail into `./inbox/` and trigger a scan from the Admin UI
//! (or `POST /api/inbox/scan`). Processed files are moved to `./inbox/processed/`
//! so they are never re-parsed twice.

use std::path::{Path, PathBuf};

/// Supported confirmation file extensions in `./inbox/`.
fn is_supported_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "eml" | "txt" | "html" | "htm" | "md"
    )
}

/// List pending confirmation files sitting in `inbox_dir` (non-recursive).
pub fn list_pending_files(inbox_dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    if !inbox_dir.exists() {
        std::fs::create_dir_all(inbox_dir)?;
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in std::fs::read_dir(inbox_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && is_supported_file(&path) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Read a confirmation file and produce clean plain text suitable for Gemini
/// extraction (strips noisy HTML tags if `.html` or MIME HTML).
pub fn read_confirmation_text(path: &Path) -> anyhow::Result<String> {
    let raw = std::fs::read_to_string(path)?;
    Ok(strip_html_noise(&raw))
}

/// Move a processed confirmation file into `<inbox_dir>/processed/`.
pub fn archive_processed_file(path: &Path) -> anyhow::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("file has no parent directory"))?;
    let processed_dir = parent.join("processed");
    std::fs::create_dir_all(&processed_dir)?;
    let file_name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("file has no filename"))?;
    let dest = processed_dir.join(file_name);
    std::fs::rename(path, &dest)?;
    Ok(dest)
}

/// Lightweight HTML tag stripper so exported HTML emails stay concise and
/// token-efficient for Gemini without adding heavy HTML parser dependencies.
#[must_use]
pub fn strip_html_noise(input: &str) -> String {
    if !input.contains('<') || !input.contains('>') {
        return input.trim().to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    let mut last_was_space = false;

    for ch in input.chars() {
        match ch {
            '<' => {
                in_tag = true;
                if !last_was_space {
                    out.push(' ');
                    last_was_space = true;
                }
            }
            '>' => in_tag = false,
            _ if in_tag => {}
            '\r' | '\n' => {
                out.push('\n');
                last_was_space = true;
            }
            c if c.is_whitespace() => {
                if !last_was_space {
                    out.push(' ');
                    last_was_space = true;
                }
            }
            c => {
                out.push(c);
                last_was_space = false;
            }
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn strips_html_tags_preserving_booking_text() {
        let html = "<html><body><h1>Flight Confirmed</h1><p>PNR: <b>ABC123</b></p></body></html>";
        let clean = strip_html_noise(html);
        assert!(clean.contains("Flight Confirmed"));
        assert!(clean.contains("ABC123"));
        assert!(!clean.contains("<h1>"));
    }

    #[test]
    fn preserves_plain_text_emails_verbatim() {
        let plain = "Subject: Hotel Confirmation\nCheck-in: Oct 1 at 3pm\nRef: HTL99";
        assert_eq!(strip_html_noise(plain), plain);
    }
}
