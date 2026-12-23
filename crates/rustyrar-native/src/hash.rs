//! CRC-32 and SHA-256 of files.

use super::*;
use sha2::{Digest, Sha256};
use std::io::Read;

pub struct HashRow {
    pub path: PathBuf,
    pub size: u64,
    /// CRC-32 and SHA-256, or why the file could not be read.
    pub sums: Result<(String, String), String>,
}

/// Files, and those inside of folders. Links are not followed.
fn collect(path: &Path, files: &mut Vec<HashRow>) {
    let failed = |e: std::io::Error| HashRow {
        path: path.to_path_buf(),
        size: 0,
        sums: Err(e.to_string()),
    };
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => match std::fs::read_dir(path) {
            Ok(entries) => {
                let mut inside: Vec<_> = entries.flatten().map(|e| e.path()).collect();
                inside.sort();
                inside.iter().for_each(|p| collect(p, files));
            }
            Err(e) => files.push(failed(e)),
        },
        Ok(m) if m.is_file() => files.push(HashRow {
            path: path.to_path_buf(),
            size: m.len(),
            sums: Ok(Default::default()),
        }),
        Ok(_) => {}
        Err(e) => files.push(failed(e)),
    }
}

pub fn run(inputs: &[PathBuf], env: &JobEnv) -> Result<Vec<HashRow>, RustyRarError> {
    let mut rows = Vec::new();
    inputs.iter().for_each(|p| collect(p, &mut rows));
    let tracker = env.tracker();
    tracker.set_totals(rows.len() as u64, rows.iter().map(|r| r.size).sum());
    let mut buf = vec![0; 1 << 20];
    for row in rows.iter_mut().filter(|r| r.sums.is_ok()) {
        tracker.set_current_file(row.path.to_string_lossy());
        let mut read = || -> std::io::Result<Result<(String, String), RustyRarError>> {
            let mut file = std::fs::File::open(&row.path)?;
            let (mut crc, mut sha) = (crc32fast::Hasher::new(), Sha256::new());
            loop {
                if let Err(e) = env.cancel.check() {
                    return Ok(Err(e));
                }
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                crc.update(&buf[..n]);
                sha.update(&buf[..n]);
                tracker.inc_bytes(n as u64);
            }
            let sha: String = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
            Ok(Ok((format!("{:08X}", crc.finalize()), sha)))
        };
        row.sums = match read() {
            Ok(sums) => Ok(sums?),
            Err(e) => Err(e.to_string()),
        };
        tracker.inc_files(1);
    }
    Ok(rows)
}

pub fn draw(ui: &mut egui::Ui, rows: &[HashRow]) {
    if ui.button("Copy All").clicked() {
        let text: String = rows
            .iter()
            .map(|r| match &r.sums {
                Ok((crc, sha)) => format!("{crc}  {sha}  {}\r\n", r.path.display()),
                Err(e) => format!("{}: {e}\r\n", r.path.display()),
            })
            .collect();
        ui.output_mut(|o| o.copied_text = text);
    }
    ui.separator();
    // Long lists stay fast: only what is visible is drawn.
    let height = ui.text_style_height(&egui::TextStyle::Body) * 3.0 + 16.0;
    ScrollArea::vertical().auto_shrink([false, true]).show_rows(ui, height, rows.len(), |ui, range| {
        for row in &rows[range] {
            ui.allocate_ui(Vec2::new(ui.available_width(), height), |ui| {
                ui.set_min_height(height);
                let name = row.path.file_name().unwrap_or(row.path.as_os_str()).to_string_lossy();
                ui.add(egui::Label::new(RichText::new(format!("{name}  ({})", fmt_bytes(row.size))).strong()).truncate())
                    .on_hover_text(row.path.display().to_string());
                match &row.sums {
                    Ok((crc, sha)) => {
                        ui.label(RichText::new(format!("CRC-32   {crc}")).monospace());
                        ui.add(egui::Label::new(RichText::new(format!("SHA-256  {sha}")).monospace()).truncate());
                    }
                    Err(e) => {
                        ui.label(RichText::new(e).color(ERROR_COLOR));
                    }
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_sums() {
        let tmp = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join("d")).unwrap();
        std::fs::write(tmp.path().join("d/check"), "123456789").unwrap();
        let inputs = [tmp.path().join("d"), tmp.path().join("gone")];
        let rows = run(&inputs, &JobEnv::for_test()).unwrap();
        assert_eq!(rows.len(), 2);
        let (crc, sha) = rows[0].sums.clone().unwrap();
        assert_eq!(crc, "CBF43926");
        assert_eq!(sha, "15e2b0d3c33891ebb0f1ef609ec419420c20e320ce94c65fbc8c3312448eb225");
        assert!(rows[1].sums.is_err());
    }
}
