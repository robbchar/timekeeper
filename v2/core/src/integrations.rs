//! Per-project integrations (Linear, GitHub): kinds and validated configs.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum IntegrationKind {
    Linear,
    Github,
}

impl IntegrationKind {
    pub const ALL: [Self; 2] = [Self::Linear, Self::Github];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Github => "github",
        }
    }
}

impl fmt::Display for IntegrationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Linear => "Linear",
            Self::Github => "GitHub",
        })
    }
}

impl rusqlite::ToSql for IntegrationKind {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(self.as_str().into())
    }
}

impl rusqlite::types::FromSql for IntegrationKind {
    fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        let s = v.as_str()?;
        Self::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| {
                rusqlite::types::FromSqlError::Other(
                    format!("unknown integration kind {s:?}").into(),
                )
            })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum IntegrationConfig {
    Linear { team_key: Option<String> },
    Github { owner: String, repos: Vec<String> },
}

impl IntegrationConfig {
    pub fn kind(&self) -> IntegrationKind {
        match self {
            Self::Linear { .. } => IntegrationKind::Linear,
            Self::Github { .. } => IntegrationKind::Github,
        }
    }

    pub fn empty(kind: IntegrationKind) -> Self {
        match kind {
            IntegrationKind::Linear => Self::Linear { team_key: None },
            IntegrationKind::Github => Self::Github {
                owner: String::new(),
                repos: Vec::new(),
            },
        }
    }

    /// The config as it is stored: trimmed, normalized, or an `Error::Invalid`.
    pub fn validated(self) -> Result<Self> {
        match self {
            Self::Linear { team_key } => Ok(Self::Linear {
                team_key: linear_team_key(team_key.as_deref())?,
            }),
            Self::Github { owner, repos } => {
                let owner = github_owner(&owner)?;
                let repos = github_repos(&owner, &repos)?;
                Ok(Self::Github { owner, repos })
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Integration {
    pub enabled: bool,
    pub config: IntegrationConfig,
}

impl Integration {
    pub fn kind(&self) -> IntegrationKind {
        self.config.kind()
    }
}

/// A Linear team key as stored: trimmed and uppercased, `None` when blank.
pub(crate) fn linear_team_key(key: Option<&str>) -> Result<Option<String>> {
    let key = key.unwrap_or_default().trim();
    if key.is_empty() {
        return Ok(None);
    }
    if !key.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(Error::Invalid(format!(
            "a Linear team key is letters and digits, like LABS (got {key:?})"
        )));
    }
    Ok(Some(key.to_ascii_uppercase()))
}

// 1-39 letters, digits and single hyphens, none at either end.
fn github_owner(owner: &str) -> Result<String> {
    let owner = owner.trim();
    let ok = (1..=39).contains(&owner.len())
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--");
    if !ok {
        return Err(Error::Invalid(format!(
            "a GitHub owner is the org or user name from its URL, like acme-co (got {owner:?})"
        )));
    }
    Ok(owner.to_string())
}

// Accepts `name` or `owner/name`; drops blanks and case-insensitive duplicates.
fn github_repos(owner: &str, repos: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for raw in repos {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let name = match raw.split_once('/') {
            Some((o, n)) if o.eq_ignore_ascii_case(owner) => n,
            _ => raw,
        };
        let ok = (1..=100).contains(&name.len())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
        if !ok {
            return Err(Error::Invalid(format!(
                "a repo is a name in {owner}, like web (got {raw:?})"
            )));
        }
        if !out.iter().any(|r| r.eq_ignore_ascii_case(name)) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}
