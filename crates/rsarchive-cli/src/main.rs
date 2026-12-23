use clap::{Parser, Subcommand, ValueEnum};
use rsarchive_core::{
    AddMode, ArchiveEdit, ArchiveFormat, CancelToken, CompressionLevel, CreateOptions, EditOptions,
    ExtractOptions, ExtractTarget, InputState, NameEncoding, OnExisting, OperationSummary, ProgressTracker, Sources, create_archive,
    detect_by_extension, edit_archive, extract_archive, list_archive_with, preview_entry, test_archive,
};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "rsarchive",
    author,
    version,
    about = "RS.Archive — fast, memory-safe, multi-threaded archive utility",
    after_help = "Made by dyeabel — https://github.com/dyeabel/RS.Archive\nBased on RustyRAR by Sujalx7"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Copy, Clone, ValueEnum)]
enum CliFormat {
    Zip,
    #[value(name = "7z")]
    SevenZ,
    Tar,
    #[value(name = "tar-gz", alias = "tgz")]
    TarGz,
    #[value(name = "tar-zst", alias = "tzst")]
    TarZst,
    #[value(name = "tar-xz", alias = "txz")]
    TarXz,
    #[value(name = "tar-bz2", alias = "tbz2")]
    TarBz2,
    Gz,
    Zst,
    Xz,
    Bz2,
}

impl From<CliFormat> for ArchiveFormat {
    fn from(value: CliFormat) -> Self {
        match value {
            CliFormat::Zip => ArchiveFormat::Zip,
            CliFormat::SevenZ => ArchiveFormat::SevenZ,
            CliFormat::Tar => ArchiveFormat::Tar,
            CliFormat::TarGz => ArchiveFormat::TarGz,
            CliFormat::TarZst => ArchiveFormat::TarZst,
            CliFormat::TarXz => ArchiveFormat::TarXz,
            CliFormat::TarBz2 => ArchiveFormat::TarBz2,
            CliFormat::Gz => ArchiveFormat::Gz,
            CliFormat::Zst => ArchiveFormat::Zst,
            CliFormat::Xz => ArchiveFormat::Xz,
            CliFormat::Bz2 => ArchiveFormat::Bz2,
        }
    }
}

#[derive(Copy, Clone, ValueEnum)]
enum CliLevel {
    Store,
    Fast,
    Normal,
    Maximum,
}

