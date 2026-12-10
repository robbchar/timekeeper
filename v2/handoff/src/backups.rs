//! Copies of a database taken before a hand-off replaces it.

use crate::{Result, Side};
use std::fs;
use std::path::{Path, PathBuf};

pub const BACKUP_PREFIX: &str = "timekeeper-before-handoff-";
pub const BACKUPS_KEPT: usize = 30;

/// Copies `snapshot` to `<prefix><stamp>-<side>.db`, then prunes to the newest `BACKUPS_KEPT`.
pub fn back_up(
    snapshot: &Path,
    backups_dir: &Path,
    stamp: &str,
    replaced: Side,
) -> Result<PathBuf> {
    fs::create_dir_all(backups_dir)?;
    let path = backups_dir.join(format!("{BACKUP_PREFIX}{stamp}-{replaced}.db"));
    fs::copy(snapshot, &path)?;
    let mut ours: Vec<String> = fs::read_dir(backups_dir)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with(BACKUP_PREFIX) && n.ends_with(".db"))
        .collect();
    ours.sort();
    let excess = ours.len().saturating_sub(BACKUPS_KEPT);
    for name in &ours[..excess] {
        fs::remove_file(backups_dir.join(name))?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Side;
    use std::fs;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tkh-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn count_with_prefix(dir: &std::path::Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(BACKUP_PREFIX)
            })
            .count()
    }

    #[test]
    fn back_up_names_by_stamp_and_side() {
        let base = scratch("bname");
        let snap = base.join("snap.db");
        fs::write(&snap, b"data").unwrap();
        let dir = base.join("backups");
        let p = back_up(&snap, &dir, "2026-12-09_120000.000", Side::Linux).unwrap();
        assert_eq!(
            p.file_name().unwrap(),
            "timekeeper-before-handoff-2026-12-09_120000.000-linux.db"
        );
        assert_eq!(fs::read(&p).unwrap(), fs::read(&snap).unwrap());
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn back_up_keeps_its_newest_30() {
        let base = scratch("bprune");
        let snap = base.join("snap.db");
        fs::write(&snap, b"data").unwrap();
        let dir = base.join("backups");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..31 {
            fs::write(
                dir.join(format!(
                    "{BACKUP_PREFIX}2026-11-{:02}_000000.000-linux.db",
                    i + 1
                )),
                b"old",
            )
            .unwrap();
        }
        fs::write(dir.join("timekeeper-auto-2026-12-01.db"), b"auto").unwrap();
        back_up(&snap, &dir, "2026-12-09_120000.000", Side::Windows).unwrap();
        assert_eq!(count_with_prefix(&dir), 30);
        let oldest = dir.join(format!("{BACKUP_PREFIX}2026-11-01_000000.000-linux.db"));
        assert!(!oldest.exists());
        assert!(dir.join("timekeeper-auto-2026-12-01.db").exists());
        fs::remove_dir_all(base).ok();
    }
}
