//! Hand-off of the TimeKeeper database between Linux and a dual-booted Windows install.

pub mod backups;
mod commands;
pub mod copies;
pub mod notice;
pub mod state;

pub use commands::run;

use std::path::PathBuf;
use std::time::Duration;

/// The app's bundle identifier; names its data folder on every platform.
pub const IDENTIFIER: &str = "dev.cathedraltree.timekeeper";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Core(#[from] timekeeper_core::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Refused(String),
}

/// Which install a database copy belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Linux,
    Windows,
}

impl std::fmt::Display for Side {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Side::Linux => "linux",
            Side::Windows => "windows",
        })
    }
}

/// One hand-off action, as typed on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Pull,
    Push,
    Keep(Side),
    Status,
    Notify,
}

impl Command {
    pub fn parse(args: &[String]) -> Option<Command> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["pull"] => Some(Command::Pull),
            ["push"] => Some(Command::Push),
            ["keep", "linux"] => Some(Command::Keep(Side::Linux)),
            ["keep", "windows"] => Some(Command::Keep(Side::Windows)),
            ["status"] => Some(Command::Status),
            ["notify"] => Some(Command::Notify),
            _ => None,
        }
    }
}

/// Where the two copies, the backups and the tool's own state live.
#[derive(Debug, Clone)]
pub struct Paths {
    pub linux_dir: PathBuf,
    pub windows_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub state_dir: PathBuf,
}

/// What the commands need from the machine they run on.
pub trait Host {
    fn v2_running(&self) -> bool;
    fn notify(&self, title: &str, body: &str) -> std::io::Result<()>;
    fn sleep(&self, d: Duration);
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_matches_the_app() {
        assert!(include_str!("../../src-tauri/tauri.conf.json")
            .contains(&format!("\"identifier\": \"{IDENTIFIER}\"")));
    }
}