impl From<CliLevel> for CompressionLevel {
    fn from(value: CliLevel) -> Self {
        match value {
            CliLevel::Store => CompressionLevel::Store,
            CliLevel::Fast => CompressionLevel::Fast,
            CliLevel::Normal => CompressionLevel::Normal,
            CliLevel::Maximum => CompressionLevel::Maximum,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// List archive entries without extracting
    List {
        archive: PathBuf,
        #[arg(short, long)]
        password: Option<String>,
        /// Character set of the names in an old ZIP archive, such as 852, 1250, or shift-jis
        #[arg(long, value_name = "CHARSET", value_parser = parse_names, default_value = "auto")]
        names: NameEncoding,
        #[arg(long)]
        json: bool,
    },
    /// Create a new archive (.zip, .7z, .tar, .tar.gz/.zst/.xz/.bz2, or one file as .gz, .zst, .xz, .bz2)
    Create {
        output: PathBuf,
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        #[arg(short, long, value_enum)]
        format: Option<CliFormat>,
        #[arg(short, long, value_enum, default_value_t = CliLevel::Normal)]
        level: CliLevel,
        #[arg(short, long)]
        password: Option<String>,
        #[arg(short = 'j', long, default_value_t = 0)]
        threads: usize,
        /// Dictionary of 7z, XZ, and Zstandard, such as 64M; larger packs better and needs more memory
        #[arg(long, value_name = "SIZE", value_parser = parse_size)]
        dictionary: Option<u64>,
        /// Compress similar files together (only .7z)
        #[arg(long)]
        solid: bool,
        /// Replace the output file if it already exists
        #[arg(long)]
        overwrite: bool,
        /// Split a larger archive into parts of this size, such as 25M or 4G (name.001, name.002, ...)
        #[arg(long, value_name = "SIZE", value_parser = parse_size)]
        volume_size: Option<u64>,
        /// Read the finished archive back and check it against the input files
        #[arg(long)]
        verify: bool,
    },
    /// Add files or folders to an existing .zip, .7z, or .tar archive, also a compressed .tar
    Add {
        archive: PathBuf,
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Folder inside the archive to add them to
        #[arg(long, default_value = "")]
        folder: String,
        #[arg(short, long, value_enum, default_value_t = CliLevel::Normal)]
        level: CliLevel,
        #[arg(short, long)]
        password: Option<String>,
        /// Replace entries that already exist
        #[arg(long)]
        overwrite: bool,
    },
    /// Bring an archive up to date: add new files, and replace those that have changed
    Update {
        archive: PathBuf,
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Folder inside the archive where they are
        #[arg(long, default_value = "")]
        folder: String,
        #[arg(short, long, value_enum, default_value_t = CliLevel::Normal)]
        level: CliLevel,
        #[arg(short, long)]
        password: Option<String>,
        /// Also delete entries that are no longer in the given folders
        #[arg(long, conflicts_with = "freshen")]
        sync: bool,
        /// Only replace what has changed, and add nothing new
        #[arg(long)]
        freshen: bool,
    },
    /// Delete entries from an archive, folders with everything in them
    Delete {
        archive: PathBuf,
        #[arg(required = true)]
        entries: Vec<String>,
        #[arg(short, long)]
        password: Option<String>,
    },
    /// Rename or move a file or folder inside an archive
    Rename {
        archive: PathBuf,
        from: String,
        to: String,
        #[arg(short, long)]
        password: Option<String>,
    },
    /// Extract an archive (.zip, .rar, .7z, .tar, .gz, .zst, .xz, .bz2, compressed .tar, .iso, .cab, .msi, .wim)
    Extract {
        archive: PathBuf,
        /// Extract directly beside the archive
        #[arg(long, conflicts_with_all = ["to_folder", "output"])]
        here: bool,
        /// Extract into a subfolder named after the archive
        #[arg(long, conflicts_with_all = ["here", "output"])]
        to_folder: bool,
        /// Extract into a custom directory
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Optional specific archive entries to extract
        #[arg(long = "entry")]
        entries: Vec<String>,
        #[arg(short, long)]
        password: Option<String>,
        /// Replace files that already exist
        #[arg(long, conflicts_with_all = ["skip_existing", "keep_both"])]
        overwrite: bool,
        /// Leave files that already exist alone and extract the others
        #[arg(long, conflicts_with = "keep_both")]
        skip_existing: bool,
        /// Extract under a new name, such as "name (2).txt", where a file already exists
        #[arg(long)]
        keep_both: bool,
        #[arg(short = 'j', long, default_value_t = 0)]
        threads: usize,
        /// Stop after writing this many MB (0 = unlimited; default: archive-bomb guard)
        #[arg(long, value_name = "MB")]
        max_size: Option<u64>,
        /// Character set of the names in an old ZIP archive, such as 852, 1250, or shift-jis
        #[arg(long, value_name = "CHARSET", value_parser = parse_names, default_value = "auto")]
        names: NameEncoding,
    },
    /// Verify archive integrity and checksums
    Test {
        archive: PathBuf,
        #[arg(short, long)]
        password: Option<String>,
    },
    /// Preview a text, code, or image entry inside an archive
    Preview {
        archive: PathBuf,
        entry: String,
        #[arg(short, long)]
        password: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let cancel = CancelToken::new();

    match run(cli, &cancel) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("\nrsarchive error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli, cancel: &CancelToken) -> Result<(), Box<dyn std::error::Error>> {
    match cli.command {
        Commands::List {
            archive,
            password,
            names,
            json,
        } => {
            let listing = list_archive_with(&archive, password.as_deref(), names)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&listing)?);
            } else {
                println!(
                    "{} ({}) — {} files, {} folders, {} uncompressed",
                    listing.archive_path.display(),
                    listing.format_label,
                    listing.entry_count,
                    listing.folder_count,
                    human_bytes(listing.total_uncompressed)
                );
                println!("{:<12} {:<12} {:<8} {:<5} {}", "Size", "Packed", "Ratio", "Enc", "Path");
                for e in listing.entries {
                    let size = if e.is_dir {
                        "<DIR>".to_owned()
                    } else {
                        human_bytes(e.size)
                    };
                    let packed = e
                        .compressed_size
                        .map(human_bytes)
                        .unwrap_or_else(|| "-".to_owned());
                    let ratio = e
                        .ratio
                        .map(|r| format!("{r:.1}%"))
                        .unwrap_or_else(|| "-".to_owned());
                    let enc = if e.encrypted { "AES" } else { "-" };
                    println!("{size:<12} {packed:<12} {ratio:<8} {enc:<5} {}", e.path);
                }
            }
        }
        Commands::Create {
            output,
            inputs,
            format,
            level,
            password,
            threads,
            dictionary,
            solid,
            overwrite,
            volume_size,
            verify,
        } => {
            let resolved_fmt = match format {
                Some(f) => f.into(),
                None => detect_by_extension(&output)?,
            };
            let tracker = make_cli_tracker("create");
            let sources = verify
                .then(|| Sources::scan(&inputs, &output))
                .transpose()?;
            let opts = CreateOptions {
                inputs,
                output_path: output,
                format: resolved_fmt,
                level: level.into(),
                password,
                threads,
                overwrite,
                part_size: volume_size,
                dictionary: dictionary.map(|d| d.min(u32::MAX.into()) as u32),
                solid,
            };
            let summary = create_archive(&opts, &tracker, cancel)?;
            print_summary("Created", &summary);
            if let Some(sources) = sources {
                let password = opts.password.as_deref();
                let states = sources.verify(&summary.output_path, password, &tracker, cancel)?;
                eprintln!();
                let mut good = 0;
                for (input, state) in &states {
                    if *state == InputState::Incomplete {
                        eprintln!(
                            "warning: '{}' changed while it was packed, or was not packed completely",
                            input.display()
                        );
                    } else {
                        good += 1;
                    }
                }
                println!("Verified {good} of {} inputs", states.len());
                if good != states.len() {
                    return Err("not every input is safely in the archive".into());
                }
            }
        }
        Commands::Add {
            archive,
            inputs,
            folder,
            level,
            password,
            overwrite,
        } => {
            let edit = ArchiveEdit::Add {
                inputs,
                folder,
                level: level.into(),
                mode: if overwrite { AddMode::Replace } else { AddMode::Fail },
            };
            run_edit("Added to", archive, password, edit, cancel)?;
        }
        Commands::Update {
            archive,
            inputs,
            folder,
            level,
            password,
            sync,
            freshen,
        } => {
            let edit = ArchiveEdit::Add {
                inputs,
                folder,
                level: level.into(),
                mode: match (sync, freshen) {
                    (true, _) => AddMode::Sync,
                    (_, true) => AddMode::Freshen,
                    _ => AddMode::Update,
                },
            };
            run_edit("Updated", archive, password, edit, cancel)?;
        }
        Commands::Delete {
            archive,
            entries,
            password,
        } => {
            let edit = ArchiveEdit::Delete(entries);
            run_edit("Deleted from", archive, password, edit, cancel)?;
        }
        Commands::Rename {
            archive,
            from,
            to,
            password,
        } => {
            let edit = ArchiveEdit::Rename { from, to };
            run_edit("Renamed in", archive, password, edit, cancel)?;
        }
        Commands::Extract {
            archive,
            here,
            to_folder,
            output,
            entries,
            password,
            overwrite,
            skip_existing,
            keep_both,
            threads,
            max_size,
            names,
        } => {
            let target = if let Some(dir) = output {
                ExtractTarget::Custom(dir)
            } else if here {
                ExtractTarget::Here
            } else if to_folder {
                ExtractTarget::ToFolder
            } else {
                ExtractTarget::ToFolder
            };
            let tracker = make_cli_tracker("extract");
            let opts = ExtractOptions {
                archive_path: archive,
                target,
                password,
                selected_entries: entries,
                existing: if overwrite {
                    OnExisting::Replace
                } else if skip_existing {
                    OnExisting::Skip
                } else if keep_both {
                    OnExisting::KeepBoth
                } else {
                    OnExisting::Fail
                },
                max_output_bytes: max_size.map(|mb| match mb {
                    0 => u64::MAX,
                    mb => mb.saturating_mul(1024 * 1024),
                }),
                names,
            };
            let summary = extract_archive(&opts, threads, &tracker, cancel)?;
            print_summary("Extracted to", &summary);
        }
        Commands::Test { archive, password } => {
            let tracker = make_cli_tracker("test");
            let summary = test_archive(&archive, password.as_deref(), &tracker, cancel)?;
            eprintln!();
            println!(
                "Verified {} ({}) — {} files ({}) OK in {} ms",
                summary.archive_path.display(),
                summary.format.label(),
                summary.files_tested,
                human_bytes(summary.bytes_verified),
                summary.elapsed_ms
            );
        }
        Commands::Preview {
            archive,
            entry,
            password,
            json,
        } => {
            let content = preview_entry(&archive, &entry, password.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&content)?);
            } else {
                match content {
                    rsarchive_core::PreviewContent::Text { text, language, .. } => {
                        println!("--- [{language}] {entry} ---\n{text}");
                    }
                    rsarchive_core::PreviewContent::Image { mime, size, .. } => {
                        println!("Image ({mime}, {})", human_bytes(size));
                    }
                    rsarchive_core::PreviewContent::Binary {
                        size,
                        hex_head,
                        message,
                    } => {
                        println!("{message} ({})\n{hex_head}", human_bytes(size));
                    }
                }
            }
        }
    };
    Ok(())
}

