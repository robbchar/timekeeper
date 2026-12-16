//! The hand-off commands: pull, push, keep, status and notify.

use crate::backups::back_up;
use crate::copies::{install, reachable, snapshot, Snapshot};
use crate::notice::{Notice, TITLE};
use crate::state::{clear_notice, read_notice, read_record, write_notice, write_record};
use crate::{Command, Error, Host, Paths, Result, Side};
use std::fs;
use std::time::Duration;
use timekeeper_core::handoff::{decide_pull, may_push, Fingerprint, PullAction};
use timekeeper_core::SCHEMA_VERSION;

const PUSH_WAITS: u32 = 40;
const PUSH_WAIT: Duration = Duration::from_millis(250);
const SHORT_PUSH: &str = "TimeKeeper was still running after 10 s, so this push may be short.";
const WINDOWS: &str = "windows.db";
const LINUX: &str = "linux.db";
const NOTIFY_TRIES: u32 = 10;
const NOTIFY_WAIT: Duration = Duration::from_secs(1);

/// Runs `cmd`; returns the line(s) to log. Scratch files never outlive the run.
pub fn run(cmd: Command, paths: &Paths, host: &dyn Host, stamp: &str) -> Result<String> {
    let scratch = paths.state_dir.join("scratch");
    match fs::remove_dir_all(&scratch) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    fs::create_dir_all(&scratch)?;
    let result = match cmd {
        Command::Pull => pull(paths, host, stamp, &scratch),
        Command::Push => push(paths, host, &scratch),
        Command::Keep(side) => keep(side, paths, host, stamp, &scratch),
        Command::Status => status(paths, &scratch),
        Command::Notify => notify(paths, host),
    };
    fs::remove_dir_all(&scratch).ok();
    result
}

fn refuse<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Refused(message.into()))
}

fn too_new(found: i64) -> Notice {
    Notice::SchemaTooNew {
        found,
        supported: SCHEMA_VERSION,
    }
}

fn short(fingerprint: &Fingerprint) -> String {
    fingerprint.to_hex().chars().take(12).collect()
}

/// Brings the Windows copy over when only Windows changed; otherwise leaves a notice.
fn pull(paths: &Paths, host: &dyn Host, stamp: &str, scratch: &std::path::Path) -> Result<String> {
    if host.v2_running() {
        return refuse_v2_open(paths);
    }
    let result = pull_steps(paths, host, stamp, scratch);
    match &result {
        // A refusal already left its own notice.
        Err(Error::Refused(_)) => {}
        // The login pull runs unattended, so a failure must leave a notice.
        Err(e) => {
            write_notice(&paths.state_dir, &Notice::Failed(e.to_string()).text()).ok();
        }
        Ok(_) => {}
    }
    result
}

/// Leaves the V2Open notice and refuses; the exit stays non-zero.
fn refuse_v2_open<T>(paths: &Paths) -> Result<T> {
    let text = Notice::V2Open.text();
    write_notice(&paths.state_dir, &text).ok();
    refuse(text)
}

fn pull_steps(
    paths: &Paths,
    host: &dyn Host,
    stamp: &str,
    scratch: &std::path::Path,
) -> Result<String> {
    let note = |notice: Notice| -> Result<String> {
        let text = notice.text();
        write_notice(&paths.state_dir, &text)?;
        Ok(text)
    };
    if !reachable(&paths.windows_dir) {
        return note(Notice::Unreachable(paths.windows_dir.clone()));
    }
    let windows = match snapshot(&paths.windows_dir, scratch, WINDOWS) {
        Ok(w) => w,
        Err(e) => return note(Notice::Unreadable(e.to_string())),
    };
    let linux = snapshot(&paths.linux_dir, scratch, LINUX)?;
    let record = read_record(&paths.state_dir)?;
    let action = decide_pull(
        record.as_ref(),
        linux.as_ref().map(|l| &l.state),
        windows.as_ref().map(|w| &w.state.fingerprint),
    );
    match (action, windows) {
        (PullAction::TakeWindows, Some(w)) => {
            if w.schema > SCHEMA_VERSION {
                return note(too_new(w.schema));
            }
            if let Some(l) = &linux {
                back_up(&l.path, &paths.backups_dir, stamp, Side::Linux)?;
            }
            // v2 may have started since the first check; it would write to the replaced file.
            if host.v2_running() {
                return refuse_v2_open(paths);
            }
            install(&w.path, &paths.linux_dir)?;
            write_record(&paths.state_dir, &w.state.fingerprint)?;
            clear_notice(&paths.state_dir)?;
            Ok("Pulled the Windows copy.".into())
        }
        (PullAction::InSync, _) => {
            if let Some(l) = &linux {
                write_record(&paths.state_dir, &l.state.fingerprint)?;
            }
            clear_notice(&paths.state_dir)?;
            Ok("Already in sync.".into())
        }
        (PullAction::Conflict, _) => note(Notice::Conflict),
        (PullAction::WindowsStale, _) => note(Notice::WindowsStale),
        (PullAction::WindowsMissing, _) => note(Notice::WindowsMissing),
        _ => {
            clear_notice(&paths.state_dir)?;
            Ok("Nothing to pull.".into())
        }
    }
}

