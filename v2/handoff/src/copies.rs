//! Snapshotting and installing database copies.

use crate::Result;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use timekeeper_core::handoff::{fingerprint, has_projects, CopyState};
use timekeeper_core::{schema_version_of, Store, DB_FILE};

/// A consistent copy of a database, with what the hand-off rules need to know about it.
#[derive(Debug)]
pub struct Snapshot {
    pub path: PathBuf,
    pub state: CopyState,
    pub schema: i64,
}

/// True when the folder's parent exists, so a missing folder is not a vanished mount.
pub fn reachable(windows_dir: &Path) -> bool {
    windows_dir.parent().is_some_and(Path::exists)
}

/// Snapshots `dir`'s database (WAL included) into `scratch/name`; `None` if it has none.
pub fn snapshot(dir: &Path, scratch: &Path, name: &str) -> Result<Option<Snapshot>> {
    let db = dir.join(DB_FILE);
    if !db.try_exists()? {
        return Ok(None);
    }
    fs::create_dir_all(scratch)?;
    let path = scratch.join(name);
    if path.exists() {
        fs::remove_file(&path)?;
    }
    Store::backup_to(&db, &path)?;
    Ok(Some(Snapshot {
        state: CopyState {
            fingerprint: fingerprint(&path)?,
            has_projects: has_projects(&path)?,
        },
        schema: schema_version_of(&path)?.unwrap_or(0),
        path,
    }))
}

/// Replaces `dir`'s database with `snapshot`; the old copy survives any failure before the rename.
pub fn install(snapshot: &Path, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let staged = dir.join(format!("{DB_FILE}.handoff-new"));
    fs::copy(snapshot, &staged)?;
    OpenOptions::new().write(true).open(&staged)?.sync_all()?;
    for suffix in ["-wal", "-shm"] {
        match fs::remove_file(dir.join(format!("{DB_FILE}{suffix}"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    fs::rename(&staged, dir.join(DB_FILE))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use timekeeper_core::handoff::fingerprint;
    use timekeeper_core::{Store, DB_FILE};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tkh-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn database(dir: &Path, setting: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(DB_FILE);
        let store = Store::open(&path).unwrap();
        store.set_setting("marker", setting).unwrap();
        path
    }

    #[test]
    fn snapshot_returns_none_without_a_database() {
        let base = scratch("none");
        let empty = base.join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(snapshot(&empty, &base.join("scr"), "w.db")
            .unwrap()
            .is_none());
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn snapshot_includes_rows_still_in_the_wal() {
        let base = scratch("wal");
        let src = base.join("src");
        let src_db = database(&src, "0");
        let store = Store::open(&src_db).unwrap();
        store.set_setting("w", "1").unwrap();
        let dst = base.join("dst");
        fs::create_dir_all(&dst).unwrap();
        for suffix in ["", "-wal", "-shm"] {
            let from = src.join(format!("{DB_FILE}{suffix}"));
            if from.exists() {
                fs::copy(&from, dst.join(format!("{DB_FILE}{suffix}"))).unwrap();
            }
        }
        let snap = snapshot(&dst, &base.join("scr"), "w.db").unwrap().unwrap();
        assert_eq!(
            Store::open(&snap.path).unwrap().setting("w").unwrap(),
            Some("1".into())
        );
        drop(store);
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn snapshot_replaces_an_existing_scratch_file() {
        let base = scratch("again");
        let dir = base.join("d");
        database(&dir, "a");
        let scr = base.join("scr");
        snapshot(&dir, &scr, "w.db").unwrap().unwrap();
        assert!(snapshot(&dir, &scr, "w.db").unwrap().is_some());
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn reachable_needs_the_parent_folder() {
        let base = scratch("reach");
        assert!(!reachable(&base.join("Roaming/x")));
        fs::create_dir_all(base.join("Roaming")).unwrap();
        assert!(reachable(&base.join("Roaming/x")));
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn install_replaces_db_and_drops_stale_wal() {
        let base = scratch("install");
        let target = base.join("target");
        database(&target, "a");
        fs::write(target.join("timekeeper.db-wal"), b"stale").unwrap();
        fs::write(target.join("timekeeper.db-shm"), b"stale").unwrap();
        let snap_b = database(&base.join("b"), "b");

        install(&snap_b, &target).unwrap();

        assert!(!target.join("timekeeper.db-wal").exists());
        assert!(!target.join("timekeeper.db-shm").exists());
        assert_eq!(
            fingerprint(&target.join(DB_FILE)).unwrap(),
            fingerprint(&snap_b).unwrap()
        );
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn install_failing_before_rename_keeps_the_old_copy() {
        let base = scratch("fail");
        let target = base.join("target");
        database(&target, "a");
        let before = fingerprint(&target.join(DB_FILE)).unwrap();
        fs::write(target.join("timekeeper.db-wal"), b"keep").unwrap();
        fs::create_dir(target.join("timekeeper.db.handoff-new")).unwrap();
        let snap_b = database(&base.join("b"), "b");

        assert!(install(&snap_b, &target).is_err());

        assert_eq!(fingerprint(&target.join(DB_FILE)).unwrap(), before);
        assert_eq!(fs::read(target.join("timekeeper.db-wal")).unwrap(), b"keep");
        fs::remove_dir_all(base).ok();
    }
}
