//! Command-line entry point: resolves paths, runs one hand-off command, prints the result.

mod host;

use std::path::PathBuf;
use std::process::ExitCode;

use timekeeper_core::{documents_dir, BACKUPS_FOLDER, BACKUP_TIME, DB_FILE};
use timekeeper_handoff::{run, Command, Paths, IDENTIFIER};

const USAGE: &str =
    "usage: timekeeper-handoff pull | push | keep linux | keep windows | status | notify";

fn main() -> ExitCode {
    if !cfg!(target_os = "linux") {
        eprintln!("timekeeper-handoff only runs on Linux.");
        return ExitCode::from(1);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = Command::parse(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let paths = match resolve_paths(command) {
        Ok(paths) => paths,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(1);
        }
    };
    let stamp = chrono::Local::now().format(BACKUP_TIME).to_string();
    let host = host::System::new(&paths.linux_dir.join(DB_FILE));
    match run(command, &paths, &host, &stamp) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

fn resolve_paths(command: Command) -> Result<Paths, String> {
    let folder =
        |dir: Option<PathBuf>, what: &str| dir.ok_or(format!("Could not find the {what} folder."));
    let windows_dir = match std::env::var_os("TK_HANDOFF_WINDOWS_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        // Notify never reads the Windows folder.
        None if command == Command::Notify => PathBuf::new(),
        None => {
            return Err("Set TK_HANDOFF_WINDOWS_DIR in ~/.config/timekeeper/handoff.env.".into())
        }
    };
    Ok(Paths {
        linux_dir: folder(dirs::data_dir(), "data")?.join(IDENTIFIER),
        windows_dir,
        backups_dir: folder(
            documents_dir(dirs::document_dir(), dirs::home_dir()),
            "documents",
        )?
        .join(BACKUPS_FOLDER),
        state_dir: folder(dirs::state_dir(), "state")?.join("timekeeper-handoff"),
    })
}