/// Writes the Linux copy to Windows unless Windows holds changes the record doesn't know.
fn push(paths: &Paths, host: &dyn Host, scratch: &std::path::Path) -> Result<String> {
    let mut waited = 0;
    while waited < PUSH_WAITS && host.v2_running() {
        host.sleep(PUSH_WAIT);
        waited += 1;
    }
    let timed_out = waited == PUSH_WAITS && host.v2_running();
    let mut out = push_copy(paths, scratch)?;
    if timed_out {
        out.push('\n');
        out.push_str(SHORT_PUSH);
    }
    Ok(out)
}

fn push_copy(paths: &Paths, scratch: &std::path::Path) -> Result<String> {
    if !reachable(&paths.windows_dir) {
        return refuse(Notice::Unreachable(paths.windows_dir.clone()).text());
    }
    let Some(linux) = snapshot(&paths.linux_dir, scratch, LINUX)? else {
        return Ok("No Linux copy to push.".into());
    };
    let windows = snapshot(&paths.windows_dir, scratch, WINDOWS)?;
    let record = read_record(&paths.state_dir)?;
    let allowed = may_push(
        record.as_ref(),
        windows.as_ref().map(|w| &w.state.fingerprint),
        &linux.state.fingerprint,
    );
    if !allowed {
        return Ok("Windows changed since the last hand-off; nothing pushed.".into());
    }
    let had_it = windows
        .as_ref()
        .is_some_and(|w| w.state.fingerprint == linux.state.fingerprint);
    if !had_it {
        install(&linux.path, &paths.windows_dir)?;
    }
    write_record(&paths.state_dir, &linux.state.fingerprint)?;
    Ok(if had_it {
        "Windows already had this copy."
    } else {
        "Pushed the Linux copy to Windows."
    }
    .into())
}

/// Makes `side`'s copy win, after backing up the copy it replaces.
fn keep(
    side: Side,
    paths: &Paths,
    host: &dyn Host,
    stamp: &str,
    scratch: &std::path::Path,
) -> Result<String> {
    if host.v2_running() {
        return refuse("Quit TimeKeeper first.");
    }
    if !reachable(&paths.windows_dir) {
        return refuse(Notice::Unreachable(paths.windows_dir.clone()).text());
    }
    let windows = snapshot(&paths.windows_dir, scratch, WINDOWS)?;
    let linux = snapshot(&paths.linux_dir, scratch, LINUX)?;
    let (winner, loser, target, replaced): (Snapshot, Option<Snapshot>, _, _) = match side {
        Side::Linux => match linux {
            Some(l) => (l, windows, &paths.windows_dir, Side::Windows),
            None => return refuse("There is no Linux copy to keep."),
        },
        Side::Windows => match windows {
            Some(w) if w.schema > SCHEMA_VERSION => return refuse(too_new(w.schema).text()),
            Some(w) => (w, linux, &paths.linux_dir, Side::Linux),
            None => return refuse("There is no Windows copy to keep."),
        },
    };
    if let Some(loser) = &loser {
        back_up(&loser.path, &paths.backups_dir, stamp, replaced)?;
    }
    // Only the Linux copy can be opened by v2; check again right before replacing it.
    if side == Side::Windows && host.v2_running() {
        return refuse("Quit TimeKeeper first.");
    }
    install(&winner.path, target)?;
    write_record(&paths.state_dir, &winner.state.fingerprint)?;
    clear_notice(&paths.state_dir)?;
    Ok(format!(
        "Kept the {side} copy; the {replaced} copy is backed up."
    ))
}

