//! Per-project integrations (Linear, GitHub): kinds and validated configs.

use crate::{Error, Project, Result, Store};
use rusqlite::{params, OptionalExtension};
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

impl Store {
    /// The project's integrations in insertion order; a corrupt row names the project.
    pub(crate) fn integrations_of(&self, project: &Project) -> Result<Vec<Integration>> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, enabled, config FROM project_integrations
             WHERE project_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map([project.id], |r| {
            Ok((
                r.get::<_, IntegrationKind>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (kind, enabled, json) = row.map_err(|e| corrupt(project, &e))?;
            let config: IntegrationConfig =
                serde_json::from_str(&json).map_err(|e| corrupt(project, &e))?;
            if config.kind() != kind {
                return Err(corrupt(project, &"config does not match its kind"));
            }
            out.push(Integration { enabled, config });
        }
        Ok(out)
    }

    /// Adds `kind` to a project, enabled and unconfigured.
    pub fn add_integration(&self, project_id: i64, kind: IntegrationKind) -> Result<Integration> {
        self.project_name(project_id)?;
        let config = IntegrationConfig::empty(kind);
        let json = serde_json::to_string(&config)
            .map_err(|e| Error::Invalid(format!("integration config: {e}")))?;
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO project_integrations (project_id, kind, enabled, config)
             VALUES (?1, ?2, 1, ?3)",
            params![project_id, kind, json],
        )?;
        if added == 0 {
            return Err(Error::Invalid(format!(
                "project {project_id} already has a {kind} integration"
            )));
        }
        Ok(Integration {
            enabled: true,
            config,
        })
    }

    pub fn set_integration_enabled(
        &self,
        project_id: i64,
        kind: IntegrationKind,
        enabled: bool,
    ) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE project_integrations SET enabled = ?3 WHERE project_id = ?1 AND kind = ?2",
            params![project_id, kind, enabled],
        )?;
        self.require_integration(project_id, kind, changed)
    }

    /// Validates and stores `config`, returning it as stored.
    pub fn set_integration_config(
        &self,
        project_id: i64,
        config: IntegrationConfig,
    ) -> Result<IntegrationConfig> {
        let config = config.validated()?;
        let json = serde_json::to_string(&config)
            .map_err(|e| Error::Invalid(format!("integration config: {e}")))?;
        let changed = self.conn.execute(
            "UPDATE project_integrations SET config = ?3 WHERE project_id = ?1 AND kind = ?2",
            params![project_id, config.kind(), json],
        )?;
        self.require_integration(project_id, config.kind(), changed)?;
        Ok(config)
    }

    pub fn remove_integration(&self, project_id: i64, kind: IntegrationKind) -> Result<()> {
        let changed = self.conn.execute(
            "DELETE FROM project_integrations WHERE project_id = ?1 AND kind = ?2",
            params![project_id, kind],
        )?;
        self.require_integration(project_id, kind, changed)
    }

    // Zero rows changed: the project is missing, or just lacks this integration.
    fn require_integration(
        &self,
        project_id: i64,
        kind: IntegrationKind,
        changed: usize,
    ) -> Result<()> {
        if changed > 0 {
            return Ok(());
        }
        self.conn
            .query_row("SELECT 1 FROM projects WHERE id = ?1", [project_id], |_| {
                Ok(())
            })
            .optional()?
            .ok_or(Error::ProjectNotFound(project_id))?;
        Err(Error::IntegrationNotFound(project_id, kind))
    }
}

fn corrupt(project: &Project, cause: &dyn fmt::Display) -> Error {
    Error::Invalid(format!(
        "project {:?} has an unreadable integration: {cause}",
        project.name
    ))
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
