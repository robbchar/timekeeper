//! Lines suggested for a day's notes, merged from every integration the project has turned on.
//! A source that fails becomes a notice; the others still contribute their lines.

use crate::evidence;
use crate::github::{self, GitHubApi, PrQuery};
use crate::keychain::{integration_user, Vault};
use crate::linear::{self, ActivityQuery, LinearApi};
use chrono::{DateTime, Utc};
use futures_util::future::join;
use serde::Serialize;
use timekeeper_core::{IntegrationConfig, IntegrationKind, Project};

/// Shown beside the button, never added to the notes.
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub source: IntegrationKind,
    pub message: String,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Suggested {
    pub lines: Vec<String>,
    pub notices: Vec<Notice>,
}

const NO_OWNER: &str = "Set the GitHub owner in Settings.";

/// Suggestions for `project` from `start` (inclusive) to `end` (exclusive); never fails.
pub async fn suggest(
    project: &Project,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    vault: &impl Vault,
    linear_api: &impl LinearApi,
    github_api: &impl GitHubApi,
) -> Suggested {
    let linear_team = project.integrations.iter().find_map(|i| match &i.config {
        IntegrationConfig::Linear { team_key } if i.enabled => Some(team_key.clone()),
        _ => None,
    });
    let lookup_team = linear_team.clone().flatten();
    let github_scope = project.integrations.iter().find_map(|i| match &i.config {
        IntegrationConfig::Github { owner, repos } if i.enabled => {
            Some((owner.trim().to_owned(), repos.clone()))
        }
        _ => None,
    });

    let linear_found = async {
        let team_key = linear_team?;
        let secrets = vault.entry(&integration_user(project.id, IntegrationKind::Linear));
        let query = ActivityQuery {
            start,
            end,
            team_key,
        };
        Some(linear::fetch(&secrets, linear_api, &query).await)
    };
    let github_found = async {
        let (owner, repos) = github_scope?;
        if owner.is_empty() {
            return Some(Err(NO_OWNER.to_owned()));
        }
        let secrets = vault.entry(&integration_user(project.id, IntegrationKind::Github));
        let query = PrQuery {
            start,
            end,
            owner,
            repos,
        };
        Some(github::fetch(&secrets, github_api, &query).await)
    };
    let (linear_found, github_found) = join(linear_found, github_found).await;

    let mut notices = Vec::new();
    let mut note = |source, notice: Option<String>| {
        notices.extend(notice.map(|message| Notice { source, message }));
    };
    let mut tickets = Vec::new();
    let mut linear_ok = false;
    match linear_found {
        Some(Ok(found)) => {
            tickets = found.tickets;
            linear_ok = true;
            note(IntegrationKind::Linear, found.notice);
        }
        Some(Err(message)) => note(IntegrationKind::Linear, Some(message)),
        None => {}
    }
    let mut prs = Vec::new();
    match github_found {
        Some(Ok(found)) => {
            prs = found.prs;
            note(IntegrationKind::Github, found.notice);
        }
        Some(Err(message)) => note(IntegrationKind::Github, Some(message)),
        None => {}
    }
    // Linear only reports tickets I touched there; fetch the ones my worked PRs name.
    if linear_ok {
        let keys = evidence::keys_named_by_worked_prs(&tickets, &prs, lookup_team.as_deref());
        let secrets = vault.entry(&integration_user(project.id, IntegrationKind::Linear));
        match linear::fetch_tickets(&secrets, linear_api, &keys).await {
            Ok(found) => tickets.extend(found),
            Err(message) => note(IntegrationKind::Linear, Some(message)),
        }
    }
    Suggested {
        lines: evidence::notes_lines(&tickets, &prs),
        notices,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{PrActivity, PrRef, Role, Ticket};
    use crate::github::{GitHubActivity, GitHubError, Verified};
    use crate::keychain::fakes::FakeVault;
    use crate::linear::{Activity, IssueActivity, LinearError};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use tauri::async_runtime::block_on;
    use timekeeper_core::Integration;

    /// Pending once, then ready.
    struct YieldNow(bool);

    impl Future for YieldNow {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.0 {
                return Poll::Ready(());
            }
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }

    /// Two callers meet here; a caller that waits too long gives up instead of hanging.
    #[derive(Default, Clone)]
    struct Rendezvous(Arc<AtomicUsize>);

    impl Rendezvous {
        async fn meet(&self) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst);
            for _ in 0..100 {
                if self.0.load(Ordering::SeqCst) >= 2 {
                    return true;
                }
                YieldNow(false).await;
            }
            false
        }
    }

    /// Records each activity query; answers with one commented issue, or `failure`.
    #[derive(Default)]
    struct FakeLinear {
        asked: Mutex<Vec<ActivityQuery>>,
        failure: Option<LinearError>,
        meet: Option<Rendezvous>,
        /// What the key lookup answers with, or its failure.
        found: Vec<Ticket>,
        lookup_failure: Option<LinearError>,
        looked_up: Mutex<Vec<Vec<String>>>,
        /// Reports no activity at all.
        quiet: bool,
    }

    impl FakeLinear {
        fn without_activity() -> Self {
            Self {
                quiet: true,
                ..Self::default()
            }
        }
    }

    impl LinearApi for FakeLinear {
        async fn viewer(&self, _key: &str) -> Result<String, LinearError> {
            unreachable!("suggest never asks for the viewer")
        }
        async fn activity(
            &self,
            _key: &str,
            query: &ActivityQuery,
        ) -> Result<Activity, LinearError> {
            self.asked.lock().unwrap().push(query.clone());
            if let Some(meet) = &self.meet {
                if !meet.meet().await {
                    return Err(LinearError::Linear("ran sequentially".into()));
                }
            }
            if let Some(e) = &self.failure {
                return Err(e.clone());
            }
            if self.quiet {
                return Ok(Activity::default());
            }
            Ok(Activity {
                issues: vec![IssueActivity {
                    identifier: "LABS-1".into(),
                    commented: true,
                    label: Some("access".into()),
                    ..IssueActivity::default()
                }],
                truncated: false,
            })
        }
        async fn tickets_by_key(
            &self,
            _key: &str,
            keys: &[String],
        ) -> Result<Vec<Ticket>, LinearError> {
            self.looked_up.lock().unwrap().push(keys.to_vec());
            match &self.lookup_failure {
                Some(e) => Err(e.clone()),
                None => Ok(self.found.clone()),
            }
        }
    }

    /// Records each PR query; answers with `prs`, or `failure`.
    #[derive(Default)]
    struct FakeGitHub {
        asked: Mutex<Vec<PrQuery>>,
        prs: Vec<PrActivity>,
        failure: Option<GitHubError>,
        meet: Option<Rendezvous>,
    }

    impl GitHubApi for FakeGitHub {
        async fn verify(
            &self,
            _token: &str,
            _owner: &str,
            _repos: &[String],
        ) -> Result<Verified, GitHubError> {
            unreachable!("suggest never verifies")
        }
        async fn activity(
            &self,
            _token: &str,
            query: &PrQuery,
        ) -> Result<GitHubActivity, GitHubError> {
            self.asked.lock().unwrap().push(query.clone());
            if let Some(meet) = &self.meet {
                if !meet.meet().await {
                    return Err(GitHubError::GitHub("ran sequentially".into()));
                }
            }
            if let Some(e) = &self.failure {
                return Err(e.clone());
            }
            Ok(GitHubActivity {
                prs: self.prs.clone(),
                truncated: false,
                private_visible: true,
            })
        }
    }

    fn pr(number: u64, title: &str, role: Role) -> PrActivity {
        PrActivity {
            pr: PrRef {
                owner: "acme".into(),
                repo: "web".into(),
                number,
            },
            title: title.into(),
            head_branch: "feature".into(),
            role,
        }
    }

    fn project(linear: bool, github: bool, owner: &str) -> Project {
        Project {
            id: 1,
            name: "Labs".into(),
            color: None,
            archived: false,
            integrations: vec![
                Integration {
                    enabled: linear,
                    config: IntegrationConfig::Linear {
                        team_key: Some("LABS".into()),
                    },
                },
                Integration {
                    enabled: github,
                    config: IntegrationConfig::Github {
                        owner: owner.into(),
                        repos: vec!["web".into()],
                    },
                },
            ],
            rounding_minutes: None,
            rounding_mode: Default::default(),
        }
    }

    fn vault() -> FakeVault {
        let vault = FakeVault::default();
        for kind in [IntegrationKind::Linear, IntegrationKind::Github] {
            vault.put(&integration_user(1, kind), "secret");
        }
        vault
    }

    fn range() -> (DateTime<Utc>, DateTime<Utc>) {
        (
            "2026-10-16T04:00:00Z".parse().unwrap(),
            "2026-10-17T04:00:00Z".parse().unwrap(),
        )
    }

    fn run(project: &Project, linear: &FakeLinear, github: &FakeGitHub) -> Suggested {
        let (start, end) = range();
        block_on(suggest(project, start, end, &vault(), linear, github))
    }

    #[test]
    fn merges_linear_and_github() {
        let github = FakeGitHub {
            prs: vec![pr(302, "Review web", Role::Reviewed)],
            ..Default::default()
        };
        let linear = FakeLinear::default();
        let got = run(&project(true, true, "acme"), &linear, &github);
        assert_eq!(
            got,
            Suggested {
                lines: vec!["access (LABS-1)".into(), "review (PR 302)".into()],
                notices: vec![],
            }
        );
        let (start, end) = range();
        assert_eq!(
            *linear.asked.lock().unwrap(),
            [ActivityQuery {
                start,
                end,
                team_key: Some("LABS".into())
            }]
        );
        assert_eq!(
            *github.asked.lock().unwrap(),
            [PrQuery {
                start,
                end,
                owner: "acme".into(),
                repos: vec!["web".into()]
            }]
        );
    }

    #[test]
    fn a_failing_source_is_a_notice() {
        let github = FakeGitHub {
            failure: Some(GitHubError::RateLimited),
            ..Default::default()
        };
        let got = run(
            &project(true, true, "acme"),
            &FakeLinear::default(),
            &github,
        );
        assert_eq!(
            got,
            Suggested {
                lines: vec!["access (LABS-1)".into()],
                notices: vec![Notice {
                    source: IntegrationKind::Github,
                    message: GitHubError::RateLimited.to_string(),
                }],
            }
        );
    }

    #[test]
    fn linear_failing_leaves_prs_as_prs() {
        let linear = FakeLinear {
            failure: Some(LinearError::RateLimited),
            ..Default::default()
        };
        let github = FakeGitHub {
            prs: vec![pr(5, "LABS-1 x", Role::Worked)],
            ..Default::default()
        };
        let got = run(&project(true, true, "acme"), &linear, &github);
        assert_eq!(got.lines, vec!["LABS-1 x (PR 5)".to_owned()]);
        assert_eq!(
            got.notices,
            vec![Notice {
                source: IntegrationKind::Linear,
                message: LinearError::RateLimited.to_string(),
            }]
        );
    }

    #[test]
    fn disabled_integrations_are_not_asked() {
        let (linear, github) = (FakeLinear::default(), FakeGitHub::default());
        let got = run(&project(false, false, "acme"), &linear, &github);
        assert_eq!(
            got,
            Suggested {
                lines: vec![],
                notices: vec![]
            }
        );
        assert!(linear.asked.lock().unwrap().is_empty());
        assert!(github.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn github_without_owner_asks_nothing() {
        let github = FakeGitHub::default();
        let got = run(&project(false, true, ""), &FakeLinear::default(), &github);
        assert_eq!(
            got,
            Suggested {
                lines: vec![],
                notices: vec![Notice {
                    source: IntegrationKind::Github,
                    message: "Set the GitHub owner in Settings.".into(),
                }],
            }
        );
        assert!(github.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn runs_sources_concurrently() {
        let meet = Rendezvous::default();
        let linear = FakeLinear {
            meet: Some(meet.clone()),
            ..Default::default()
        };
        let github = FakeGitHub {
            meet: Some(meet),
            prs: vec![pr(302, "Review web", Role::Reviewed)],
            ..Default::default()
        };
        let got = run(&project(true, true, "acme"), &linear, &github);
        assert_eq!(got.notices, vec![]);
        assert_eq!(got.lines.len(), 2);
    }

    /// A worked PR on a branch that names GRE-302, which Linear didn't report.
    fn gre_302_pr() -> PrActivity {
        PrActivity {
            head_branch: "feature/gre-302-implement-shared-auth".into(),
            ..pr(685, "Shared auth", Role::Worked)
        }
    }

    /// The project with Linear open to any team, since the PR's team isn't `LABS`.
    fn any_team() -> Project {
        let mut p = project(true, true, "acme");
        p.integrations[0].config = IntegrationConfig::Linear { team_key: None };
        p
    }

    /// Linear reports nothing; a lookup, if made, finds GRE-302.
    fn quiet_linear() -> FakeLinear {
        FakeLinear {
            found: vec![Ticket {
                key: "GRE-302".into(),
                group: Some("feature".into()),
                prs: vec![],
            }],
            ..FakeLinear::without_activity()
        }
    }

    #[test]
    fn a_worked_pr_brings_in_the_ticket_it_names() {
        let linear = quiet_linear();
        let github = FakeGitHub {
            prs: vec![gre_302_pr(), pr(691, "Review", Role::Reviewed)],
            ..Default::default()
        };
        let got = run(&any_team(), &linear, &github);
        assert_eq!(got.lines, ["feature (GRE-302)", "review (PR 691)"]);
        assert_eq!(got.notices, vec![]);
        assert_eq!(*linear.looked_up.lock().unwrap(), [["GRE-302"]]);
    }

    #[test]
    fn no_lookup_when_linear_is_off_or_failed() {
        let github = || FakeGitHub {
            prs: vec![gre_302_pr()],
            ..Default::default()
        };
        let off = quiet_linear();
        let got = run(&project(false, true, "acme"), &off, &github());
        assert_eq!(got.lines, ["Shared auth (PR 685)"]);
        assert!(off.looked_up.lock().unwrap().is_empty());

        let failed = FakeLinear {
            failure: Some(LinearError::RateLimited),
            ..quiet_linear()
        };
        run(&any_team(), &failed, &github());
        assert!(failed.looked_up.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failed_lookup_is_a_notice_and_the_pr_keeps_its_title() {
        let linear = FakeLinear {
            lookup_failure: Some(LinearError::RateLimited),
            ..quiet_linear()
        };
        let github = FakeGitHub {
            prs: vec![gre_302_pr()],
            ..Default::default()
        };
        let got = run(&any_team(), &linear, &github);
        assert_eq!(got.lines, ["Shared auth (PR 685)"]);
        assert_eq!(
            got.notices,
            vec![Notice {
                source: IntegrationKind::Linear,
                message: LinearError::RateLimited.to_string(),
            }]
        );
    }

    #[test]
    fn a_reviewed_pr_naming_a_key_triggers_no_lookup() {
        let linear = quiet_linear();
        let github = FakeGitHub {
            prs: vec![PrActivity {
                role: Role::Reviewed,
                ..gre_302_pr()
            }],
            ..Default::default()
        };
        let got = run(&any_team(), &linear, &github);
        assert_eq!(got.lines, ["review (PR 685)"]);
        assert!(linear.looked_up.lock().unwrap().is_empty());
    }

    #[test]
    fn serializes_for_the_ui() {
        let s = Suggested {
            lines: vec!["x".into()],
            notices: vec![Notice {
                source: IntegrationKind::Github,
                message: "m".into(),
            }],
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            serde_json::json!({
                "lines": ["x"],
                "notices": [{ "source": "github", "message": "m" }]
            })
        );
    }
}
