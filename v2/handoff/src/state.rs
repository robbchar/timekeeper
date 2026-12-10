//! The record of the last hand-off's fingerprint, and the notice shown after login.

use crate::{Error, Result};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use timekeeper_core::handoff::Fingerprint;

const RECORD: &str = "record";
const NOTICE: &str = "notice";

fn read(state_dir: &Path, name: &str) -> Result<Option<String>> {
    match fs::read_to_string(state_dir.join(name)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Writes to `<name>.tmp`, then renames over `<name>`.
fn write(state_dir: &Path, name: &str, text: &str) -> Result<()> {
    fs::create_dir_all(state_dir)?;
    let tmp = state_dir.join(format!("{name}.tmp"));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, state_dir.join(name))?;
    Ok(())
}

/// The fingerprint both sides last agreed on; missing or unparseable is `None`.
pub fn read_record(state_dir: &Path) -> Result<Option<Fingerprint>> {
    match read(state_dir, RECORD) {
        Ok(text) => Ok(text.and_then(|t| Fingerprint::from_hex(t.trim()))),
        // Not UTF-8 is as garbled as invalid hex.
        Err(Error::Io(e)) if e.kind() == ErrorKind::InvalidData => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn write_record(state_dir: &Path, fingerprint: &Fingerprint) -> Result<()> {
    write(state_dir, RECORD, &format!("{}\n", fingerprint.to_hex()))
}

pub fn read_notice(state_dir: &Path) -> Result<Option<String>> {
    read(state_dir, NOTICE)
}

pub fn write_notice(state_dir: &Path, text: &str) -> Result<()> {
    write(state_dir, NOTICE, text)
}

pub fn clear_notice(state_dir: &Path) -> Result<()> {
    match fs::remove_file(state_dir.join(NOTICE)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use timekeeper_core::handoff::{fingerprint, Fingerprint};
    use timekeeper_core::{Store, DB_FILE};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tkh-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn a_fingerprint(dir: &std::path::Path) -> Fingerprint {
        let db = dir.join(DB_FILE);
        Store::open(&db).unwrap();
        fingerprint(&db).unwrap()
    }

    #[test]
    fn record_round_trips() {
        let base = scratch("rec");
        let d = base.join("state");
        let f = a_fingerprint(&base);
        write_record(&d, &f).unwrap();
        assert_eq!(read_record(&d).unwrap(), Some(f));
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn missing_record_is_none() {
        let base = scratch("norec");
        assert_eq!(read_record(&base.join("nope")).unwrap(), None);
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn garbled_record_is_none() {
        let base = scratch("badrec");
        fs::write(base.join("record"), "not hex").unwrap();
        assert_eq!(read_record(&base).unwrap(), None);
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn non_utf8_record_is_none() {
        let base = scratch("utf8rec");
        fs::write(base.join("record"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
        assert_eq!(read_record(&base).unwrap(), None);
        fs::remove_dir_all(base).ok();
    }

    #[test]
    fn notice_round_trips_and_clears() {
        let base = scratch("notice");
        let d = base.join("state");
        assert_eq!(read_notice(&d).unwrap(), None);
        write_notice(&d, "x").unwrap();
        assert_eq!(read_notice(&d).unwrap(), Some("x".into()));
        clear_notice(&d).unwrap();
        assert_eq!(read_notice(&d).unwrap(), None);
        clear_notice(&d).unwrap();
        fs::remove_dir_all(base).ok();
    }
}