/// Describes the record, both copies, what pull would do and the notice; changes nothing.
fn status(paths: &Paths, scratch: &std::path::Path) -> Result<String> {
    let record = read_record(&paths.state_dir)?;
    let linux = snapshot(&paths.linux_dir, scratch, LINUX)?;
    let hex = |f: Option<&Fingerprint>, none: &str| f.map_or(none.to_string(), short);
    let (windows_line, pull_line) = if !reachable(&paths.windows_dir) {
        (
            "unreachable".to_string(),
            "nothing (Windows unreachable)".to_string(),
        )
    } else {
        match snapshot(&paths.windows_dir, scratch, WINDOWS) {
            Err(e) => (
                format!("unreadable ({e})"),
                "nothing (Windows unreadable)".to_string(),
            ),
            Ok(w) => {
                let newer = w.as_ref().map(|w| w.schema).filter(|&s| s > SCHEMA_VERSION);
                let w = w.map(|w| w.state.fingerprint);
                let action = decide_pull(
                    record.as_ref(),
                    linux.as_ref().map(|l| &l.state),
                    w.as_ref(),
                );
                let pull = match newer {
                    Some(n) if action == PullAction::TakeWindows => {
                        format!("nothing (Windows schema {n} is newer)")
                    }
                    _ => format!("{action:?}"),
                };
                (hex(w.as_ref(), "missing"), pull)
            }
        }
    };
    let notice = read_notice(&paths.state_dir)?.unwrap_or_else(|| "none".into());
    Ok(format!(
        "record: {}\nlinux: {}\nwindows: {windows_line}\npull would: {pull_line}\nnotice: {notice}",
        hex(record.as_ref(), "none"),
        hex(linux.as_ref().map(|l| &l.state.fingerprint), "missing"),
    ))
}

