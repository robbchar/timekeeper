//! The messages a hand-off leaves for the user, with their exact wording.

use std::path::PathBuf;

pub const TITLE: &str = "TimeKeeper hand-off";

/// Something the user needs to know about the last hand-off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Conflict,
    WindowsStale,
    WindowsMissing,
    Unreachable(PathBuf),
    Unreadable(String),
    SchemaTooNew { found: i64, supported: i64 },
    Failed(String),
    V2Open,
}

impl Notice {
    pub fn text(&self) -> String {
        match self {
            Notice::Conflict => "Both Windows and Linux changed since the last hand-off, so nothing was copied. Run timekeeper-handoff keep linux or timekeeper-handoff keep windows. The other copy is backed up first.".into(),
            Notice::WindowsStale => "The last hand-off to Windows didn't happen, so Windows has an older copy. It will be updated at the next shutdown.".into(),
            Notice::WindowsMissing => "The Windows copy is missing. It will be written again at the next shutdown.".into(),
            Notice::Unreachable(p) => format!("Couldn't reach the Windows folder ({}), so nothing was copied. Check that the Windows partition is mounted and Windows Fast Startup is off.", p.display()),
            Notice::Unreadable(e) => format!("Couldn't read the Windows copy ({e}), so nothing was copied."),
            Notice::SchemaTooNew { found, supported } => format!("Windows has data from a newer TimeKeeper (schema {found}; this build reads up to {supported}), so nothing was copied. Update TimeKeeper on Linux."),
            Notice::Failed(e) => format!("The hand-off at login failed: {e}. Run timekeeper-handoff status to see where things stand."),
            Notice::V2Open => "TimeKeeper was open, so the Windows copy wasn't checked. Quit TimeKeeper, then run timekeeper-handoff pull.".into(),
        }
    }
}
