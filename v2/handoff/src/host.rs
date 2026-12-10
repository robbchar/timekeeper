//! The real machine behind the `Host` trait.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use timekeeper_handoff::Host;

/// The v2 app's process name as the kernel reports it in `comm`.
pub const V2_PROCESS: &str = "timekeeper";

/// True when some `<proc_dir>/<pid>/comm`, trimmed, equals `name` exactly.
pub fn any_process_named(proc_dir: &Path, name: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(proc_dir) else {
        return false;
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        })
        .any(|entry| {
            std::fs::read_to_string(entry.path().join("comm")).is_ok_and(|comm| comm.trim() == name)
        })
}

/// The live machine: `/proc` for the app check, `notify-send` for notices.
pub struct System;

impl Host for System {
    fn v2_running(&self) -> bool {
        cfg!(target_os = "linux") && any_process_named(Path::new("/proc"), V2_PROCESS)
    }

    fn notify(&self, title: &str, body: &str) -> std::io::Result<()> {
        let status = Command::new("notify-send")
            .args(["--urgency=critical", "--app-name=TimeKeeper", title, body])
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!(
                "notify-send exited with {status}"
            )))
        }
    }

    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fake_proc(name: &str, comms: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tkh-proc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (pid, comm) in comms {
            fs::create_dir_all(dir.join(pid)).unwrap();
            fs::write(dir.join(pid).join("comm"), comm).unwrap();
        }
        dir
    }

    #[test]
    fn finds_a_process_by_exact_name() {
        let proc = fake_proc("exact", &[("101", "timekeeper\n")]);
        assert!(any_process_named(&proc, "timekeeper"));
    }

    #[test]
    fn ignores_longer_names() {
        let proc = fake_proc("longer", &[("102", "timekeeper-hand\n")]);
        assert!(!any_process_named(&proc, "timekeeper"));
    }

    #[test]
    fn skips_unreadable_entries_and_a_missing_folder() {
        let proc = fake_proc("odd", &[("self", "timekeeper\n")]);
        fs::create_dir_all(proc.join("103")).unwrap();
        assert!(!any_process_named(&proc, "timekeeper"));
        assert!(!any_process_named(&proc.join("nope"), "timekeeper"));
    }
}