fn run_edit(
    what: &str,
    archive_path: PathBuf,
    password: Option<String>,
    edit: ArchiveEdit,
    cancel: &CancelToken,
) -> Result<(), Box<dyn std::error::Error>> {
    let opts = EditOptions {
        archive_path,
        password,
        names: NameEncoding::Auto,
        edit,
    };
    let summary = edit_archive(&opts, &make_cli_tracker("edit"), cancel)?;
    print_summary(what, &summary);
    Ok(())
}

/// `852`, `cp852`, `windows-1250`, `shift_jis`, ...
fn parse_names(text: &str) -> Result<NameEncoding, String> {
    let plain = |s: &str| s.to_ascii_lowercase().replace(['-', '_', ' '], "");
    let wanted = plain(text);
    let known = |e: NameEncoding| plain(&format!("{e:?}"));
    let same = |e: &NameEncoding| {
        let name = known(*e);
        let digits = name.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        wanted == name || (digits.len() >= 3 && digits == wanted)
    };
    NameEncoding::ALL.into_iter().find(same).ok_or_else(|| {
        let all: Vec<String> = NameEncoding::ALL.into_iter().map(known).collect();
        format!("use one of: {}", all.join(", "))
    })
}

/// `25M`, `4G`, `700KB`, or plain bytes.
fn parse_size(text: &str) -> Result<u64, String> {
    let upper = text.trim().to_ascii_uppercase();
    let upper = upper.strip_suffix('B').unwrap_or(&upper);
    let digits = upper.trim_end_matches(['K', 'M', 'G']);
    let unit = match &upper[digits.len()..] {
        "" => 1,
        "K" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        _ => return Err("use a size such as 25M or 4G".to_owned()),
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .ok_or_else(|| "use a size such as 25M or 4G".to_owned())
}

fn print_summary(what: &str, summary: &OperationSummary) {
    eprintln!();
    println!(
        "{what} {} ({}) — {} files ({}) in {} ms ({:.2} MB/s)",
        summary.output_path.display(),
        summary.format.label(),
        summary.files_processed,
        human_bytes(summary.bytes_processed),
        summary.elapsed_ms,
        summary.average_speed_mb_s
    );
    print_warnings(&summary.warnings);
}

fn print_warnings(warnings: &[String]) {
    for w in warnings {
        eprintln!("warning: {w}");
    }
}

fn make_cli_tracker(op: &str) -> ProgressTracker {
    ProgressTracker::new(op, 0, 0, |ev| {
        eprint!(
            "\r[{:.1}%] {}/{} files · {:.2} MB/s · {}",
            ev.percent, ev.files_done, ev.files_total, ev.speed_mb_s, ev.current_file
        );
        let _ = io::stderr().flush();
    })
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}