/// Shows the pending notice, leaving it in place until a pull or keep clears it.
fn notify(paths: &Paths, host: &dyn Host) -> Result<String> {
    match read_notice(&paths.state_dir)? {
        Some(text) => {
            let mut tries = 1;
            // The desktop's notification service may not be up yet.
            while let Err(e) = host.notify(TITLE, &text) {
                if tries == NOTIFY_TRIES {
                    return Err(e.into());
                }
                tries += 1;
                host.sleep(NOTIFY_WAIT);
            }
            Ok(text)
        }
        None => Ok("No notice.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notice::Notice;
    use crate::state::{read_notice, read_record, write_notice, write_record};
    use crate::{Command, Error, Host, Paths, Side};
    use chrono::{TimeZone, Utc};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::fs;
    use std::path::Path;
    use std::time::Duration;
    use timekeeper_core::handoff::{fingerprint, Fingerprint};
    use timekeeper_core::{Store, DB_FILE, SCHEMA_VERSION};

    struct FakeHost {
        running_polls: Cell<u32>,
        polls: Cell<u32>,
        sleeps: Cell<u32>,
        notified: RefCell<Vec<(String, String)>>,
        script: RefCell<VecDeque<bool>>,
        notify_failures: Cell<u32>,
        notify_tries: Cell<u32>,
    }

    impl FakeHost {
        fn idle() -> Self {
            FakeHost {
                running_polls: Cell::new(0),
                polls: Cell::new(0),
                sleeps: Cell::new(0),
                notified: RefCell::new(Vec::new()),
                script: RefCell::new(VecDeque::new()),
                notify_failures: Cell::new(0),
                notify_tries: Cell::new(0),
            }
        }
        /// Answers the first polls from `answers`, then falls back to idle.
        fn scripted(answers: &[bool]) -> Self {
            FakeHost {
                script: RefCell::new(answers.iter().copied().collect()),
                ..Self::idle()
            }
        }
        /// Fails the first `n` notify calls.
        fn failing_notify(n: u32) -> Self {
            FakeHost {
                notify_failures: Cell::new(n),
                ..Self::idle()
            }
        }
        fn running() -> Self {
            Self::running_for(u32::MAX)
        }
        /// Reports v2 as running for the first `n` polls.
        fn running_for(n: u32) -> Self {
            FakeHost {
                running_polls: Cell::new(n),
                ..Self::idle()
            }
        }
        fn sleeps(&self) -> u32 {
            self.sleeps.get()
        }
        fn notified(&self) -> Vec<(String, String)> {
            self.notified.borrow().clone()
        }
    }

    impl Host for FakeHost {
        fn v2_running(&self) -> bool {
            self.polls.set(self.polls.get() + 1);
            if let Some(answer) = self.script.borrow_mut().pop_front() {
                return answer;
            }
            let left = self.running_polls.get();
            if left == 0 {
                return false;
            }
            if left != u32::MAX {
                self.running_polls.set(left - 1);
            }
            true
        }
        fn notify(&self, title: &str, body: &str) -> std::io::Result<()> {
            self.notify_tries.set(self.notify_tries.get() + 1);
            if self.notify_tries.get() <= self.notify_failures.get() {
                return Err(std::io::Error::other("no bus"));
            }
            self.notified.borrow_mut().push((title.into(), body.into()));
            Ok(())
        }
        fn sleep(&self, _: Duration) {
            self.sleeps.set(self.sleeps.get() + 1);
        }
    }

    fn setup(name: &str) -> Paths {
        let base = std::env::temp_dir().join(format!("tkh-cmd-{name}-{}", std::process::id()));
        fs::remove_dir_all(&base).ok();
        let paths = Paths {
            linux_dir: base.join("linux"),
            windows_dir: base.join("mount/Roaming/dev.cathedraltree.timekeeper"),
            backups_dir: base.join("backups"),
            state_dir: base.join("state"),
        };
        for dir in [
            &paths.linux_dir,
            &paths.windows_dir,
            &paths.backups_dir,
            &paths.state_dir,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        paths
    }

    fn now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
    }

    /// Opens (creating) the database in `dir`, optionally with a project, and sets `key` = 1.
    fn edit(dir: &Path, project: Option<&str>, key: &str) {
        let store = Store::open(dir.join(DB_FILE)).unwrap();
        if let Some(name) = project {
            store.create_project(name, now()).unwrap();
        }
        store.set_setting(key, "1").unwrap();
    }

    fn setting(dir: &Path, key: &str) -> Option<String> {
        Store::open(dir.join(DB_FILE))
            .unwrap()
            .setting(key)
            .unwrap()
    }

    fn fp_of(dir: &Path) -> Fingerprint {
        fingerprint(&dir.join(DB_FILE)).unwrap()
    }

    /// Both copies identical with a project, and the record matching them.
    fn synced(name: &str) -> Paths {
        let p = setup(name);
        edit(&p.linux_dir, Some("client"), "base");
        fs::copy(p.linux_dir.join(DB_FILE), p.windows_dir.join(DB_FILE)).unwrap();
        write_record(&p.state_dir, &fp_of(&p.linux_dir)).unwrap();
        p
    }

    fn backups_with_suffix(p: &Paths, suffix: &str) -> usize {
        fs::read_dir(&p.backups_dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(suffix)
            })
            .count()
    }

    /// The fingerprint of the one backup ending in `suffix`.
    fn backup_fp(p: &Paths, suffix: &str) -> Fingerprint {
        let found: Vec<_> = fs::read_dir(&p.backups_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|path| path.to_string_lossy().ends_with(suffix))
            .collect();
        assert_eq!(found.len(), 1);
        fingerprint(&found[0]).unwrap()
    }

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn go(cmd: Command, p: &Paths) -> crate::Result<String> {
        run(cmd, p, &FakeHost::idle(), "stamp")
    }

    #[test]
    fn pull_takes_windows_copy_when_only_windows_changed() {
        let p = synced("take");
        edit(&p.windows_dir, None, "w");
        write_notice(&p.state_dir, "old notice").unwrap();
        go(Command::Pull, &p).unwrap();
        assert_eq!(read_notice(&p.state_dir).unwrap(), None);
        assert_eq!(setting(&p.linux_dir, "w"), Some("1".into()));
        assert_eq!(
            read_record(&p.state_dir).unwrap(),
            Some(fp_of(&p.windows_dir))
        );
    }

    #[test]
    fn pull_backs_up_linux_copy_before_replacing_it() {
        let p = synced("backup");
        edit(&p.windows_dir, None, "w");
        let replaced = fp_of(&p.linux_dir);
        go(Command::Pull, &p).unwrap();
        assert_eq!(backups_with_suffix(&p, "-linux.db"), 1);
        assert_eq!(backup_fp(&p, "-linux.db"), replaced);
    }

    #[test]
    fn pull_does_nothing_when_neither_changed() {
        let p = synced("quiet");
        let before = fp_of(&p.linux_dir);
        go(Command::Pull, &p).unwrap();
        assert_eq!(fp_of(&p.linux_dir), before);
        assert_eq!(read_notice(&p.state_dir).unwrap(), None);
    }

    #[test]
    fn pull_reports_conflict_and_copies_nothing() {
        let p = synced("conflict");
        edit(&p.linux_dir, None, "l");
        edit(&p.windows_dir, None, "w");
        let (l, w) = (fp_of(&p.linux_dir), fp_of(&p.windows_dir));
        go(Command::Pull, &p).unwrap();
        assert_eq!(
            read_notice(&p.state_dir).unwrap(),
            Some(Notice::Conflict.text())
        );
        assert_eq!((fp_of(&p.linux_dir), fp_of(&p.windows_dir)), (l, w));
    }

    #[test]
    fn pull_reports_a_stale_windows_copy() {
        let p = synced("stale");
        edit(&p.linux_dir, None, "l");
        go(Command::Pull, &p).unwrap();
        assert_eq!(
            read_notice(&p.state_dir).unwrap(),
            Some(Notice::WindowsStale.text())
        );
    }

    #[test]
    fn pull_first_run_takes_windows_copy_over_an_empty_linux_db() {
        let p = setup("first");
        edit(&p.linux_dir, None, "x");
        edit(&p.windows_dir, Some("client"), "w");
        go(Command::Pull, &p).unwrap();
        assert_eq!(fp_of(&p.linux_dir), fp_of(&p.windows_dir));
        assert_eq!(backups_with_suffix(&p, "-linux.db"), 1);
    }

    #[test]
    fn pull_first_run_with_two_real_copies_is_a_conflict() {
        let p = setup("two");
        edit(&p.linux_dir, Some("a"), "x");
        edit(&p.windows_dir, Some("b"), "y");
        go(Command::Pull, &p).unwrap();
        assert_eq!(
            read_notice(&p.state_dir).unwrap(),
            Some(Notice::Conflict.text())
        );
    }

    #[test]
    fn pull_leaves_everything_when_windows_is_unreachable() {
        let p = synced("gone");
        fs::remove_dir_all(p.windows_dir.parent().unwrap()).unwrap();
        let before = fp_of(&p.linux_dir);
        go(Command::Pull, &p).unwrap();
        assert_eq!(
            read_notice(&p.state_dir).unwrap(),
            Some(Notice::Unreachable(p.windows_dir.clone()).text())
        );
        assert_eq!(fp_of(&p.linux_dir), before);
    }

    #[test]
    fn pull_reports_an_unreadable_windows_copy() {
        let p = synced("junk");
        fs::write(p.windows_dir.join(DB_FILE), b"not sqlite").unwrap();
        let before = fp_of(&p.linux_dir);
        go(Command::Pull, &p).unwrap();
        assert!(read_notice(&p.state_dir)
            .unwrap()
            .unwrap()
            .starts_with("Couldn't read the Windows copy"));
        assert_eq!(fp_of(&p.linux_dir), before);
    }

    fn bump_schema(dir: &Path) {
        let conn = rusqlite::Connection::open(dir.join(DB_FILE)).unwrap();
        conn.execute_batch(&format!("PRAGMA user_version = {}", SCHEMA_VERSION + 1))
            .unwrap();
    }

    #[test]
    fn pull_refuses_a_newer_windows_schema() {
        let p = synced("newer");
        edit(&p.windows_dir, None, "w");
        bump_schema(&p.windows_dir);
        let before = fp_of(&p.linux_dir);
        go(Command::Pull, &p).unwrap();
        let notice = Notice::SchemaTooNew {
            found: SCHEMA_VERSION + 1,
            supported: SCHEMA_VERSION,
        };
        assert_eq!(read_notice(&p.state_dir).unwrap(), Some(notice.text()));
        assert_eq!(fp_of(&p.linux_dir), before);
    }

    #[test]
    fn pull_writes_a_notice_when_it_fails() {
        let p = synced("fails");
        edit(&p.windows_dir, None, "w");
        fs::remove_dir_all(&p.backups_dir).unwrap();
        fs::write(&p.backups_dir, b"a file, not a folder").unwrap();
        let before = fp_of(&p.linux_dir);
        assert!(go(Command::Pull, &p).is_err());
        assert!(read_notice(&p.state_dir)
            .unwrap()
            .unwrap()
            .starts_with("The hand-off at login failed:"));
        assert_eq!(fp_of(&p.linux_dir), before);
    }

    #[test]
    fn pull_refuses_while_v2_runs() {
        let p = synced("busy");
        let r = run(Command::Pull, &p, &FakeHost::running(), "stamp");
        assert!(matches!(r, Err(Error::Refused(_))));
    }

    #[test]
    fn pull_refuses_and_leaves_a_notice_while_v2_runs() {
        let p = synced("busy-notice");
        edit(&p.windows_dir, None, "w");
        let (l, w, rec) = (
            fp_of(&p.linux_dir),
            fp_of(&p.windows_dir),
            read_record(&p.state_dir).unwrap(),
        );
        let r = run(Command::Pull, &p, &FakeHost::running(), "stamp");
        assert!(matches!(r, Err(Error::Refused(_))));
        assert_eq!(
            read_notice(&p.state_dir).unwrap(),
            Some(Notice::V2Open.text())
        );
        assert_eq!((fp_of(&p.linux_dir), fp_of(&p.windows_dir)), (l, w));
        assert_eq!(read_record(&p.state_dir).unwrap(), rec);
    }

    #[test]
    fn pull_stops_before_install_if_v2_starts() {
        let p = synced("starts");
        edit(&p.windows_dir, None, "w");
        let (l, rec) = (fp_of(&p.linux_dir), read_record(&p.state_dir).unwrap());
        let host = FakeHost::scripted(&[false, true]);
        let r = run(Command::Pull, &p, &host, "stamp");
        assert!(matches!(r, Err(Error::Refused(_))));
        assert_eq!(fp_of(&p.linux_dir), l);
        assert_eq!(read_record(&p.state_dir).unwrap(), rec);
        assert_eq!(
            read_notice(&p.state_dir).unwrap(),
            Some(Notice::V2Open.text())
        );
    }

    #[test]
    fn keep_stops_before_install_if_v2_starts() {
        let p = synced("keepstarts");
        edit(&p.linux_dir, None, "l");
        edit(&p.windows_dir, None, "w");
        let l = fp_of(&p.linux_dir);
        let host = FakeHost::scripted(&[false, true]);
        let r = run(Command::Keep(Side::Windows), &p, &host, "stamp");
        assert!(matches!(r, Err(Error::Refused(m)) if m == "Quit TimeKeeper first."));
        assert_eq!(fp_of(&p.linux_dir), l);
    }

    #[test]
    fn push_refuses_an_unreachable_windows_folder() {
        let p = synced("unreach-push");
        let mount = p.windows_dir.parent().unwrap().to_path_buf();
        fs::remove_dir_all(&mount).unwrap();
        let rec = read_record(&p.state_dir).unwrap();
        edit(&p.linux_dir, None, "l");
        assert!(go(Command::Push, &p).is_err());
        assert!(!mount.exists());
        assert_eq!(read_record(&p.state_dir).unwrap(), rec);
    }

    #[test]
    fn push_skips_the_install_when_windows_already_has_the_copy() {
        let p = synced("twice");
        edit(&p.linux_dir, None, "l");
        go(Command::Push, &p).unwrap();
        let file = p.windows_dir.join(DB_FILE);
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old)
            .unwrap();
        fs::remove_file(p.state_dir.join("record")).unwrap();
        let out = go(Command::Push, &p).unwrap();
        assert!(out.contains("Windows already had this copy."), "{out}");
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), old);
        assert_eq!(
            read_record(&p.state_dir).unwrap(),
            Some(fp_of(&p.linux_dir))
        );
    }

    #[test]
    fn push_writes_the_linux_copy_and_records_it() {
        let p = synced("push");
        edit(&p.linux_dir, None, "l");
        let host = FakeHost::idle();
        run(Command::Push, &p, &host, "stamp").unwrap();
        assert_eq!(host.sleeps(), 0);
        assert_eq!(fp_of(&p.windows_dir), fp_of(&p.linux_dir));
        assert_eq!(
            read_record(&p.state_dir).unwrap(),
            Some(fp_of(&p.linux_dir))
        );
    }

    #[test]
    fn push_proceeds_as_soon_as_v2_exits() {
        let p = synced("exits");
        edit(&p.linux_dir, None, "l");
        let host = FakeHost::running_for(3);
        let out = run(Command::Push, &p, &host, "stamp").unwrap();
        assert_eq!(host.sleeps(), 3);
        assert_eq!(fp_of(&p.windows_dir), fp_of(&p.linux_dir));
        assert!(!out.contains("may be short"), "{out}");
    }

    #[test]
    fn push_refuses_to_overwrite_a_changed_windows_copy() {
        let p = synced("nopush");
        let old = read_record(&p.state_dir).unwrap();
        edit(&p.linux_dir, None, "l");
        edit(&p.windows_dir, None, "w");
        let before_windows = fp_of(&p.windows_dir);
        go(Command::Push, &p).unwrap();
        assert_eq!(fp_of(&p.windows_dir), before_windows);
        assert_eq!(read_record(&p.state_dir).unwrap(), old);
    }

    #[test]
    fn push_waits_for_v2_then_pushes_anyway() {
        let p = synced("wait");
        edit(&p.linux_dir, None, "l");
        let host = FakeHost::running();
        let out = run(Command::Push, &p, &host, "stamp").unwrap();
        assert_eq!(host.sleeps(), 40);
        assert!(out.contains(SHORT_PUSH), "{out}");
        assert_eq!(fp_of(&p.windows_dir), fp_of(&p.linux_dir));
    }

    #[cfg(unix)]
    #[test]
    fn push_fails_cleanly_when_the_windows_folder_is_read_only() {
        use std::os::unix::fs::PermissionsExt;
        let p = synced("readonly");
        let old = read_record(&p.state_dir).unwrap();
        edit(&p.linux_dir, None, "l");
        let before_windows = fp_of(&p.windows_dir);
        fs::set_permissions(&p.windows_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let result = go(Command::Push, &p);
        fs::set_permissions(&p.windows_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
        assert_eq!(fp_of(&p.windows_dir), before_windows);
        assert_eq!(read_record(&p.state_dir).unwrap(), old);
    }

    #[test]
    fn keep_linux_backs_up_windows_and_pushes() {
        let p = synced("keeplinux");
        edit(&p.linux_dir, None, "l");
        edit(&p.windows_dir, None, "w");
        write_notice(&p.state_dir, "conflict").unwrap();
        let replaced = fp_of(&p.windows_dir);
        go(Command::Keep(Side::Linux), &p).unwrap();
        assert_eq!(backups_with_suffix(&p, "-windows.db"), 1);
        assert_eq!(backup_fp(&p, "-windows.db"), replaced);
        assert_eq!(fp_of(&p.windows_dir), fp_of(&p.linux_dir));
        assert_eq!(read_notice(&p.state_dir).unwrap(), None);
    }

    #[test]
    fn keep_windows_backs_up_linux_and_pulls() {
        let p = synced("keepwin");
        edit(&p.linux_dir, None, "l");
        edit(&p.windows_dir, None, "w");
        let before_windows = fp_of(&p.windows_dir);
        let replaced = fp_of(&p.linux_dir);
        go(Command::Keep(Side::Windows), &p).unwrap();
        assert_eq!(backups_with_suffix(&p, "-linux.db"), 1);
        assert_eq!(backup_fp(&p, "-linux.db"), replaced);
        assert_eq!(fp_of(&p.linux_dir), before_windows);
    }

    #[test]
    fn keep_refuses_while_v2_runs() {
        let p = synced("keepbusy");
        let r = run(Command::Keep(Side::Windows), &p, &FakeHost::running(), "s");
        assert!(matches!(r, Err(Error::Refused(_))));
    }

    #[test]
    fn notify_sends_the_notice() {
        let p = synced("notify");
        write_notice(&p.state_dir, &Notice::WindowsStale.text()).unwrap();
        let host = FakeHost::idle();
        run(Command::Notify, &p, &host, "stamp").unwrap();
        assert_eq!(
            host.notified(),
            vec![("TimeKeeper hand-off".into(), Notice::WindowsStale.text())]
        );
        assert_eq!(
            read_notice(&p.state_dir).unwrap(),
            Some(Notice::WindowsStale.text())
        );
    }

    #[test]
    fn notify_retries_until_the_bus_is_up() {
        let p = synced("notify-retry");
        write_notice(&p.state_dir, &Notice::Conflict.text()).unwrap();
        let host = FakeHost::failing_notify(3);
        run(Command::Notify, &p, &host, "stamp").unwrap();
        assert_eq!(host.notified().len(), 1);
        assert_eq!(host.notify_tries.get(), 4);
        assert_eq!(host.sleeps(), 3);
    }

    #[test]
    fn notify_gives_up_after_ten_tries_and_keeps_the_notice() {
        let p = synced("notify-giveup");
        write_notice(&p.state_dir, &Notice::Conflict.text()).unwrap();
        let host = FakeHost::failing_notify(u32::MAX);
        assert!(run(Command::Notify, &p, &host, "stamp").is_err());
        assert_eq!(host.notify_tries.get(), 10);
        assert_eq!(host.sleeps(), 9);
        assert_eq!(
            read_notice(&p.state_dir).unwrap(),
            Some(Notice::Conflict.text())
        );
    }

    #[test]
    fn notify_is_quiet_without_a_notice() {
        let p = synced("quiet-notify");
        let host = FakeHost::idle();
        run(Command::Notify, &p, &host, "stamp").unwrap();
        assert!(host.notified().is_empty());
    }

    #[test]
    fn status_changes_nothing_and_names_the_pull_action() {
        let p = synced("status");
        edit(&p.linux_dir, None, "l");
        edit(&p.windows_dir, None, "w");
        write_notice(&p.state_dir, "old notice").unwrap();
        let before = (
            fp_of(&p.linux_dir),
            fp_of(&p.windows_dir),
            read_record(&p.state_dir).unwrap(),
            read_notice(&p.state_dir).unwrap(),
        );
        let out = go(Command::Status, &p).unwrap();
        let after = (
            fp_of(&p.linux_dir),
            fp_of(&p.windows_dir),
            read_record(&p.state_dir).unwrap(),
            read_notice(&p.state_dir).unwrap(),
        );
        assert_eq!(before, after);
        assert!(out.contains("Conflict"), "{out}");
    }

    #[test]
    fn status_says_pull_would_refuse_a_newer_windows_schema() {
        let p = synced("status-newer");
        edit(&p.windows_dir, None, "w");
        bump_schema(&p.windows_dir);
        let out = go(Command::Status, &p).unwrap();
        let line = format!("nothing (Windows schema {} is newer)", SCHEMA_VERSION + 1);
        assert!(out.contains(&line), "{out}");
    }

    #[test]
    fn parse_reads_every_command() {
        assert_eq!(Command::parse(&args("pull")), Some(Command::Pull));
        assert_eq!(Command::parse(&args("push")), Some(Command::Push));
        assert_eq!(Command::parse(&args("status")), Some(Command::Status));
        assert_eq!(Command::parse(&args("notify")), Some(Command::Notify));
        assert_eq!(
            Command::parse(&args("keep linux")),
            Some(Command::Keep(Side::Linux))
        );
        assert_eq!(
            Command::parse(&args("keep windows")),
            Some(Command::Keep(Side::Windows))
        );
        assert_eq!(Command::parse(&args("keep")), None);
        assert_eq!(Command::parse(&args("nope")), None);
    }
}
