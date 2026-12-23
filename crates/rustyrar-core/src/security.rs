use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::RustyRarError;

/// Sanitize an untrusted archive entry path and resolve it safely inside `dest_root`.
///
/// Enforces strict Zip-Slip protection:
/// - Rejects NUL bytes, drive prefixes (`C:\`), UNC prefixes (`\\host\share`), root `/`, and `..`.
/// - Normalizes Windows and POSIX separators (`\` -> `/`).
/// - Rejects Windows reserved device names (`CON`, `NUL`, `COM1`, etc.).
/// - Ensures every existing parent directory along the resolved path does not escape
///   `dest_root` via symlinks/junctions.
pub fn sanitize_extract_path(dest_root: &Path, raw_entry_path: &str) -> Result<PathBuf, RustyRarError> {
    let rel = normalize_archive_entry_path(raw_entry_path)?;
    if rel.is_empty() {
        return Err(RustyRarError::UnsafePath {
            entry: raw_entry_path.to_owned(),
            reason: "empty entry path".to_owned(),
        });
    }

    let mut out = dest_root.to_path_buf();
    for segment in rel.split('/') {
        let segment = &*windows_safe_segment(segment);
        if segment.is_empty() {
            return Err(RustyRarError::UnsafePath {
                entry: raw_entry_path.to_owned(),
                reason: "file name consists only of dots and spaces".to_owned(),
            });
        }
        if is_windows_reserved_name(segment) {
            return Err(RustyRarError::UnsafePath {
                entry: raw_entry_path.to_owned(),
                reason: format!("reserved Windows device name '{segment}'"),
            });
        }
        out.push(segment);
    }

    verify_contained_path(dest_root, &out, raw_entry_path)?;
    Ok(out)
}

/// Normalize an archive entry path into clean forward-slash relative segments.
/// Rejects path traversal (`..`), absolute paths, drive letters, and NUL bytes.
pub fn normalize_archive_entry_path(raw: &str) -> Result<String, RustyRarError> {
    if raw.contains('\0') {
        return Err(RustyRarError::UnsafePath {
            entry: raw.to_owned(),
            reason: "contains NUL byte".to_owned(),
        });
    }

    let slash_norm = raw.replace('\\', "/");
    let trimmed = slash_norm.trim_end_matches('/');

    // Reject explicit Windows drive prefixes like "C:" or UNC "//server/share" even on Linux hosts.
    if slash_norm.starts_with('/')
        || slash_norm.starts_with("//")
        || (slash_norm.as_bytes().get(1) == Some(&b':')
            && slash_norm
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic))
    {
        return Err(RustyRarError::UnsafePath {
            entry: raw.to_owned(),
            reason: "absolute or drive-qualified path is forbidden".to_owned(),
        });
    }

    let mut clean_parts: Vec<&str> = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| RustyRarError::UnsafePath {
                    entry: raw.to_owned(),
                    reason: "non-UTF-8 path segment".to_owned(),
                })?;
                if s == ".." {
                    return Err(RustyRarError::UnsafePath {
                        entry: raw.to_owned(),
                        reason: "parent directory traversal ('..') is forbidden".to_owned(),
                    });
                }
                if !s.is_empty() && s != "." {
                    clean_parts.push(s);
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(RustyRarError::UnsafePath {
                    entry: raw.to_owned(),
                    reason: "parent directory traversal ('..') is forbidden".to_owned(),
                });
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(RustyRarError::UnsafePath {
                    entry: raw.to_owned(),
                    reason: "root or prefix component is forbidden".to_owned(),
                });
            }
        }
    }

    // Double-check split segments directly in case platform Path::components treated backslashes differently.
    for raw_seg in trimmed.split('/') {
        if raw_seg == ".." {
            return Err(RustyRarError::UnsafePath {
                entry: raw.to_owned(),
                reason: "parent directory traversal ('..') is forbidden".to_owned(),
            });
        }
    }

    Ok(clean_parts.join("/"))
}

/// Verify that `target` does not escape `dest_root` through an existing symlink/junction.
pub fn verify_contained_path(
    dest_root: &Path,
    target: &Path,
    raw_entry_path: &str,
) -> Result<(), RustyRarError> {
    fs::create_dir_all(dest_root)?;
    let canon_root = fs::canonicalize(dest_root)?;

    // Walk up until we find the deepest existing ancestor of `target`, and verify it sits inside `canon_root`.
    let mut probe = target.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            break;
        }
    }

    if probe.exists() {
        let canon_existing = fs::canonicalize(&probe)?;
        if !canon_existing.starts_with(&canon_root) {
            return Err(RustyRarError::UnsafePath {
                entry: raw_entry_path.to_owned(),
                reason: format!(
                    "resolved ancestor '{}' escapes target root '{}'",
                    canon_existing.display(),
                    canon_root.display()
                ),
            });
        }
    }

    // Also forbid overwriting an existing symlink at the exact destination path.
    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            return Err(RustyRarError::UnsafePath {
                entry: raw_entry_path.to_owned(),
                reason: "destination path is a symbolic link".to_owned(),
            });
        }
    }

    Ok(())
}

/// Windows cannot store some characters in names. A colon is the dangerous one: `a.txt:b` would
/// silently write into a hidden alternate data stream. Trailing dots and spaces get dropped.
fn windows_safe_segment(segment: &str) -> std::borrow::Cow<'_, str> {
    if !cfg!(windows) {
        return segment.into();
    }
    let bad = |c: char| c < ' ' || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|');
    let trimmed = segment.trim_end_matches(['.', ' ']);
    if trimmed.contains(bad) {
        trimmed.replace(bad, "_").into()
    } else {
        trimmed.into()
    }
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment).trim_end();
    let upper = stem
        .to_ascii_uppercase()
        .replace('\u{b9}', "1")
        .replace('\u{b2}', "2")
        .replace('\u{b3}', "3");
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn rejects_zip_slip_variants() {
        let dir = TempDir::new().unwrap();
        let bad_cases = [
            "../evil.txt",
            "a/../../evil.txt",
            "..\\..\\Windows\\System32\\cmd.exe",
            "/etc/passwd",
            "C:\\Users\\victim\\bad.txt",
            "D:relative_drive.txt",
            "//server/share/file.txt",
            "dir/CON.txt",
            "nul",
            "foo\0bar.txt",
        ];
        for bad in bad_cases {
            let res = sanitize_extract_path(dir.path(), bad);
            assert!(res.is_err(), "expected Zip-Slip rejection for '{bad}'");
        }
    }

    #[test]
    fn accepts_safe_nested_paths() {
        let dir = TempDir::new().unwrap();
        let ok = sanitize_extract_path(dir.path(), "./crates/core/src/lib.rs").unwrap();
        assert!(ok.starts_with(dir.path()));
        assert!(ok.ends_with(Path::new("crates").join("core").join("src").join("lib.rs")));

        let win_sep = sanitize_extract_path(dir.path(), "docs\\readme.md").unwrap();
        assert!(win_sep.ends_with(Path::new("docs").join("readme.md")));
    }
}
