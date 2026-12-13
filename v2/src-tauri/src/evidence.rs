//! Evidence from several integrations merged into one set of note lines.

/// A GitHub pull request, identified by where it lives.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PrRef {
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

impl PrRef {
    /// Same PR; GitHub names are case-insensitive, so linked URLs may differ in case.
    fn same_pr(&self, other: &PrRef) -> bool {
        self.number == other.number
            && self.owner.eq_ignore_ascii_case(&other.owner)
            && self.repo.eq_ignore_ascii_case(&other.repo)
    }

    /// `https://github.com/<owner>/<repo>/pull/<n>[/…]`; other URLs aren't PRs.
    pub fn from_url(url: &str) -> Option<PrRef> {
        let path = url.strip_prefix("https://github.com/")?;
        let segments: Vec<&str> = path.split('/').collect();
        match segments.as_slice() {
            [owner, repo, "pull", number, ..] => Some(PrRef {
                owner: (*owner).into(),
                repo: (*repo).into(),
                number: number.parse().ok()?,
            }),
            _ => None,
        }
    }
}

/// An issue Linear reports I touched.
#[derive(Debug, Clone, PartialEq)]
pub struct Ticket {
    pub key: String,
    /// The first label, else the Linear project; names the ticket's line.
    pub group: Option<String>,
    /// PRs Linear links to the ticket.
    pub prs: Vec<PrRef>,
}

// Constructed by the GitHub source in Task 5.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Worked,
    Reviewed,
}

/// A PR I authored or reviewed that day.
#[derive(Debug, Clone, PartialEq)]
pub struct PrActivity {
    pub pr: PrRef,
    pub title: String,
    pub head_branch: String,
    pub role: Role,
}

/// True when `key` appears in `text` as a whole token, ignoring case.
fn mentions(text: &str, key: &str) -> bool {
    let (text, key) = (text.to_ascii_lowercase(), key.to_ascii_lowercase());
    text.match_indices(&key).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + key.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric())
            && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

/// `PR 302` / `PRs 302, 310` within one repo, else `api#88, web#302`.
fn pr_list(prs: &[&PrRef]) -> String {
    let same_repo = prs.windows(2).all(|w| w[0].repo == w[1].repo);
    if same_repo {
        let numbers: Vec<String> = prs.iter().map(|p| p.number.to_string()).collect();
        let noun = if prs.len() == 1 { "PR" } else { "PRs" };
        format!("{noun} {}", numbers.join(", "))
    } else {
        let refs: Vec<String> = prs
            .iter()
            .map(|p| format!("{}#{}", p.repo, p.number))
            .collect();
        refs.join(", ")
    }
}

