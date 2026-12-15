//! Per-project credentials for each integration kind, and the move off the old app-wide key.
//! The secret goes to the integration and the keychain; the UI only sees a four-character hint.

use crate::github::{self, GitHubApi};
use crate::keychain::{integration_user, legacy_linear_user, SecretStore, Vault};
use crate::linear::{self, LinearApi};
use serde::Serialize;
use timekeeper_core::{IntegrationConfig, IntegrationKind, Project};

const NO_OWNER: &str = "Set the GitHub owner first.";
const EMPTY_TOKEN: &str = "Paste a GitHub token first.";

#[derive(Debug, Serialize, PartialEq)]
pub struct KeyStatus {
    pub hint: String,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    pub hint: String,
    /// Who the credential belongs to: the Linear user's name or the GitHub login.
    pub account: String,
    pub expires: Option<String>,
    pub warning: Option<String>,
}

pub fn credential_status(
    vault: &impl Vault,
    project_id: i64,
    kind: IntegrationKind,
) -> Result<Option<KeyStatus>, String> {
    let entry = vault.entry(&integration_user(project_id, kind));
    Ok(entry.get()?.map(|secret| KeyStatus {
        hint: linear::hint(&secret),
    }))
}

/// The GitHub owner and repos the project has configured, once an owner is set.
fn github_scope(project: &Project) -> Result<(String, Vec<String>), String> {
    project
        .integrations
        .iter()
        .find_map(|i| match &i.config {
            IntegrationConfig::Github { owner, repos } if !owner.trim().is_empty() => {
                Some((owner.clone(), repos.clone()))
            }
            _ => None,
        })
        .ok_or_else(|| NO_OWNER.to_owned())
}

/// Stores `secret` for the project's `kind` only once the service accepts it.
pub async fn save_credential(
    vault: &impl Vault,
    project: &Project,
    kind: IntegrationKind,
    secret: &str,
    linear_api: &impl LinearApi,
    github_api: &impl GitHubApi,
) -> Result<Connected, String> {
    let entry = vault.entry(&integration_user(project.id, kind));
    match kind {
        IntegrationKind::Linear => {
            let saved = linear::save_key(&entry, linear_api, secret).await?;
            Ok(Connected {
                hint: saved.hint,
                account: saved.viewer,
                expires: None,
                warning: None,
            })
        }
        IntegrationKind::Github => {
            let (owner, repos) = github_scope(project)?;
            let token = secret.trim();
            if token.is_empty() {
                return Err(EMPTY_TOKEN.into());
            }
            // Before GitHub sees the token, so it never leaves the machine when it can't be kept.
            entry.writable()?;
            let verified = github_api
                .verify(token, &owner, &repos)
                .await
                .map_err(|e| e.to_string())?;
            entry.set(token)?;
            Ok(Connected {
                hint: linear::hint(token),
                account: verified.login,
                expires: verified.expires,
                warning: verified.warning,
            })
        }
    }
}

/// Re-checks the stored secret against the service.
pub async fn test_credential(
    vault: &impl Vault,
    project: &Project,
    kind: IntegrationKind,
    linear_api: &impl LinearApi,
    github_api: &impl GitHubApi,
) -> Result<Connected, String> {
    let entry = vault.entry(&integration_user(project.id, kind));
    match kind {
        IntegrationKind::Linear => {
            let account = linear::test_connection(&entry, linear_api).await?;
            let hint = entry.get()?.map(|k| linear::hint(&k)).unwrap_or_default();
            Ok(Connected {
                hint,
                account,
                expires: None,
                warning: None,
            })
        }
        IntegrationKind::Github => {
            let (owner, repos) = github_scope(project)?;
            let token = entry.get()?.ok_or(github::NO_TOKEN)?;
            let verified = github_api
                .verify(&token, &owner, &repos)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Connected {
                hint: linear::hint(&token),
                account: verified.login,
                expires: verified.expires,
                warning: verified.warning,
            })
        }
    }
}

/// Removing a credential that isn't there succeeds.
pub fn remove_credential(
    vault: &impl Vault,
    project_id: i64,
    kind: IntegrationKind,
) -> Result<(), String> {
    vault.entry(&integration_user(project_id, kind)).delete()
}

/// Clears any credential left under this (project, kind), then runs `add`; a failed clear skips it.
/// Entries outlive the database, so a reused project id must not inherit another's secret.
pub fn add_with_fresh_credential<T>(
    vault: &impl Vault,
    project_id: i64,
    kind: IntegrationKind,
    add: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    remove_credential(vault, project_id, kind)?;
    add()
}

