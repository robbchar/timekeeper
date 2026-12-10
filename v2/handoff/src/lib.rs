//! Hand-off of the TimeKeeper database between Linux and a dual-booted Windows install.

pub mod copies;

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