/// Ticket lines grouped as Linear's, then `review (…)`, then the bare line with worked PRs.
/// A PR Linear links, or whose branch or title names a reported key, folds into its ticket.
pub fn notes_lines(tickets: &[Ticket], prs: &[PrActivity]) -> Vec<String> {
    let mut groups: Vec<(Option<&str>, Vec<&str>)> = Vec::new();
    for ticket in tickets {
        let name = ticket.group.as_deref();
        match groups.iter_mut().find(|(n, _)| *n == name) {
            Some((_, keys)) => keys.push(&ticket.key),
            None => groups.push((name, vec![&ticket.key])),
        }
    }
    groups.sort_by_key(|(name, _)| name.is_none());

    let folded = |a: &PrActivity| {
        tickets.iter().any(|t| {
            t.prs.iter().any(|p| p.same_pr(&a.pr))
                || mentions(&a.head_branch, &t.key)
                || mentions(&a.title, &t.key)
        })
    };
    let mut worked: Vec<&PrRef> = Vec::new();
    let mut reviewed: Vec<&PrRef> = Vec::new();
    for a in prs.iter().filter(|a| !folded(a)) {
        let list = match a.role {
            Role::Worked => &mut worked,
            Role::Reviewed => &mut reviewed,
        };
        list.push(&a.pr);
    }
    worked.sort();
    worked.dedup();
    reviewed.sort();
    reviewed.dedup();
    reviewed.retain(|p| !worked.contains(p));

    let mut lines = Vec::new();
    let mut bare = Vec::new();
    for (name, keys) in &groups {
        match name {
            Some(name) => lines.push(format!("{name} ({})", keys.join(", "))),
            None => bare = keys.iter().map(|k| (*k).to_string()).collect(),
        }
    }
    if !reviewed.is_empty() {
        lines.push(format!("review ({})", pr_list(&reviewed)));
    }
    if !worked.is_empty() {
        // Several repos name each PR; one repo shares a single `PRs` phrase.
        bare.push(pr_list(&worked));
    }
    if !bare.is_empty() {
        lines.push(format!("({})", bare.join(", ")));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(repo: &str, number: u64) -> PrRef {
        PrRef {
            owner: "o".into(),
            repo: repo.into(),
            number,
        }
    }

    fn ticket(key: &str, group: Option<&str>, prs: &[PrRef]) -> Ticket {
        Ticket {
            key: key.into(),
            group: group.map(Into::into),
            prs: prs.to_vec(),
        }
    }

    fn activity(role: Role, repo: &str, n: u64, title: &str, branch: &str) -> PrActivity {
        PrActivity {
            pr: pr(repo, n),
            title: title.into(),
            head_branch: branch.into(),
            role,
        }
    }

    fn worked(repo: &str, n: u64, title: &str, branch: &str) -> PrActivity {
        activity(Role::Worked, repo, n, title, branch)
    }

    fn reviewed(repo: &str, n: u64, title: &str, branch: &str) -> PrActivity {
        activity(Role::Reviewed, repo, n, title, branch)
    }

    #[test]
    fn tickets_group_by_label_then_bare_last() {
        let isolation = Some("product access isolation");
        let tickets = [
            ticket("LABS-778", isolation, &[]),
            ticket("LABS-1", None, &[]),
            ticket("LABS-1053", Some("Insights"), &[]),
            ticket("LABS-864", isolation, &[]),
        ];
        assert_eq!(
            notes_lines(&tickets, &[]),
            [
                "product access isolation (LABS-778, LABS-864)",
                "Insights (LABS-1053)",
                "(LABS-1)",
            ]
        );
    }

    #[test]
    fn lines_are_empty_without_evidence() {
        assert_eq!(notes_lines(&[], &[]), Vec::<String>::new());
    }

    #[test]
    fn a_pr_linked_by_linear_folds_into_its_ticket() {
        let t = ticket("GRE-406", Some("Tasking Foundation"), &[pr("web", 300)]);
        assert_eq!(
            notes_lines(
                &[t],
                &[
                    worked("web", 300, "x", "main"),
                    reviewed("web", 300, "x", "y")
                ]
            ),
            vec!["Tasking Foundation (GRE-406)"]
        );
    }

    #[test]
    fn a_reported_key_in_branch_or_title_folds_the_pr() {
        let t = ticket("GRE-406", Some("Tasking Foundation"), &[]);
        let prs = [
            worked("web", 301, "Fix it", "robb/gre-406-tasking"),
            reviewed("web", 302, "GRE-406: tidy", "x"),
        ];
        assert_eq!(
            notes_lines(&[t], &prs),
            vec!["Tasking Foundation (GRE-406)"]
        );
    }

    #[test]
    fn key_match_needs_token_boundaries() {
        let t = ticket("GRE-406", Some("T"), &[]);
        let prs = [
            worked("web", 1, "x", "gre-4060-thing"),
            worked("web", 2, "xgre-406", "main"),
        ];
        assert_eq!(notes_lines(&[t], &prs), vec!["T (GRE-406)", "(PRs 1, 2)"]);
    }

    #[test]
    fn unmatched_reviews_get_their_own_line_before_the_bare_line() {
        let lines = notes_lines(
            &[
                ticket("GRE-406", Some("T"), &[]),
                ticket("GRE-415", None, &[]),
            ],
            &[
                reviewed("web", 310, "a", "b"),
                reviewed("web", 302, "c", "d"),
                worked("web", 298, "e", "f"),
            ],
        );
        assert_eq!(
            lines,
            vec!["T (GRE-406)", "review (PRs 302, 310)", "(GRE-415, PR 298)"]
        );
    }

    #[test]
    fn mixed_repos_on_a_line_name_each_repo() {
        assert_eq!(
            notes_lines(
                &[],
                &[
                    reviewed("web", 302, "a", "b"),
                    reviewed("api", 88, "c", "d")
                ]
            ),
            vec!["review (api#88, web#302)"]
        );
        assert_eq!(
            notes_lines(
                &[ticket("GRE-415", None, &[])],
                &[worked("web", 298, "a", "b"), worked("api", 90, "c", "d")]
            ),
            vec!["(GRE-415, api#90, web#298)"]
        );
    }

    #[test]
    fn single_pr_reads_pr_and_several_read_prs() {
        assert_eq!(
            notes_lines(&[], &[reviewed("web", 302, "a", "b")]),
            vec!["review (PR 302)"]
        );
        assert_eq!(
            notes_lines(
                &[],
                &[worked("web", 2, "a", "b"), worked("web", 1, "c", "d")]
            ),
            vec!["(PRs 1, 2)"]
        );
    }

    #[test]
    fn a_key_linear_did_not_report_stays_a_pr() {
        assert_eq!(
            notes_lines(&[], &[worked("web", 5, "GRE-999 x", "main")]),
            vec!["(PR 5)"]
        );
    }

    #[test]
    fn linked_prs_match_owner_and_repo_ignoring_case() {
        let linked = PrRef {
            owner: "RobbChar".into(),
            repo: "TimeKeeper".into(),
            number: 9,
        };
        let on_github = |number| PrActivity {
            pr: PrRef {
                owner: "robbchar".into(),
                repo: "timekeeper".into(),
                number,
            },
            title: "x".into(),
            head_branch: "main".into(),
            role: Role::Worked,
        };
        let t = Ticket {
            key: "GRE-1".into(),
            group: Some("T".into()),
            prs: vec![linked],
        };
        assert_eq!(
            notes_lines(std::slice::from_ref(&t), &[on_github(9)]),
            vec!["T (GRE-1)"]
        );
        assert_eq!(
            notes_lines(&[t], &[on_github(10)]),
            vec!["T (GRE-1)", "(PR 10)"]
        );
    }

    #[test]
    fn one_pr_worked_and_reviewed_is_listed_once() {
        assert_eq!(
            notes_lines(
                &[],
                &[worked("web", 5, "a", "b"), reviewed("web", 5, "a", "b")]
            ),
            vec!["(PR 5)"]
        );
    }

    #[test]
    fn pr_ref_from_url_only_for_pull_requests() {
        let url = |u: &str| PrRef::from_url(u);
        assert_eq!(
            url("https://github.com/robbchar/timekeeper/pull/104"),
            Some(PrRef {
                owner: "robbchar".into(),
                repo: "timekeeper".into(),
                number: 104
            })
        );
        assert_eq!(
            url("https://github.com/o/r/pull/12/files"),
            Some(pr("r", 12))
        );
        assert_eq!(url("https://github.com/o/r/issues/7"), None);
        assert_eq!(url("https://github.com/o/r/pull/new"), None);
        assert_eq!(url("https://gitlab.com/o/r/-/merge_requests/7"), None);
    }
}
