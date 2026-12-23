#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use rsarchive_desktop::StartupAction;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    // Support direct Explorer context menu actions inside the desktop GUI with live progress:
    //   rsarchive-desktop.exe extract --here <archive>
    //   rsarchive-desktop.exe extract --to-folder <archive>
    //   rsarchive-desktop.exe create <output.zip> <input...>
    if args.len() >= 3 {
        match args[1].as_str() {
            "extract" => {
                let action = if args[2] == "--here" && args.len() >= 4 {
                    StartupAction::ExtractHere {
                        archive_path: args[3].clone(),
                    }
                } else if args[2] == "--to-folder" && args.len() >= 4 {
                    StartupAction::ExtractToFolder {
                        archive_path: args[3].clone(),
                    }
                } else {
                    StartupAction::ExtractToFolder {
                        archive_path: args[2].clone(),
                    }
                };
                rsarchive_desktop::run_with_action(None, Some(action));
                return;
            }
            "create" if args.len() >= 4 => {
                let action = StartupAction::CreateZip {
                    output_path: rsarchive_core::unique_path(args[2].as_ref())
                        .to_string_lossy()
                        .into_owned(),
                    inputs: args[3..].to_vec(),
                };
                rsarchive_desktop::run_with_action(None, Some(action));
                return;
            }
            _ => {}
        }
    }

    let startup = args
        .get(1)
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .filter(|p| p.exists());

    rsarchive_desktop::run_with_action(startup, None);
}
