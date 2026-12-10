//! Hand-off of the TimeKeeper database between Linux and a dual-booted Windows install.

pub mod backups;
pub mod copies;
pub mod state;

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
