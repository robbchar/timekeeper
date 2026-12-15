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

/// True when a reported ticket claims `a`: Linear links it, or its branch or title names the key.
fn folds_into_ticket(tickets: &[Ticket], a: &PrActivity) -> bool {
    tickets.iter().any(|t| {
        t.prs.iter().any(|p| p.same_pr(&a.pr))
            || mentions(&a.head_branch, &t.key)
            || mentions(&a.title, &t.key)
    })
}

/// Ticket keys (`GRE-302`) in `text`, uppercased: a letter-led team key, `-`, digits, whole tokens.
fn ticket_keys(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let (mut keys, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if !b[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_alphanumeric() {
            i += 1;
        }
        if b[start].is_ascii_alphabetic() && b.get(i) == Some(&b'-') {
            let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            let end = i + 1 + digits;
            if digits > 0 && b.get(end).is_none_or(|c| !c.is_ascii_alphanumeric()) {
                keys.push(text[start..end].to_ascii_uppercase());
                i = end;
            }
        }
    }
    keys
}

/// Keys that unfolded worked PRs name in their branch or title, for tickets Linear didn't report.
/// Reviewed PRs never count; `team_key` limits keys to that team. First-seen order, no repeats.
pub fn keys_named_by_worked_prs(
    tickets: &[Ticket],
    prs: &[PrActivity],
    team_key: Option<&str>,
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for a in prs
        .iter()
        .filter(|a| a.role == Role::Worked && !folds_into_ticket(tickets, a))
    {
        for key in ticket_keys(&a.head_branch)
            .into_iter()
            .chain(ticket_keys(&a.title))
        {
            let in_team = team_key.is_none_or(|t| {
                key.strip_prefix(t)
                    .is_some_and(|rest| rest.starts_with('-'))
            });
            let reported = tickets.iter().any(|t| t.key.eq_ignore_ascii_case(&key));
            if in_team && !reported && !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// Ticket lines grouped as Linear's, then a `<title> (PR n)` line per worked PR, then
/// `review (…)`, then the bare line. A PR Linear links, or whose branch or title names a
/// reported key, folds into its ticket.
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

    let mut worked: Vec<&PrActivity> = Vec::new();
    let mut reviewed: Vec<&PrRef> = Vec::new();
    for a in prs.iter().filter(|a| !folds_into_ticket(tickets, a)) {
        match a.role {
            Role::Worked => worked.push(a),
            Role::Reviewed => reviewed.push(&a.pr),
        }
    }
    worked.sort_by(|a, b| a.pr.cmp(&b.pr));
    worked.dedup_by(|a, b| a.pr == b.pr);
    reviewed.sort();
    reviewed.dedup();
    reviewed.retain(|p| !worked.iter().any(|a| &a.pr == *p));

    let mut lines = Vec::new();
    let mut bare = Vec::new();
    for (name, keys) in &groups {
        match name {
            Some(name) => lines.push(format!("{name} ({})", keys.join(", "))),
            None => bare = keys.iter().map(|k| (*k).to_string()).collect(),
        }
    }
    let mut untitled: Vec<&PrRef> = Vec::new();
    for a in worked {
        match a.title.trim() {
            "" => untitled.push(&a.pr),
            title => lines.push(format!("{title} ({})", pr_list(&[&a.pr]))),
        }
    }
    if !reviewed.is_empty() {
        lines.push(format!("review ({})", pr_list(&reviewed)));
    }
    if !untitled.is_empty() {
        // Several repos name each PR; one repo shares a single `PRs` phrase.
        bare.push(pr_list(&untitled));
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
        assert_eq!(
            notes_lines(&[t], &prs),
            vec!["T (GRE-406)", "x (PR 1)", "xgre-406 (PR 2)"]
        );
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
            vec![
                "T (GRE-406)",
                "e (PR 298)",
                "review (PRs 302, 310)",
                "(GRE-415)"
            ]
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
                &[worked("web", 298, "", "b"), worked("api", 90, " ", "d")]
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
            vec!["c (PR 1)", "a (PR 2)"]
        );
        assert_eq!(
            notes_lines(&[], &[worked("web", 2, "", "b"), worked("web", 1, "", "d")]),
            vec!["(PRs 1, 2)"]
        );
    }

    #[test]
    fn a_key_linear_did_not_report_stays_a_pr() {
        assert_eq!(
            notes_lines(&[], &[worked("web", 5, "GRE-999 x", "main")]),
            vec!["GRE-999 x (PR 5)"]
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
            vec!["T (GRE-1)", "x (PR 10)"]
        );
    }

    #[test]
    fn one_pr_worked_and_reviewed_is_listed_once() {
        assert_eq!(
            notes_lines(
                &[],
                &[worked("web", 5, "a", "b"), reviewed("web", 5, "a", "b")]
            ),
            vec!["a (PR 5)"]
        );
    }

    #[test]
    fn a_worked_pr_is_labeled_with_its_title() {
        assert_eq!(
            notes_lines(&[], &[worked("web", 685, "  Fix login redirect ", "x")]),
            vec!["Fix login redirect (PR 685)"]
        );
    }

    #[test]
    fn lines_run_groups_then_titles_then_review_then_bare() {
        let tickets = [
            ticket("A-2", None, &[]),
            ticket("A-1", Some("feature"), &[]),
        ];
        let prs = [
            reviewed("web", 691, "r", "r"),
            worked("web", 9, "", "n"),
            worked("web", 8, "Later title", "n"),
            worked("web", 7, "First title", "n"),
        ];
        assert_eq!(
            notes_lines(&tickets, &prs),
            vec![
                "feature (A-1)",
                "First title (PR 7)",
                "Later title (PR 8)",
                "review (PR 691)",
                "(A-2, PR 9)"
            ]
        );
    }

    fn named(tickets: &[Ticket], prs: &[PrActivity], team: Option<&str>) -> Vec<String> {
        keys_named_by_worked_prs(tickets, prs, team)
    }

    #[test]
    fn a_worked_pr_names_its_ticket_in_branch_or_title() {
        let branch = "feature/gre-302-implement-shared-auth-iap-assertion-oidc";
        assert_eq!(
            named(&[], &[worked("web", 685, "x", branch)], None),
            ["GRE-302"]
        );
        assert_eq!(
            named(&[], &[worked("web", 1, "GRE-302: x", "main")], None),
            ["GRE-302"]
        );
        assert_eq!(
            named(&[], &[worked("web", 1, "gre-302 x", "main")], None),
            ["GRE-302"]
        );
    }

    #[test]
    fn named_keys_need_token_boundaries() {
        let prs = [worked("web", 1, "gre-3x gre-30y 1a-5 gre--5", "x")];
        assert_eq!(named(&[], &prs, None), Vec::<String>::new());
    }

    #[test]
    fn named_keys_keep_first_seen_order_without_repeats() {
        let prs = [
            worked("web", 1, "ABC-2 and gre-9", "gre-9-x/abc-1"),
            worked("web", 2, "abc-1", "main"),
        ];
        assert_eq!(named(&[], &prs, None), ["GRE-9", "ABC-1", "ABC-2"]);
    }

    #[test]
    fn named_keys_honor_the_team_filter() {
        let prs = [worked("web", 1, "GRE-1 ABC-2 GREX-3", "gre-4")];
        assert_eq!(named(&[], &prs, Some("GRE")), ["GRE-4", "GRE-1"]);
    }

    #[test]
    fn reviewed_prs_name_no_keys() {
        assert_eq!(
            named(&[], &[reviewed("web", 1, "GRE-302", "gre-302")], None),
            Vec::<String>::new()
        );
    }

    #[test]
    fn reported_keys_and_folded_prs_name_nothing() {
        let t = ticket("GRE-302", Some("T"), &[]);
        let prs = [worked("web", 1, "x", "gre-302-a")];
        assert_eq!(named(&[t], &prs, None), Vec::<String>::new());
        // Linear links the PR to GRE-1, so its other mention is not looked up.
        let linked = ticket("GRE-1", Some("T"), &[pr("web", 2)]);
        let prs = [worked("web", 2, "GRE-5 x", "main")];
        assert_eq!(named(&[linked], &prs, None), Vec::<String>::new());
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
