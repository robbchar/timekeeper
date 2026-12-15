//! Hand-off support: a content fingerprint that ignores file bytes and WAL state.

use crate::{Error, Result};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::path::Path;

/// A SHA-256 over a database's schema version, table definitions and rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(s: &str) -> Option<Fingerprint> {
        if s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        let mut bytes = [0u8; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Fingerprint(bytes))
    }
}

fn open_read_only(db: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}

fn feed_text(hasher: &mut Sha256, s: &str) {
    hasher.update((s.len() as u64).to_le_bytes());
    hasher.update(s.as_bytes());
}

fn feed_value(hasher: &mut Sha256, value: ValueRef<'_>) {
    match value {
        ValueRef::Null => hasher.update(b"N"),
        ValueRef::Integer(i) => {
            hasher.update(b"I");
            hasher.update(i.to_le_bytes());
        }
        ValueRef::Real(f) => {
            hasher.update(b"F");
            hasher.update(f.to_bits().to_le_bytes());
        }
        ValueRef::Text(t) => {
            hasher.update(b"T");
            hasher.update((t.len() as u64).to_le_bytes());
            hasher.update(t);
        }
        ValueRef::Blob(b) => {
            hasher.update(b"B");
            hasher.update((b.len() as u64).to_le_bytes());
            hasher.update(b);
        }
    }
}

/// Hashes the data in `db`, read-only: the same content gives the same fingerprint
/// whatever the file layout, row insertion order or WAL state.
pub fn fingerprint(db: &Path) -> Result<Fingerprint> {
    let conn = open_read_only(db)?;
    let mut hasher = Sha256::new();
    hasher.update(b"tk-fingerprint-v1");
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    hasher.update(version.to_le_bytes());

    let mut tables = conn.prepare(
        "SELECT name, sql FROM sqlite_schema \
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let tables: Vec<(String, Option<String>)> = tables
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;

    for (name, sql) in tables {
        feed_text(&mut hasher, &name);
        feed_text(&mut hasher, sql.as_deref().unwrap_or(""));
        let quoted = name.replace('"', "\"\"");
        let select = conn.prepare(&format!("SELECT * FROM \"{quoted}\""))?;
        let columns = select.column_count();
        let order = (1..=columns)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let mut rows = conn.prepare(&format!("SELECT * FROM \"{quoted}\" ORDER BY {order}"))?;
        let mut rows = rows.query([])?;
        while let Some(row) = rows.next()? {
            hasher.update(b"R");
            for i in 0..columns {
                feed_value(&mut hasher, row.get_ref(i)?);
            }
        }
    }
    Ok(Fingerprint(hasher.finalize().into()))
}

/// Whether the `projects` table of `db` holds any row.
pub fn has_projects(db: &Path) -> Result<bool> {
    let conn = open_read_only(db)?;
    conn.query_row("SELECT EXISTS (SELECT 1 FROM projects)", [], |r| r.get(0))
        .map_err(Error::from)
}

/// The Linux copy as seen at pull time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyState {
    pub fingerprint: Fingerprint,
    pub has_projects: bool,
}

/// What a login pull should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullAction {
    Nothing,
    InSync,
    TakeWindows,
    WindowsMissing,
    WindowsStale,
    Conflict,
}

/// Decides the login pull from fingerprints alone; `record` is the last synced state.
pub fn decide_pull(
    record: Option<&Fingerprint>,
    linux: Option<&CopyState>,
    windows: Option<&Fingerprint>,
) -> PullAction {
    // With no record, an empty Linux copy holds nothing worth protecting.
    let linux = linux
        .filter(|l| record.is_some() || l.has_projects)
        .map(|l| &l.fingerprint);
    match (linux, windows) {
        (Some(l), Some(w)) if l == w => PullAction::InSync,
        (_, None) if record.is_some() => PullAction::WindowsMissing,
        (_, None) => PullAction::Nothing,
        (None, Some(_)) => PullAction::TakeWindows,
        (Some(_), Some(_)) if record.is_none() => PullAction::Conflict,
        (Some(_), Some(w)) if record == Some(w) => PullAction::WindowsStale,
        (Some(l), Some(_)) if record == Some(l) => PullAction::TakeWindows,
        (Some(_), Some(_)) => PullAction::Conflict,
    }
}