/// Copies the old app-wide Linear key to each Linear project that has none, then deletes it.
/// Any failure leaves the old key in place; the move is retried next launch. Returns the copies made.
pub fn move_legacy_linear_key(
    vault: &impl Vault,
    linear_projects: &[i64],
) -> Result<usize, String> {
    if linear_projects.is_empty() {
        return Ok(0);
    }
    let legacy = vault.entry(legacy_linear_user());
    let Some(key) = legacy.get()? else {
        return Ok(0);
    };
    let mut copied = 0;
    for &id in linear_projects {
        let entry = vault.entry(&integration_user(id, IntegrationKind::Linear));
        if entry.get()?.is_none() {
            entry.set(&key)?;
            copied += 1;
        }
    }
    legacy.delete()?;
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::Ticket;
    use crate::github::{GitHubActivity, GitHubError, PrQuery, Verified};
    use crate::keychain::fakes::FakeVault;
    use crate::linear::{Activity, ActivityQuery, LinearError};
    use std::sync::Mutex;
    use tauri::async_runtime::block_on;
    use timekeeper_core::Integration;

    struct FakeLinear;

    impl LinearApi for FakeLinear {
        async fn viewer(&self, _key: &str) -> Result<String, LinearError> {
            Ok("Robb".into())
        }
        async fn activity(
            &self,
            _key: &str,
            _query: &ActivityQuery,
        ) -> Result<Activity, LinearError> {
            Ok(Activity::default())
        }
        async fn tickets_by_key(
            &self,
            _key: &str,
            _keys: &[String],
        ) -> Result<Vec<Ticket>, LinearError> {
            Ok(Vec::new())
        }
    }

    struct FakeGitHub {
        verify: Result<Verified, GitHubError>,
        asked: Mutex<Vec<String>>,
    }

    impl FakeGitHub {
        fn replying(verify: Result<Verified, GitHubError>) -> Self {
            Self {
                verify,
                asked: Mutex::default(),
            }
        }
        fn ok() -> Self {
            Self::replying(Ok(Verified {
                login: "robb".into(),
                expires: Some("2027-01-01 00:00:00 UTC".into()),
                warning: Some("heads up".into()),
            }))
        }
    }

    impl GitHubApi for FakeGitHub {
        async fn verify(
            &self,
            token: &str,
            _owner: &str,
            _repos: &[String],
        ) -> Result<Verified, GitHubError> {
            self.asked.lock().unwrap().push(token.into());
            self.verify.clone()
        }
        async fn activity(
            &self,
            _token: &str,
            _query: &PrQuery,
        ) -> Result<GitHubActivity, GitHubError> {
            Ok(GitHubActivity::default())
        }
    }

    fn project(id: i64, owner: &str) -> Project {
        Project {
            id,
            name: "P".into(),
            color: None,
            archived: false,
            integrations: vec![Integration {
                enabled: true,
                config: IntegrationConfig::Github {
                    owner: owner.into(),
                    repos: vec![],
                },
            }],
            rounding_minutes: None,
            rounding_mode: Default::default(),
        }
    }

    fn user(id: i64, kind: IntegrationKind) -> String {
        integration_user(id, kind)
    }

    #[test]
    fn credentials_are_per_project_and_kind() {
        let vault = FakeVault::default();
        let p1 = project(1, "acme");
        block_on(save_credential(
            &vault,
            &p1,
            IntegrationKind::Linear,
            "lin_api_abcd1234",
            &FakeLinear,
            &FakeGitHub::ok(),
        ))
        .unwrap();
        let status = |id, kind| credential_status(&vault, id, kind).unwrap();
        assert_eq!(
            status(1, IntegrationKind::Linear),
            Some(KeyStatus {
                hint: "1234".into()
            })
        );
        assert_eq!(status(2, IntegrationKind::Linear), None);
        assert_eq!(status(1, IntegrationKind::Github), None);
    }

    #[test]
    fn github_save_needs_an_owner_first() {
        let vault = FakeVault::default();
        let api = FakeGitHub::ok();
        let err = block_on(save_credential(
            &vault,
            &project(1, ""),
            IntegrationKind::Github,
            "github_pat_x",
            &FakeLinear,
            &api,
        ))
        .unwrap_err();
        assert_eq!(err, "Set the GitHub owner first.");
        assert!(api.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn github_save_verifies_before_storing() {
        let vault = FakeVault::default();
        let p = project(1, "acme");
        let refused = FakeGitHub::replying(Err(GitHubError::NotVisible {
            owner: "acme".into(),
            repo: None,
        }));
        let err = block_on(save_credential(
            &vault,
            &p,
            IntegrationKind::Github,
            "github_pat_abcd",
            &FakeLinear,
            &refused,
        ))
        .unwrap_err();
        assert!(err.contains("can't see acme"), "{err}");
        assert_eq!(vault.read(&user(1, IntegrationKind::Github)), None);

        let connected = block_on(save_credential(
            &vault,
            &p,
            IntegrationKind::Github,
            "  github_pat_abcd\n",
            &FakeLinear,
            &FakeGitHub::ok(),
        ))
        .unwrap();
        assert_eq!(
            connected,
            Connected {
                hint: "abcd".into(),
                account: "robb".into(),
                expires: Some("2027-01-01 00:00:00 UTC".into()),
                warning: Some("heads up".into()),
            }
        );
        assert_eq!(
            vault.read(&user(1, IntegrationKind::Github)).as_deref(),
            Some("github_pat_abcd")
        );
    }

    #[test]
    fn test_credential_checks_the_stored_secret() {
        let vault = FakeVault::default();
        let p = project(1, "acme");
        let api = FakeGitHub::ok();
        let missing = block_on(test_credential(
            &vault,
            &p,
            IntegrationKind::Github,
            &FakeLinear,
            &api,
        ));
        assert_eq!(missing, Err("No GitHub token is saved.".into()));
        vault.put(&user(1, IntegrationKind::Github), "github_pat_wxyz");
        let connected = block_on(test_credential(
            &vault,
            &p,
            IntegrationKind::Github,
            &FakeLinear,
            &api,
        ))
        .unwrap();
        assert_eq!(connected.hint, "wxyz");
        assert_eq!(*api.asked.lock().unwrap(), ["github_pat_wxyz"]);
    }

    #[test]
    fn remove_credential_deletes_only_that_entry() {
        let vault = FakeVault::default();
        vault.put(&user(1, IntegrationKind::Linear), "a");
        vault.put(&user(1, IntegrationKind::Github), "b");
        remove_credential(&vault, 1, IntegrationKind::Linear).unwrap();
        assert_eq!(vault.read(&user(1, IntegrationKind::Linear)), None);
        assert_eq!(
            vault.read(&user(1, IntegrationKind::Github)).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn adding_clears_a_stale_credential_and_leaves_others() {
        let vault = FakeVault::default();
        vault.put(&user(1, IntegrationKind::Linear), "stale");
        vault.put(&user(1, IntegrationKind::Github), "b");
        vault.put(&user(2, IntegrationKind::Linear), "c");
        let added = add_with_fresh_credential(&vault, 1, IntegrationKind::Linear, || Ok(7));
        assert_eq!(added, Ok(7));
        assert_eq!(vault.read(&user(1, IntegrationKind::Linear)), None);
        assert_eq!(
            vault.read(&user(1, IntegrationKind::Github)).as_deref(),
            Some("b")
        );
        assert_eq!(
            vault.read(&user(2, IntegrationKind::Linear)).as_deref(),
            Some("c")
        );
    }

    #[test]
    fn legacy_move_copies_then_deletes() {
        let vault = FakeVault::default();
        vault.put(legacy_linear_user(), "lin_api_x");
        assert_eq!(move_legacy_linear_key(&vault, &[1, 2]), Ok(2));
        for id in [1, 2] {
            assert_eq!(
                vault.read(&user(id, IntegrationKind::Linear)).as_deref(),
                Some("lin_api_x")
            );
        }
        assert_eq!(vault.read(legacy_linear_user()), None);
    }

    #[test]
    fn legacy_move_is_idempotent_and_keeps_existing_entries() {
        let vault = FakeVault::default();
        vault.put(legacy_linear_user(), "lin_api_x");
        vault.put(&user(1, IntegrationKind::Linear), "other");
        assert_eq!(move_legacy_linear_key(&vault, &[1, 2]), Ok(1));
        assert_eq!(
            vault.read(&user(1, IntegrationKind::Linear)).as_deref(),
            Some("other")
        );
        assert_eq!(move_legacy_linear_key(&vault, &[1, 2]), Ok(0));
    }

    #[test]
    fn legacy_move_without_linear_projects_leaves_the_key() {
        let vault = FakeVault::default();
        vault.put(legacy_linear_user(), "lin_api_x");
        assert_eq!(move_legacy_linear_key(&vault, &[]), Ok(0));
        assert_eq!(
            vault.read(legacy_linear_user()).as_deref(),
            Some("lin_api_x")
        );
    }

    #[test]
    fn legacy_move_keeps_the_old_key_when_a_copy_fails() {
        let vault = FakeVault::default();
        vault.put(legacy_linear_user(), "lin_api_x");
        vault.fail_set_for(&user(2, IntegrationKind::Linear));
        assert!(move_legacy_linear_key(&vault, &[1, 2]).is_err());
        assert_eq!(
            vault.read(legacy_linear_user()).as_deref(),
            Some("lin_api_x")
        );
    }
}
