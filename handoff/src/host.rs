//! The real machine behind the `Host` trait.

use std::path::{Path, PathBuf};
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

/// True when some process other than `own_pid` has one of `targets` open, per `<pid>/fd/*`.
/// Entries and fds it can't read are skipped.
pub fn any_process_holding(proc_dir: &Path, targets: &[PathBuf], own_pid: u32) -> bool {
    let Ok(entries) = std::fs::read_dir(proc_dir) else {
        return false;
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_str().unwrap_or("");
            name.bytes().all(|b| b.is_ascii_digit())
                && name.parse::<u32>().is_ok_and(|pid| pid != own_pid)
        })
        .any(|entry| {
            let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else {
                return false;
            };
            fds.flatten()
                .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|link| targets.contains(&link)))
        })
}

/// The live machine: `/proc` for the app check, `notify-send` for notices.
pub struct System {
    /// The Linux database and its `-wal`; a process with either open counts as v2 running.
    db_files: Vec<PathBuf>,
}

impl System {
    pub fn new(db: &Path) -> Self {
        // Canonical when it exists, so a symlinked home still matches /proc's links.
        let db = db.canonicalize().unwrap_or_else(|_| db.to_path_buf());
        let mut wal = db.clone().into_os_string();
        wal.push("-wal");
        System {
            db_files: vec![db, PathBuf::from(wal)],
        }
    }
}

impl Host for System {
    fn v2_running(&self) -> bool {
        cfg!(target_os = "linux")
            && (any_process_named(Path::new("/proc"), V2_PROCESS)
                || any_process_holding(Path::new("/proc"), &self.db_files, std::process::id()))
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

    #[cfg(unix)]
    mod holding {
        use super::*;
        use std::os::unix::fs::symlink;

        /// A fake proc dir plus a db and its wal; returns (proc, targets).
        fn setup(name: &str) -> (PathBuf, Vec<PathBuf>) {
            let proc = fake_proc(name, &[]);
            fs::create_dir_all(&proc).unwrap();
            let db = proc.join("timekeeper.db");
            let wal = proc.join("timekeeper.db-wal");
            fs::write(&db, b"db").unwrap();
            fs::write(&wal, b"wal").unwrap();
            (proc, vec![db, wal])
        }

        fn open_fd(proc: &Path, pid: &str, fd: &str, to: &Path) {
            fs::create_dir_all(proc.join(pid).join("fd")).unwrap();
            symlink(to, proc.join(pid).join("fd").join(fd)).unwrap();
        }

        #[test]
        fn finds_the_database_open() {
            let (proc, targets) = setup("hold-db");
            open_fd(&proc, "42", "3", &targets[0]);
            assert!(any_process_holding(&proc, &targets, 1));
        }

        #[test]
        fn finds_the_wal_open() {
            let (proc, targets) = setup("hold-wal");
            open_fd(&proc, "42", "3", &targets[1]);
            assert!(any_process_holding(&proc, &targets, 1));
        }

        #[test]
        fn ignores_our_own_process() {
            let (proc, targets) = setup("hold-own");
            open_fd(&proc, "42", "3", &targets[0]);
            assert!(!any_process_holding(&proc, &targets, 42));
        }

        #[test]
        fn ignores_other_files() {
            let (proc, targets) = setup("hold-other");
            let other = proc.join("other.db");
            fs::write(&other, b"x").unwrap();
            open_fd(&proc, "42", "3", &other);
            assert!(!any_process_holding(&proc, &targets, 1));
        }

        #[test]
        fn skips_odd_entries_and_a_missing_folder() {
            let (proc, targets) = setup("hold-odd");
            open_fd(&proc, "self", "3", &targets[0]);
            fs::create_dir_all(proc.join("43")).unwrap();
            assert!(!any_process_holding(&proc, &targets, 1));
            assert!(!any_process_holding(&proc.join("nope"), &targets, 1));
        }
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