/// Whether shutdown may overwrite the Windows copy with `snapshot`.
pub fn may_push(
    record: Option<&Fingerprint>,
    windows: Option<&Fingerprint>,
    snapshot: &Fingerprint,
) -> bool {
    match windows {
        None => true,
        Some(w) => w == snapshot || Some(w) == record,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A database at `dir/file` with the given setup SQL run on it.
    fn database(dir: &Path, file: &str, sql: &str) -> PathBuf {
        let path = dir.join(file);
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        path
    }

    const SETTINGS: &str = "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);";

    #[test]
    fn fingerprint_ignores_insertion_order() -> Result<()> {
        let dir = scratch("tk-fp-order");
        let one = database(
            &dir,
            "one.db",
            &format!("{SETTINGS} INSERT INTO settings VALUES ('a','1'); INSERT INTO settings VALUES ('b','2');"),
        );
        let two = database(
            &dir,
            "two.db",
            &format!("{SETTINGS} INSERT INTO settings VALUES ('b','2'); INSERT INTO settings VALUES ('a','1');"),
        );
        assert_eq!(fingerprint(&one)?, fingerprint(&two)?);
        std::fs::remove_dir_all(dir).ok();
        Ok(())
    }

    #[test]
    fn fingerprint_changes_with_any_value() -> Result<()> {
        let dir = scratch("tk-fp-value");
        let one = database(
            &dir,
            "one.db",
            &format!("{SETTINGS} INSERT INTO settings VALUES ('a','1');"),
        );
        let two = database(
            &dir,
            "two.db",
            &format!("{SETTINGS} INSERT INTO settings VALUES ('a','2');"),
        );
        assert_ne!(fingerprint(&one)?, fingerprint(&two)?);
        std::fs::remove_dir_all(dir).ok();
        Ok(())
    }

    #[test]
    fn fingerprint_tells_null_from_empty_text() -> Result<()> {
        let dir = scratch("tk-fp-null");
        let one = database(
            &dir,
            "one.db",
            "CREATE TABLE t(x); INSERT INTO t VALUES (NULL);",
        );
        let two = database(
            &dir,
            "two.db",
            "CREATE TABLE t(x); INSERT INTO t VALUES ('');",
        );
        assert_ne!(fingerprint(&one)?, fingerprint(&two)?);
        std::fs::remove_dir_all(dir).ok();
        Ok(())
    }

    #[test]
    fn fingerprint_changes_with_schema_version() -> Result<()> {
        let dir = scratch("tk-fp-version");
        let one = database(
            &dir,
            "one.db",
            &format!("{SETTINGS} PRAGMA user_version = 4;"),
        );
        let two = database(
            &dir,
            "two.db",
            &format!("{SETTINGS} PRAGMA user_version = 5;"),
        );
        assert_ne!(fingerprint(&one)?, fingerprint(&two)?);
        std::fs::remove_dir_all(dir).ok();
        Ok(())
    }

    #[test]
    fn fingerprint_hex_round_trips() -> Result<()> {
        let dir = scratch("tk-fp-hex");
        let db = database(&dir, "one.db", SETTINGS);
        let f = fingerprint(&db)?;
        assert_eq!(f.to_hex().len(), 64);
        assert_eq!(Fingerprint::from_hex(&f.to_hex()), Some(f.clone()));
        assert_eq!(Fingerprint::from_hex("zz"), None);
        assert_eq!(Fingerprint::from_hex(&f.to_hex()[..10]), None);
        std::fs::remove_dir_all(dir).ok();
        Ok(())
    }

    #[test]
    fn fingerprint_from_hex_rejects_signs_and_uppercase() {
        let signed = format!("+{}", "a".repeat(63));
        assert_eq!(Fingerprint::from_hex(&signed), None);
        let upper = "AB".repeat(32);
        assert_eq!(Fingerprint::from_hex(&upper), None);
        assert!(Fingerprint::from_hex(&"ab".repeat(32)).is_some());
    }

    fn fp(b: u8) -> Fingerprint {
        Fingerprint([b; 32])
    }

    fn lin(b: u8, has_projects: bool) -> CopyState {
        CopyState {
            fingerprint: fp(b),
            has_projects,
        }
    }

    #[test]
    fn pull_rules() {
        use PullAction::*;
        let cases = [
            (
                "in_sync_when_both_copies_match",
                decide_pull(Some(&fp(1)), Some(&lin(2, true)), Some(&fp(2))),
                InSync,
            ),
            (
                "nothing_on_first_run_with_only_a_linux_copy",
                decide_pull(None, Some(&lin(1, true)), None),
                Nothing,
            ),
            (
                "takes_windows_on_first_run_with_only_a_windows_copy",
                decide_pull(None, None, Some(&fp(1))),
                TakeWindows,
            ),
            (
                "takes_windows_on_first_run_when_linux_has_no_projects",
                decide_pull(None, Some(&lin(1, false)), Some(&fp(2))),
                TakeWindows,
            ),
            (
                "conflict_on_first_run_with_two_different_copies",
                decide_pull(None, Some(&lin(1, true)), Some(&fp(2))),
                Conflict,
            ),
            (
                "takes_windows_when_only_windows_changed",
                decide_pull(Some(&fp(1)), Some(&lin(1, true)), Some(&fp(2))),
                TakeWindows,
            ),
            (
                "windows_stale_when_only_linux_changed",
                decide_pull(Some(&fp(1)), Some(&lin(2, true)), Some(&fp(1))),
                WindowsStale,
            ),
            (
                "conflict_when_both_changed",
                decide_pull(Some(&fp(1)), Some(&lin(2, true)), Some(&fp(3))),
                Conflict,
            ),
            (
                "windows_missing_after_a_push",
                decide_pull(Some(&fp(1)), Some(&lin(1, true)), None),
                WindowsMissing,
            ),
            (
                "empty_linux_rule_is_first_run_only",
                decide_pull(Some(&fp(1)), Some(&lin(2, false)), Some(&fp(1))),
                WindowsStale,
            ),
        ];
        for (name, got, want) in cases {
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn push_rules() {
        assert!(may_push(Some(&fp(1)), None, &fp(2)), "windows absent");
        assert!(
            may_push(Some(&fp(1)), Some(&fp(1)), &fp(2)),
            "unchanged since record"
        );
        assert!(may_push(None, Some(&fp(2)), &fp(2)), "already matches");
        assert!(
            !may_push(Some(&fp(1)), Some(&fp(3)), &fp(2)),
            "windows changed"
        );
        assert!(
            !may_push(None, Some(&fp(3)), &fp(2)),
            "first run, different copy"
        );
    }

    #[test]
    fn has_projects_only_after_one_is_created() -> Result<()> {
        let dir = scratch("tk-fp-projects");
        let path = dir.join("tk.db");
        let store = Store::open(&path)?;
        assert!(!has_projects(&path)?);
        store.create_project("P", chrono::Utc::now())?;
        assert!(has_projects(&path)?);
        std::fs::remove_dir_all(dir).ok();
        Ok(())
    }
}
