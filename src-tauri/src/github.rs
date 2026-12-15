//! GitHub's GraphQL API, for the PRs the token's user worked on or reviewed.
//! Only this module calls GitHub, and only `ENDPOINT`; the token never reaches the UI or an error.

use crate::evidence::{PrActivity, PrRef, Role};
use crate::keychain::SecretStore;
use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use reqwest::header::HeaderMap;
use serde_json::{json, Value};
use std::future::Future;
use std::time::Duration;

pub const ENDPOINT: &str = "https://api.github.com/graphql";
const TIMEOUT: Duration = Duration::from_secs(15);
pub const NO_TOKEN: &str = "No GitHub token is saved.";
/// Pages fetched per search, so a busy day can't run into GitHub's rate limit.
/// 5 pages of 20 still covers 100 PRs.
const MAX_PAGES: usize = 5;
const TRUNCATED: &str = "GitHub had more activity than this; some PRs are missing.";
/// Sent with every reply to a token that expires, written as GitHub chooses.
const EXPIRES_HEADER: &str = "github-authentication-token-expiration";

#[derive(Debug, Clone, PartialEq)]
pub enum GitHubError {
    /// The request never got a reply; holds the underlying reason.
    Offline(String),
    Unauthorized,
    RateLimited,
    /// The token can't see the owner, or one of its listed repos.
    NotVisible {
        owner: String,
        repo: Option<String>,
    },
    /// The token sees the repos but lacks the Pull requests permission.
    NoPullRequestAccess,
    /// The token reads pull requests but not their commits, which need the Contents permission.
    NoContentsAccess,
    GitHub(String),
    Unexpected(u16),
    /// The HTTP client couldn't be built at startup (e.g. TLS or proxy setup failed).
    Setup(String),
}

impl std::fmt::Display for GitHubError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Offline(reason) => write!(
                f,
                "Couldn't reach GitHub ({reason}). Check your internet connection and try again."
            ),
            Self::Unauthorized => f.write_str(
                "GitHub didn't accept this token. Check that it hasn't expired or been revoked.",
            ),
            Self::RateLimited => {
                f.write_str("GitHub's rate limit was reached. Try again in a few minutes.")
            }
            Self::NotVisible { owner, repo } => {
                let target = match repo {
                    Some(repo) => format!("{owner}/{repo}"),
                    None => owner.clone(),
                };
                write!(
                    f,
                    "This token can't see {target}. The org may still need to approve the token, \
                     may block fine-grained tokens, or the owner may be misspelled."
                )
            }
            Self::NoPullRequestAccess => f.write_str(
                "This token can't read pull requests. Give it Pull requests: Read-only access.",
            ),
            Self::NoContentsAccess => {
                f.write_str("This token can't read commits. Give it Contents: Read-only access.")
            }
            Self::GitHub(message) => write!(f, "GitHub returned an error: {message}"),
            Self::Unexpected(status) => {
                write!(f, "Unexpected response from GitHub (HTTP {status}).")
            }
            Self::Setup(reason) => write!(f, "Couldn't set up the connection to GitHub: {reason}"),
        }
    }
}

/// The notice for a token that sees only public repos under `owner`, as a pending one does.
pub fn no_private(owner: &str) -> String {
    format!(
        "This token sees no private repos in {owner}; if that's unexpected, the org may still need to approve it."
    )
}

/// One local day as UTC instants (`start` inclusive, `end` exclusive), within one owner.
#[derive(Debug, Clone, PartialEq)]
pub struct PrQuery {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub owner: String,
    /// Only these repos under `owner`; empty means all of them.
    pub repos: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verified {
    pub login: String,
    /// When the token expires, as GitHub writes it; `None` if it never does.
    pub expires: Option<String>,
    /// Why the token may still miss things, though it works.
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GitHubActivity {
    pub prs: Vec<PrActivity>,
    /// A search had more than `MAX_PAGES`, or failed partway through.
    pub truncated: bool,
    /// Repos are listed, or the token sees at least one private repo under the owner.
    pub private_visible: bool,
}

pub trait GitHubApi {
    /// The token's login, once GitHub shows it can see `owner` and every listed repo, and read PRs.
    fn verify(
        &self,
        token: &str,
        owner: &str,
        repos: &[String],
    ) -> impl Future<Output = Result<Verified, GitHubError>> + Send;
    /// The PRs the token's user worked on or reviewed in `query`'s span.
    fn activity(
        &self,
        token: &str,
        query: &PrQuery,
    ) -> impl Future<Output = Result<GitHubActivity, GitHubError>> + Send;
}

/// A client that failed to build at startup; GitHub stays unavailable but the app still runs.
impl<T: GitHubApi + Sync> GitHubApi for Result<T, String> {
    async fn verify(
        &self,
        token: &str,
        owner: &str,
        repos: &[String],
    ) -> Result<Verified, GitHubError> {
        match self {
            Ok(api) => api.verify(token, owner, repos).await,
            Err(reason) => Err(GitHubError::Setup(reason.clone())),
        }
    }
    async fn activity(&self, token: &str, query: &PrQuery) -> Result<GitHubActivity, GitHubError> {
        match self {
            Ok(api) => api.activity(token, query).await,
            Err(reason) => Err(GitHubError::Setup(reason.clone())),
        }
    }
}

pub struct Client {
    http: reqwest::Client,
    endpoint: String,
}

impl Client {
    pub fn new() -> reqwest::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder().timeout(TIMEOUT).build()?,
            endpoint: ENDPOINT.into(),
        })
    }

    fn request(&self, token: &str, body: &Value) -> reqwest::Result<reqwest::Request> {
        // `bearer_auth` marks the header sensitive, so it's redacted from debug output.
        self.http
            .post(&self.endpoint)
            .header(reqwest::header::USER_AGENT, "TimeKeeper")
            .bearer_auth(token)
            .json(body)
            .build()
    }

    async fn post(&self, token: &str, body: &Value) -> Result<Reply, GitHubError> {
        // A token that can't be a header value (e.g. a pasted newline) is a bad token, not an outage.
        let request = self
            .request(token, body)
            .map_err(|_| GitHubError::Unauthorized)?;
        let response = self.http.execute(request).await.map_err(offline)?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = response.text().await.map_err(offline)?;
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}

impl GitHubApi for Client {
    async fn verify(
        &self,
        token: &str,
        owner: &str,
        repos: &[String],
    ) -> Result<Verified, GitHubError> {
        let reply = self.post(token, &check_body(owner, repos)).await?;
        parse_verify(&reply, owner, repos)
    }

    async fn activity(&self, token: &str, query: &PrQuery) -> Result<GitHubActivity, GitHubError> {
        gather(|body| async move { self.post(token, &body).await }, query).await
    }
}

/// Keeps the innermost cause (DNS, refused, TLS, timeout), which says more than reqwest's summary.
fn offline(e: reqwest::Error) -> GitHubError {
    let mut cause: &dyn std::error::Error = &e;
    while let Some(inner) = cause.source() {
        cause = inner;
    }
    GitHubError::Offline(cause.to_string())
}

/// What GitHub sent back, before any meaning is read into it.
struct Reply {
    status: u16,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// GitHub's documented rate-limit signs: no requests left, or told when to retry.
    fn throttled(&self) -> bool {
        self.header("x-ratelimit-remaining") == Some("0") || self.header("retry-after").is_some()
    }
}

/// The `data` of a usable GraphQL reply, or the user-facing error it stands for.
fn reply_data(reply: &Reply) -> Result<Value, GitHubError> {
    match reply.status {
        401 => return Err(GitHubError::Unauthorized),
        429 => return Err(GitHubError::RateLimited),
        403 if reply.throttled() => return Err(GitHubError::RateLimited),
        _ => {}
    }
    let mut json: Value =
        serde_json::from_str(&reply.body).map_err(|_| GitHubError::Unexpected(reply.status))?;
    let errors = json["errors"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let rate_limited = errors.iter().any(|e| e["type"] == "RATE_LIMITED");
    if rate_limited || (!errors.is_empty() && reply.throttled()) {
        return Err(GitHubError::RateLimited);
    }
    // Pull requests first: without it, GitHub never gets as far as the commits.
    let missing: Vec<GitHubError> = errors.iter().filter_map(missing_permission).collect();
    if let Some(error) = missing
        .iter()
        .find(|e| **e == GitHubError::NoPullRequestAccess)
        .or(missing.first())
    {
        return Err(error.clone());
    }
    // An owner or repo the token can't see is a null beside a NOT_FOUND error; callers read the null.
    if let Some(error) = errors.iter().find(|e| e["type"] != "NOT_FOUND") {
        return Err(match error["message"].as_str() {
            Some(message) => GitHubError::GitHub(at_path(message, &error["path"])),
            None => GitHubError::Unexpected(reply.status),
        });
    }
    match json["data"].take() {
        data @ Value::Object(_) if reply.status == 200 => Ok(data),
        _ => Err(GitHubError::Unexpected(reply.status)),
    }
}

/// Names the field GitHub refused, e.g. `… (at search.nodes.0.commits)`, so a missing permission
/// can be traced.
fn at_path(message: &str, path: &Value) -> String {
    let steps: Vec<String> = path
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|step| match step {
            Value::String(name) => name.clone(),
            other => other.to_string(),
        })
        .collect();
    if steps.is_empty() {
        message.into()
    } else {
        format!("{message} (at {})", steps.join("."))
    }
}

/// The permission a refusal points at. GitHub refuses the field, e.g. `Resource not accessible by
/// personal access token` at `r0.pullRequests` without Pull requests, or at
/// `search.nodes.0.commits.nodes.0` without Contents (a PR's commits are repository contents).
fn missing_permission(error: &Value) -> Option<GitHubError> {
    let refused = error["type"] == "FORBIDDEN"
        || error["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Resource not accessible"));
    let path = error["path"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let on = |field: &str| path.iter().any(|step| step == field);
    if !refused {
        None
    } else if on("commits") {
        Some(GitHubError::NoContentsAccess)
    } else if on("pullRequests") {
        Some(GitHubError::NoPullRequestAccess)
    } else {
        None
    }
}

/// Whether the owner is an organization (`org:`) or a user (`user:`) in search.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Scope {
    Org,
    User,
}

/// Who the token belongs to and what it sees under the owner.
struct Check {
    login: String,
    scope: Scope,
    /// Repos are listed (and each was found), or a private repo under the owner is visible.
    private_visible: bool,
}

/// The viewer, the owner with a count of its private repos, and each listed repo by name.
/// Each repo also counts its PRs and reads one PR's first commit, so a token without the Pull
/// requests or Contents permission is refused. A repo with no PRs can't show a missing Contents;
/// Suggest names it then.
fn check_body(owner: &str, repos: &[String]) -> Value {
    // GitHub wants `first` within 1–100 even when only `totalCount` is read.
    const PULLS: &str = "pullRequests(first: 1) { totalCount nodes { commits(first: 1) { nodes { commit { oid } } } } }";
    let mut params = String::from("$owner: String!");
    let mut fields = format!(
        "viewer {{ login }}
  repositoryOwner(login: $owner) {{
    __typename
    repositories(privacy: PRIVATE, first: 1) {{ totalCount nodes {{ {PULLS} }} }}
  }}"
    );
    let mut variables = serde_json::Map::new();
    variables.insert("owner".into(), owner.into());
    for (i, repo) in repos.iter().enumerate() {
        // Names travel as variables, so nothing typed in Settings becomes query text.
        params += &format!(", $r{i}: String!");
        fields += &format!("\n  r{i}: repository(owner: $owner, name: $r{i}) {{ name {PULLS} }}");
        variables.insert(format!("r{i}"), repo.as_str().into());
    }
    json!({
        "query": format!("query Check({params}) {{\n  {fields}\n}}"),
        "variables": variables,
    })
}

fn parse_check(reply: &Reply, owner: &str, repos: &[String]) -> Result<Check, GitHubError> {
    let data = reply_data(reply)?;
    let Some(login) = data["viewer"]["login"].as_str() else {
        return Err(GitHubError::Unexpected(reply.status));
    };
    let not_visible = |repo: Option<&String>| GitHubError::NotVisible {
        owner: owner.into(),
        repo: repo.cloned(),
    };
    let found = &data["repositoryOwner"];
    if found.is_null() {
        return Err(not_visible(None));
    }
    let missing = repos
        .iter()
        .enumerate()
        .find(|(i, _)| data[format!("r{i}")].is_null());
    if let Some((_, repo)) = missing {
        return Err(not_visible(Some(repo)));
    }
    let scope = match found["__typename"].as_str() {
        Some("Organization") => Scope::Org,
        _ => Scope::User,
    };
    let private_repos = found["repositories"]["totalCount"].as_u64().unwrap_or(0);
    Ok(Check {
        login: login.into(),
        scope,
        private_visible: !repos.is_empty() || private_repos > 0,
    })
}

/// GitHub writes `2027-01-15 00:00:00 UTC`; the UI wants RFC 3339. Unparseable becomes `None`.
fn expiry_rfc3339(raw: &str) -> Option<String> {
    let naive = NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M:%S UTC").ok()?;
    Some(naive.and_utc().to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn parse_verify(reply: &Reply, owner: &str, repos: &[String]) -> Result<Verified, GitHubError> {
    let check = parse_check(reply, owner, repos)?;
    Ok(Verified {
        login: check.login,
        expires: reply.header(EXPIRES_HEADER).and_then(expiry_rfc3339),
        warning: (!check.private_visible).then(|| no_private(owner)),
    })
}

/// PRs touched by `who` in the window's owner or repos, updated since `start`.
/// No creation bound: a PR opened after the window can hold a commit from inside it.
fn search_string(query: &PrQuery, scope: Scope, who: &str) -> String {
    let at = |t: &DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Secs, true);
    // With `type: ISSUE`, repeated `repo:` qualifiers are ORed.
    let place = if query.repos.is_empty() {
        let kind = match scope {
            Scope::Org => "org",
            Scope::User => "user",
        };
        format!("{kind}:{}", query.owner)
    } else {
        let repos: Vec<String> = query
            .repos
            .iter()
            .map(|repo| format!("repo:{}/{repo}", query.owner))
            .collect();
        repos.join(" ")
    };
    format!("is:pr {who} {place} updated:>={}", at(&query.start))
}

// Search filters on update time only; `role` confirms the viewer's own events from these.
// `last:` keeps the newest events on a long PR. Within GitHub's limits (`first`/`last` ≤ 100):
// about 6,000 nodes and one point per page.
const SEARCH_QUERY: &str = "query Search($q: String!, $login: String!, $after: String) {
  search(type: ISSUE, query: $q, first: 20, after: $after) {
    pageInfo { hasNextPage endCursor }
    nodes {
      ... on PullRequest {
        number title headRefName mergedAt
        author { login }
        repository { name owner { login } }
        reviews(author: $login, last: 100) { nodes { submittedAt } }
        comments(last: 100) { nodes { author { login } createdAt } }
        commits(last: 100) { nodes { commit { authoredDate author { user { login } } } } }
      }
    }
  }
}";

fn search_body(search: &str, login: &str, after: Option<&str>) -> Value {
    json!({
        "query": SEARCH_QUERY,
        "variables": { "q": search, "login": login, "after": after },
    })
}

/// What `login` did to one PR inside `[start, end)`, if it counts as time.
/// A commit wins over a review; on my own PR a review is a thread reply, so it's work too.
fn role(pr: &Value, login: &str, start: DateTime<Utc>, end: DateTime<Utc>) -> Option<Role> {
    fn nodes(connection: &Value) -> &[Value] {
        connection["nodes"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    let in_window = |at: &Value| {
        at.as_str()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .is_some_and(|t| (start..end).contains(&t.with_timezone(&Utc)))
    };
    let is_me = |user: &Value| {
        user["login"]
            .as_str()
            .is_some_and(|l| l.eq_ignore_ascii_case(login))
    };
    let committed = nodes(&pr["commits"]).iter().any(|c| {
        let commit = &c["commit"];
        is_me(&commit["author"]["user"]) && in_window(&commit["authoredDate"])
    });
    let commented = nodes(&pr["comments"])
        .iter()
        .any(|c| is_me(&c["author"]) && in_window(&c["createdAt"]));
    // Already limited to the viewer's reviews by `reviews(author:)`.
    let reviewed = nodes(&pr["reviews"])
        .iter()
        .any(|r| in_window(&r["submittedAt"]));
    let mine = is_me(&pr["author"]);
    if committed || (mine && (in_window(&pr["mergedAt"]) || commented || reviewed)) {
        Some(Role::Worked)
    } else if !mine && (reviewed || commented) {
        Some(Role::Reviewed)
    } else {
        None
    }
}

struct SearchPage {
    prs: Vec<PrActivity>,
    /// The cursor for the next page, if there is one.
    next: Option<String>,
}

/// Keeps the PRs `login` worked on or reviewed inside `query`'s span.
fn parse_search(reply: &Reply, login: &str, query: &PrQuery) -> Result<SearchPage, GitHubError> {
    let data = reply_data(reply)?;
    let search = &data["search"];
    let Some(nodes) = search["nodes"].as_array() else {
        return Err(GitHubError::Unexpected(reply.status));
    };
    let str_of = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    // Defense in depth: never surface another owner's or an unlisted repo's PR.
    let wanted = |owner: &str, repo: &str| {
        owner.eq_ignore_ascii_case(&query.owner)
            && (query.repos.is_empty() || query.repos.iter().any(|r| r.eq_ignore_ascii_case(repo)))
    };
    let prs = nodes
        .iter()
        .filter_map(|node| {
            let owner = node["repository"]["owner"]["login"].as_str()?;
            let repo = node["repository"]["name"].as_str()?;
            if !wanted(owner, repo) {
                return None;
            }
            Some(PrActivity {
                role: role(node, login, query.start, query.end)?,
                pr: PrRef {
                    owner: node["repository"]["owner"]["login"].as_str()?.into(),
                    repo: node["repository"]["name"].as_str()?.into(),
                    number: node["number"].as_u64()?,
                },
                title: str_of(&node["title"]),
                head_branch: str_of(&node["headRefName"]),
            })
        })
        .collect();
    let next = match search["pageInfo"]["hasNextPage"].as_bool() {
        Some(true) => search["pageInfo"]["endCursor"].as_str().map(str::to_owned),
        _ => None,
    };
    Ok(SearchPage { prs, next })
}

/// Follows cursors for up to `MAX_PAGES`; returns the PRs and whether some were left behind.
/// A failure after the first page keeps what came back, marked truncated.
async fn collect_pages<F, Fut>(mut fetch: F) -> Result<(Vec<PrActivity>, bool), GitHubError>
where
    F: FnMut(Option<String>) -> Fut,
    Fut: Future<Output = Result<SearchPage, GitHubError>>,
{
    let mut prs = Vec::new();
    let mut after = None;
    for n in 0..MAX_PAGES {
        let page = match fetch(after.take()).await {
            Ok(page) => page,
            Err(e) if n == 0 => return Err(e),
            Err(_) => break,
        };
        prs.extend(page.prs);
        after = page.next;
        if after.is_none() {
            return Ok((prs, false));
        }
    }
    Ok((prs, true))
}

/// Checks what the token sees, then runs both searches through `post`, keeping each PR once.
async fn gather<F, Fut>(post: F, query: &PrQuery) -> Result<GitHubActivity, GitHubError>
where
    F: Fn(Value) -> Fut,
    Fut: Future<Output = Result<Reply, GitHubError>>,
{
    let checked = post(check_body(&query.owner, &query.repos)).await?;
    let check = parse_check(&checked, &query.owner, &query.repos)?;
    let login = check.login.as_str();
    let mut activity = GitHubActivity {
        private_visible: check.private_visible,
        ..GitHubActivity::default()
    };
    // `involves` misses reviews left without a comment; `reviewed-by` catches those.
    for who in ["involves:@me", "reviewed-by:@me"] {
        let search = search_string(query, check.scope, who);
        let (prs, truncated) = collect_pages(|after| {
            let reply = post(search_body(&search, login, after.as_deref()));
            async move { parse_search(&reply.await?, login, query) }
        })
        .await?;
        activity.truncated |= truncated;
        for pr in prs {
            if !activity.prs.iter().any(|seen| seen.pr == pr.pr) {
                activity.prs.push(pr);
            }
        }
    }
    Ok(activity)
}

#[derive(Debug, PartialEq)]
pub struct GitHubFound {
    pub prs: Vec<PrActivity>,
    /// For the user, not the notes: why the PRs may be incomplete.
    pub notice: Option<String>,
}

/// The PRs the saved token's user worked on or reviewed during `query`'s span.
pub async fn fetch(
    secrets: &impl SecretStore,
    api: &impl GitHubApi,
    query: &PrQuery,
) -> Result<GitHubFound, String> {
    let token = secrets.get()?.ok_or(NO_TOKEN)?;
    let activity = api
        .activity(&token, query)
        .await
        .map_err(|e| e.to_string())?;
    let notices: Vec<String> = [
        (!activity.private_visible).then(|| no_private(&query.owner)),
        activity.truncated.then(|| TRUNCATED.to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect();
    Ok(GitHubFound {
        prs: activity.prs,
        notice: (!notices.is_empty()).then(|| notices.join(" ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keychain::fakes::{FakeEntry, FakeVault};
    use crate::keychain::Vault;
    use reqwest::header::{HeaderValue, AUTHORIZATION, USER_AGENT};
    use std::sync::Mutex;
    use tauri::async_runtime::block_on;

    fn saved(token: &str) -> FakeEntry {
        let vault = FakeVault::default();
        vault.put("github", token);
        vault.entry("github")
    }

    /// Answers `activity` with `activity` and records the tokens it was asked with.
    struct FakeGitHub {
        activity: Result<GitHubActivity, GitHubError>,
        asked: Mutex<Vec<String>>,
    }

    impl FakeGitHub {
        fn with(activity: Result<GitHubActivity, GitHubError>) -> Self {
            Self {
                activity,
                asked: Mutex::default(),
            }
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
            Ok(Verified {
                login: ROBB.into(),
                expires: None,
                warning: None,
            })
        }
        async fn activity(
            &self,
            token: &str,
            _query: &PrQuery,
        ) -> Result<GitHubActivity, GitHubError> {
            self.asked.lock().unwrap().push(token.into());
            self.activity.clone()
        }
    }

    const ROBB: &str = "robb";
    /// Inside the day below.
    const AT: &str = "2026-10-16T15:00:00Z";

    /// 2026-10-16 in New York (UTC-4), in acme-co.
    fn q(repos: &[&str]) -> PrQuery {
        PrQuery {
            start: "2026-10-16T04:00:00Z".parse().unwrap(),
            end: "2026-10-17T04:00:00Z".parse().unwrap(),
            owner: "acme-co".into(),
            repos: repos.iter().map(|r| r.to_string()).collect(),
        }
    }

    fn repos(names: &[&str]) -> Vec<String> {
        names.iter().map(|r| r.to_string()).collect()
    }

    fn reply_with(status: u16, headers: &[(&'static str, &'static str)], body: &str) -> Reply {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, HeaderValue::from_static(value));
        }
        Reply {
            status,
            headers: map,
            body: body.into(),
        }
    }

    fn ok(body: Value) -> Reply {
        reply_with(200, &[], &body.to_string())
    }

    /// A PR in acme-co/web by `author` with nothing on it; `extra` overrides fields.
    fn pr_node(number: u64, author: &str, extra: Value) -> Value {
        let mut node = json!({
            "number": number,
            "title": format!("Title {number}"),
            "headRefName": format!("branch-{number}"),
            "mergedAt": null,
            "author": { "login": author },
            "repository": { "name": "web", "owner": { "login": "acme-co" } },
            "reviews": { "nodes": [] },
            "comments": { "nodes": [] },
            "commits": { "nodes": [] },
        });
        for (k, v) in extra.as_object().unwrap() {
            node[k] = v.clone();
        }
        node
    }

    fn comment(login: &str, at: &str) -> Value {
        json!({ "author": { "login": login }, "createdAt": at })
    }

    fn commit(login: &str, at: &str) -> Value {
        json!({ "commit": { "authoredDate": at, "author": { "user": { "login": login } } } })
    }

    fn role_of(pr: &Value) -> Option<Role> {
        let day = q(&[]);
        role(pr, ROBB, day.start, day.end)
    }

    fn check_data(typename: &str, private_repos: u64) -> Value {
        json!({ "data": {
            "viewer": { "login": ROBB },
            "repositoryOwner": {
                "__typename": typename,
                "repositories": { "totalCount": private_repos },
            },
        } })
    }

    fn search_data(nodes: Vec<Value>, next: Option<&str>) -> Value {
        json!({ "data": { "search": {
            "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
            "nodes": nodes,
        } } })
    }

    fn activity(number: u64, role: Role) -> PrActivity {
        PrActivity {
            pr: PrRef {
                owner: "acme-co".into(),
                repo: "web".into(),
                number,
            },
            title: format!("Title {number}"),
            head_branch: format!("branch-{number}"),
            role,
        }
    }

    /// Answers `gather`: the check first, then each search by its qualifier, one page each.
    struct Canned {
        check: Value,
        involves: Vec<Value>,
        reviewed: Vec<Value>,
        sent: Mutex<Vec<Value>>,
    }

    impl Canned {
        fn new(check: Value, involves: Vec<Value>, reviewed: Vec<Value>) -> Self {
            Self {
                check,
                involves,
                reviewed,
                sent: Mutex::default(),
            }
        }

        fn post(&self, body: Value) -> std::future::Ready<Result<Reply, GitHubError>> {
            let search = body["variables"]["q"].as_str().unwrap_or_default();
            let data = if search.contains("reviewed-by:@me") {
                search_data(self.reviewed.clone(), None)
            } else if search.contains("involves:@me") {
                search_data(self.involves.clone(), None)
            } else {
                self.check.clone()
            };
            self.sent.lock().unwrap().push(body);
            std::future::ready(Ok(ok(data)))
        }

        fn searches(&self) -> Vec<String> {
            let sent = self.sent.lock().unwrap();
            sent.iter()
                .filter_map(|b| b["variables"]["q"].as_str().map(str::to_owned))
                .collect()
        }
    }

    #[test]
    fn search_query_scopes_to_owner_or_repos() {
        assert_eq!(
            search_string(&q(&[]), Scope::Org, "involves:@me"),
            "is:pr involves:@me org:acme-co updated:>=2026-10-16T04:00:00Z"
        );
        assert!(
            search_string(&q(&["web", "api"]), Scope::Org, "reviewed-by:@me")
                .contains("repo:acme-co/web repo:acme-co/api")
        );
        assert!(search_string(&q(&[]), Scope::User, "involves:@me").contains("user:acme-co"));
    }

    #[test]
    fn roles_follow_the_spec() {
        let merged = pr_node(1, ROBB, json!({ "mergedAt": AT }));
        assert_eq!(role_of(&merged), Some(Role::Worked));
        let own_commented = pr_node(
            2,
            ROBB,
            json!({ "comments": { "nodes": [comment(ROBB, AT)] } }),
        );
        assert_eq!(role_of(&own_commented), Some(Role::Worked));
        let paired = pr_node(
            3,
            "dana",
            json!({
                "commits": { "nodes": [commit(ROBB, AT)] },
                "reviews": { "nodes": [{ "submittedAt": AT }] },
            }),
        );
        assert_eq!(role_of(&paired), Some(Role::Worked));
        let approved = pr_node(
            4,
            "dana",
            json!({ "reviews": { "nodes": [{ "submittedAt": AT, "state": "APPROVED" }] } }),
        );
        assert_eq!(role_of(&approved), Some(Role::Reviewed));
        let discussed = pr_node(
            5,
            "dana",
            json!({ "comments": { "nodes": [comment(ROBB, AT)] } }),
        );
        assert_eq!(role_of(&discussed), Some(Role::Reviewed));
        // Opened after the window, with a commit of mine inside it: still worked.
        let opened_later = pr_node(
            8,
            "dana",
            json!({ "createdAt": "2026-10-18T12:00:00Z", "commits": { "nodes": [commit(ROBB, AT)] } }),
        );
        assert_eq!(role_of(&opened_later), Some(Role::Worked));
        // Opened in the window, with only the author's own commits from before it.
        let opened = pr_node(
            6,
            ROBB,
            json!({ "createdAt": AT, "commits": { "nodes": [commit(ROBB, "2026-10-15T12:00:00Z")] } }),
        );
        assert_eq!(role_of(&opened), None);
        // Review requested: the day's activity is all someone else's.
        let requested = pr_node(
            7,
            "dana",
            json!({
                "comments": { "nodes": [comment("dana", AT)] },
                "commits": { "nodes": [commit("dana", AT)] },
            }),
        );
        assert_eq!(role_of(&requested), None);
    }

    #[test]
    fn roles_count_review_replies_on_my_own_pr_as_worked() {
        // GitHub records replies to review threads as the replier's COMMENTED review.
        let replied = |at: &str| {
            pr_node(
                1,
                ROBB,
                json!({ "reviews": { "nodes": [{ "submittedAt": at, "state": "COMMENTED" }] } }),
            )
        };
        assert_eq!(role_of(&replied(AT)), Some(Role::Worked));
        assert_eq!(role_of(&replied("2026-10-16T03:59:59Z")), None);
        assert_eq!(role_of(&replied("2026-10-17T04:00:00Z")), None);
    }

    #[test]
    fn roles_match_logins_ignoring_case_and_skip_unlinked_commits() {
        let shouty = pr_node(
            1,
            "dana",
            json!({ "comments": { "nodes": [comment("Robb", AT)] } }),
        );
        assert_eq!(role_of(&shouty), Some(Role::Reviewed));
        let unlinked = json!({ "commit": { "authoredDate": AT, "author": { "user": null } } });
        let pr = pr_node(2, "dana", json!({ "commits": { "nodes": [unlinked] } }));
        assert_eq!(role_of(&pr), None);
    }

    #[test]
    fn roles_ignore_events_outside_the_window() {
        let end = "2026-10-17T04:00:00Z";
        let before = "2026-10-16T03:59:59Z";
        let start = "2026-10-16T04:00:00Z";
        let reviewed_at_end = pr_node(
            1,
            "dana",
            json!({ "reviews": { "nodes": [{ "submittedAt": end }] } }),
        );
        assert_eq!(role_of(&reviewed_at_end), None);
        let commented_before = pr_node(
            2,
            "dana",
            json!({ "comments": { "nodes": [comment(ROBB, before)] } }),
        );
        assert_eq!(role_of(&commented_before), None);
        let committed_at_end = pr_node(
            3,
            "dana",
            json!({ "commits": { "nodes": [commit(ROBB, end)] } }),
        );
        assert_eq!(role_of(&committed_at_end), None);
        let merged_before = pr_node(4, ROBB, json!({ "mergedAt": before }));
        assert_eq!(role_of(&merged_before), None);
        let unsubmitted = pr_node(
            5,
            "dana",
            json!({ "reviews": { "nodes": [{ "submittedAt": null }] } }),
        );
        assert_eq!(role_of(&unsubmitted), None);
        // The start is inside the window.
        let commented_at_start = pr_node(
            6,
            "dana",
            json!({ "comments": { "nodes": [comment(ROBB, start)] } }),
        );
        assert_eq!(role_of(&commented_at_start), Some(Role::Reviewed));
    }

    #[test]
    fn search_reads_prs_and_the_next_cursor() {
        let nodes = vec![
            pr_node(302, ROBB, json!({ "mergedAt": AT })),
            pr_node(303, "dana", json!({})),
        ];
        let page = parse_search(&ok(search_data(nodes, Some("c1"))), ROBB, &q(&[])).unwrap();
        assert_eq!(page.prs, [activity(302, Role::Worked)]);
        assert_eq!(page.next.as_deref(), Some("c1"));
        let last = parse_search(&ok(search_data(vec![], None)), ROBB, &q(&[])).unwrap();
        assert_eq!(last.next, None);
        assert_eq!(
            parse_search(&ok(json!({ "data": { "search": null } })), ROBB, &q(&[])).err(),
            Some(GitHubError::Unexpected(200))
        );
    }

    #[test]
    fn search_body_pages_with_the_viewer_login() {
        let body = search_body("is:pr involves:@me org:acme-co", ROBB, Some("c1"));
        assert_eq!(
            body["variables"],
            json!({ "q": "is:pr involves:@me org:acme-co", "login": ROBB, "after": "c1" })
        );
        let query = body["query"].as_str().unwrap();
        assert!(query.contains("search(type: ISSUE, query: $q, first: 20, after: $after)"));
        // Newest first: the viewer's reviews in the window are the latest ones on a long PR.
        assert!(query.contains("reviews(author: $login, last: 100)"));
    }

    #[test]
    fn activity_dedupes_prs_across_searches() {
        let merged = pr_node(1, ROBB, json!({ "mergedAt": AT }));
        let reviewed = pr_node(
            2,
            "dana",
            json!({ "reviews": { "nodes": [{ "submittedAt": AT }] } }),
        );
        let canned = Canned::new(
            check_data("Organization", 3),
            vec![merged, reviewed.clone()],
            vec![reviewed],
        );
        let found = block_on(gather(|body| canned.post(body), &q(&[]))).unwrap();
        assert_eq!(
            found,
            GitHubActivity {
                prs: vec![activity(1, Role::Worked), activity(2, Role::Reviewed)],
                truncated: false,
                private_visible: true,
            }
        );
        let day = "updated:>=2026-10-16T04:00:00Z";
        assert_eq!(
            canned.searches(),
            [
                format!("is:pr involves:@me org:acme-co {day}"),
                format!("is:pr reviewed-by:@me org:acme-co {day}"),
            ]
        );
    }

    #[test]
    fn activity_keeps_only_the_queried_owner_and_repos() {
        let foreign = |mut node: Value, owner: &str, repo: &str| {
            node["repository"] = json!({ "name": repo, "owner": { "login": owner } });
            node
        };
        let mine = |n| pr_node(n, ROBB, json!({ "mergedAt": AT }));
        let nodes = vec![
            mine(1),
            foreign(mine(2), "other-co", "web"),
            foreign(mine(3), "ACME-CO", "api"),
            foreign(mine(4), "acme-co", "billing"),
        ];
        let mut check = check_data("Organization", 1);
        check["data"]["r0"] = json!({ "id": 1 });
        check["data"]["r1"] = json!({ "id": 2 });
        let canned = Canned::new(check, nodes, vec![]);
        let found = block_on(gather(|body| canned.post(body), &q(&["web", "API"]))).unwrap();
        let numbers: Vec<u64> = found.prs.iter().map(|p| p.pr.number).collect();
        assert_eq!(numbers, [1, 3]);
        let whole = block_on(gather(|body| canned.post(body), &q(&[]))).unwrap();
        let numbers: Vec<u64> = whole.prs.iter().map(|p| p.pr.number).collect();
        assert_eq!(numbers, [1, 3, 4]);
    }

    #[test]
    fn activity_searches_a_users_repos_with_user() {
        let canned = Canned::new(check_data("User", 1), vec![], vec![]);
        block_on(gather(|body| canned.post(body), &q(&[]))).unwrap();
        assert!(canned
            .searches()
            .iter()
            .all(|s| s.contains(" user:acme-co ")));
    }

    #[test]
    fn activity_stops_at_an_owner_or_repo_it_cant_see() {
        let missing_owner =
            json!({ "data": { "viewer": { "login": ROBB }, "repositoryOwner": null } });
        let canned = Canned::new(missing_owner, vec![], vec![]);
        assert_eq!(
            block_on(gather(|body| canned.post(body), &q(&["web"]))),
            Err(GitHubError::NotVisible {
                owner: "acme-co".into(),
                repo: None
            })
        );
        assert!(canned.searches().is_empty());
    }

    #[test]
    fn activity_warns_when_no_private_repos_are_visible() {
        let unlisted = Canned::new(check_data("Organization", 0), vec![], vec![]);
        let found = block_on(gather(|body| unlisted.post(body), &q(&[]))).unwrap();
        assert!(!found.private_visible);
        let mut listed_data = check_data("Organization", 0);
        listed_data["data"]["r0"] = json!({ "name": "web" });
        let listed = Canned::new(listed_data, vec![], vec![]);
        let found = block_on(gather(|body| listed.post(body), &q(&["web"]))).unwrap();
        assert!(found.private_visible, "listed repos were checked by name");

        let worked = activity(1, Role::Worked);
        let public_only = FakeGitHub::with(Ok(GitHubActivity {
            prs: vec![worked.clone()],
            truncated: false,
            private_visible: false,
        }));
        assert_eq!(
            block_on(fetch(&saved("t"), &public_only, &q(&[]))),
            Ok(GitHubFound {
                prs: vec![worked.clone()],
                notice: Some(
                    "This token sees no private repos in acme-co; if that's unexpected, the org may still need to approve it."
                        .into()
                ),
            })
        );
        let private = FakeGitHub::with(Ok(GitHubActivity {
            prs: vec![worked.clone()],
            truncated: false,
            private_visible: true,
        }));
        assert_eq!(
            block_on(fetch(&saved("t"), &private, &q(&["web"]))),
            Ok(GitHubFound {
                prs: vec![worked],
                notice: None,
            })
        );
    }

    #[test]
    fn check_body_asks_for_each_repo_by_variable() {
        let body = check_body("acme-co", &repos(&["web", "api"]));
        assert_eq!(
            body["variables"],
            json!({ "owner": "acme-co", "r0": "web", "r1": "api" })
        );
        let query = body["query"].as_str().unwrap();
        assert!(query.starts_with("query Check($owner: String!, $r0: String!, $r1: String!)"));
        assert!(query.contains("repositoryOwner(login: $owner)"));
        let pulls = "pullRequests(first: 1) { totalCount nodes { commits(first: 1) { nodes { commit { oid } } } } }";
        assert!(query.contains(&format!(
            "repositories(privacy: PRIVATE, first: 1) {{ totalCount nodes {{ {pulls} }} }}"
        )));
        assert!(query.contains(&format!(
            "r1: repository(owner: $owner, name: $r1) {{ name {pulls} }}"
        )));
    }

    /// GitHub's refusal of a field the token has no permission for, at `path`.
    fn forbidden(path: Value) -> Value {
        json!([{
            "type": "FORBIDDEN",
            "path": path,
            "message": "Resource not accessible by personal access token",
        }])
    }

    #[test]
    fn verify_reports_a_token_without_pull_request_access() {
        // A listed repo: its PR probe is refused, nulling the alias.
        let mut listed = check_data("Organization", 2);
        listed["data"]["r0"] = Value::Null;
        listed["errors"] = forbidden(json!(["r0", "pullRequests"]));
        assert_eq!(
            parse_verify(&ok(listed), "acme-co", &repos(&["web"])),
            Err(GitHubError::NoPullRequestAccess)
        );
        // No repos listed: the probe on the owner's first private repo is refused.
        let mut unlisted = check_data("Organization", 2);
        unlisted["data"]["repositoryOwner"]["repositories"]["nodes"] = json!([null]);
        unlisted["errors"] = json!([{
            "path": ["repositoryOwner", "repositories", "nodes", 0, "pullRequests"],
            "message": "Resource not accessible by personal access token",
        }]);
        assert_eq!(
            parse_verify(&ok(unlisted), "acme-co", &[]),
            Err(GitHubError::NoPullRequestAccess)
        );
        // Refused elsewhere is GitHub's own error, not a PR permission.
        let mut elsewhere = check_data("Organization", 2);
        elsewhere["errors"] = forbidden(json!(["viewer"]));
        assert_eq!(
            parse_verify(&ok(elsewhere), "acme-co", &[]),
            Err(GitHubError::GitHub(
                "Resource not accessible by personal access token (at viewer)".into()
            ))
        );
    }

    #[test]
    fn a_token_without_contents_is_named_on_save_and_on_suggest() {
        // Save: the probe reads one PR's first commit, and GitHub refuses the commit node.
        let commit_probe = json!([
            "repositoryOwner",
            "repositories",
            "nodes",
            0,
            "pullRequests",
            "nodes",
            0,
            "commits",
            "nodes",
            0
        ]);
        let mut probe = check_data("Organization", 2);
        probe["errors"] = forbidden(commit_probe.clone());
        assert_eq!(
            parse_verify(&ok(probe), "acme-co", &[]),
            Err(GitHubError::NoContentsAccess)
        );
        // Suggest: refused the same way on a found PR's commits.
        let mut page = search_data(vec![], None);
        page["errors"] = forbidden(json!(["search", "nodes", 0, "commits", "nodes", 0]));
        assert_eq!(
            parse_search(&ok(page), ROBB, &q(&[])).err(),
            Some(GitHubError::NoContentsAccess)
        );
        // Missing Pull requests too: that one is named first.
        let mut both = check_data("Organization", 2);
        both["errors"] = json!([
            forbidden(commit_probe)[0].clone(),
            forbidden(json!(["r0", "pullRequests"]))[0].clone()
        ]);
        assert_eq!(
            parse_verify(&ok(both), "acme-co", &[]),
            Err(GitHubError::NoPullRequestAccess)
        );
    }

    #[test]
    fn activity_stops_at_a_token_without_pull_request_access() {
        let mut refused = check_data("Organization", 2);
        refused["data"]["repositoryOwner"]["repositories"]["nodes"] = json!([null]);
        refused["errors"] = forbidden(json!([
            "repositoryOwner",
            "repositories",
            "nodes",
            0,
            "pullRequests"
        ]));
        let canned = Canned::new(refused, vec![], vec![]);
        assert_eq!(
            block_on(gather(|body| canned.post(body), &q(&[]))),
            Err(GitHubError::NoPullRequestAccess)
        );
        assert!(canned.searches().is_empty());
    }

    #[test]
    fn verify_reports_a_missing_repo_as_not_visible() {
        let mut data = check_data("Organization", 2);
        data["data"]["r0"] = json!({ "name": "web" });
        data["data"]["r1"] = Value::Null;
        // As GitHub reports a repository it can't resolve: a null beside a NOT_FOUND error.
        data["errors"] = json!([{
            "type": "NOT_FOUND",
            "path": ["r1"],
            "message": "Could not resolve to a Repository with the name 'acme-co/api'.",
        }]);
        assert_eq!(
            parse_verify(&ok(data), "acme-co", &repos(&["web", "api"])),
            Err(GitHubError::NotVisible {
                owner: "acme-co".into(),
                repo: Some("api".into())
            })
        );
        let no_owner = json!({ "data": { "viewer": { "login": ROBB }, "repositoryOwner": null } });
        assert_eq!(
            parse_verify(&ok(no_owner), "acme-c0", &[]),
            Err(GitHubError::NotVisible {
                owner: "acme-c0".into(),
                repo: None
            })
        );
    }

    #[test]
    fn verify_warns_without_private_repos() {
        assert_eq!(
            parse_verify(&ok(check_data("Organization", 0)), "acme-co", &[]),
            Ok(Verified {
                login: ROBB.into(),
                expires: None,
                warning: Some(no_private("acme-co")),
            })
        );
        let mut listed = check_data("Organization", 0);
        listed["data"]["r0"] = json!({ "name": "web" });
        assert_eq!(
            parse_verify(&ok(listed), "acme-co", &repos(&["web"])).map(|v| v.warning),
            Ok(None)
        );
        assert_eq!(
            parse_verify(&ok(check_data("User", 4)), "acme-co", &[]).map(|v| v.warning),
            Ok(None)
        );
    }

    #[test]
    fn verify_reads_login_and_expiry_header() {
        let body = check_data("Organization", 1).to_string();
        let expiring = reply_with(200, &[(EXPIRES_HEADER, "2027-01-15 00:00:00 UTC")], &body);
        assert_eq!(
            parse_verify(&expiring, "acme-co", &[]),
            Ok(Verified {
                login: ROBB.into(),
                expires: Some("2027-01-15T00:00:00Z".into()),
                warning: None,
            })
        );
        let garbled = reply_with(200, &[(EXPIRES_HEADER, "next Tuesday")], &body);
        assert_eq!(
            parse_verify(&garbled, "acme-co", &[]).map(|v| v.expires),
            Ok(None)
        );
        let lasting = reply_with(200, &[], &body);
        assert_eq!(
            parse_verify(&lasting, "acme-co", &[]).map(|v| v.expires),
            Ok(None)
        );
    }

    #[test]
    fn errors_map_like_linear() {
        let data = |reply: Reply| reply_data(&reply).err();
        let bad_credentials = r#"{"message":"Bad credentials","documentation_url":"https://docs.github.com/graphql","status":"401"}"#;
        assert_eq!(
            data(reply_with(401, &[], bad_credentials)),
            Some(GitHubError::Unauthorized)
        );
        let rate_limited = r#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded for user ID 1."}]}"#;
        assert_eq!(
            data(reply_with(200, &[], rate_limited)),
            Some(GitHubError::RateLimited)
        );
        // Documented primary limit: a 200 with an error and no requests left.
        let any_error = r#"{"errors":[{"message":"API rate limit exceeded"}]}"#;
        assert_eq!(
            data(reply_with(
                200,
                &[("x-ratelimit-remaining", "0")],
                any_error
            )),
            Some(GitHubError::RateLimited)
        );
        assert_eq!(
            data(reply_with(403, &[("x-ratelimit-remaining", "0")], "{}")),
            Some(GitHubError::RateLimited)
        );
        // Documented secondary limit: a 403 that says when to retry.
        assert_eq!(
            data(reply_with(403, &[("retry-after", "60")], "{}")),
            Some(GitHubError::RateLimited)
        );
        assert_eq!(
            data(reply_with(429, &[], "Too Many Requests")),
            Some(GitHubError::RateLimited)
        );
        assert_eq!(
            data(reply_with(200, &[], "<html>Sign in to the Wi-Fi</html>")),
            Some(GitHubError::Unexpected(200))
        );
        assert_eq!(
            data(reply_with(502, &[], "Bad gateway")),
            Some(GitHubError::Unexpected(502))
        );
        assert_eq!(
            data(reply_with(403, &[], r#"{"message":"Forbidden"}"#)),
            Some(GitHubError::Unexpected(403))
        );
        let forbidden = r#"{"data":{"search":null},"errors":[{"type":"FORBIDDEN","message":"Resource not accessible by personal access token"}]}"#;
        assert_eq!(
            data(reply_with(200, &[], forbidden)),
            Some(GitHubError::GitHub(
                "Resource not accessible by personal access token".into()
            ))
        );
        // The refused field is named, so a missing permission can be traced.
        let on_field = r#"{"data":{"search":null},"errors":[{"type":"FORBIDDEN","message":"Resource not accessible by personal access token","path":["search","nodes",3,"repository"]}]}"#;
        assert_eq!(
            data(reply_with(200, &[], on_field)),
            Some(GitHubError::GitHub(
                "Resource not accessible by personal access token (at search.nodes.3.repository)"
                    .into()
            ))
        );
        // The request that used the last of the limit still answered.
        let last_allowed = reply_with(
            200,
            &[("x-ratelimit-remaining", "0")],
            r#"{"data":{"viewer":{"login":"robb"}}}"#,
        );
        assert!(reply_data(&last_allowed).is_ok());
    }

    #[test]
    fn errors_read_as_the_spec_says() {
        let not_visible = |repo: Option<&str>| GitHubError::NotVisible {
            owner: "acme-co".into(),
            repo: repo.map(Into::into),
        };
        assert_eq!(
            not_visible(None).to_string(),
            "This token can't see acme-co. The org may still need to approve the token, may block fine-grained tokens, or the owner may be misspelled."
        );
        assert_eq!(
            not_visible(Some("api")).to_string(),
            "This token can't see acme-co/api. The org may still need to approve the token, may block fine-grained tokens, or the owner may be misspelled."
        );
        assert_eq!(
            GitHubError::Unauthorized.to_string(),
            "GitHub didn't accept this token. Check that it hasn't expired or been revoked."
        );
        assert_eq!(
            GitHubError::Offline("dns error".into()).to_string(),
            "Couldn't reach GitHub (dns error). Check your internet connection and try again."
        );
        assert_eq!(
            GitHubError::RateLimited.to_string(),
            "GitHub's rate limit was reached. Try again in a few minutes."
        );
        assert_eq!(
            GitHubError::GitHub("x".into()).to_string(),
            "GitHub returned an error: x"
        );
        assert_eq!(
            GitHubError::Unexpected(500).to_string(),
            "Unexpected response from GitHub (HTTP 500)."
        );
        assert_eq!(
            GitHubError::Setup("no TLS".into()).to_string(),
            "Couldn't set up the connection to GitHub: no TLS"
        );
        assert_eq!(
            GitHubError::NoPullRequestAccess.to_string(),
            "This token can't read pull requests. Give it Pull requests: Read-only access."
        );
    }

    #[test]
    fn request_sends_a_bearer_token_to_github() {
        let request = Client::new()
            .unwrap()
            .request(
                "github_pat_abc",
                &json!({ "query": "{ viewer { login } }" }),
            )
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert_eq!(request.url().as_str(), ENDPOINT);
        assert_eq!(request.headers()[AUTHORIZATION], "Bearer github_pat_abc");
        assert!(request.headers()[AUTHORIZATION].is_sensitive());
        assert_eq!(request.headers()[USER_AGENT], "TimeKeeper");
    }

    #[test]
    fn a_token_that_cant_be_a_header_is_refused_without_echoing_it() {
        // Closed loopback port: refusal happens before any request, but never reach the network.
        let client = Client {
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            endpoint: "http://127.0.0.1:9/graphql".into(),
        };
        let err = block_on(client.verify("github_pat\nsecret", "acme-co", &[])).unwrap_err();
        assert_eq!(err, GitHubError::Unauthorized);
        assert!(!err.to_string().contains("secret"));
    }

    #[test]
    fn unreachable_is_offline() {
        // Bind then drop, so the port is closed and nothing is listening.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // No proxy: a system or env proxy would answer for 127.0.0.1 instead.
        let client = Client {
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(TIMEOUT)
                .build()
                .unwrap(),
            endpoint: format!("http://127.0.0.1:{port}/graphql"),
        };
        let err = block_on(client.activity("github_pat_secret", &q(&[]))).unwrap_err();
        assert!(
            matches!(&err, GitHubError::Offline(reason) if !reason.is_empty() && !reason.contains("secret")),
            "{err:?}"
        );
    }

    #[test]
    fn a_client_that_failed_to_build_reports_it_instead_of_calling() {
        let broken: Result<FakeGitHub, String> = Err("no TLS".into());
        assert_eq!(
            block_on(broken.verify("t", "acme-co", &[])),
            Err(GitHubError::Setup("no TLS".into()))
        );
        assert_eq!(
            block_on(broken.activity("t", &q(&[]))),
            Err(GitHubError::Setup("no TLS".into()))
        );
        let ready: Result<FakeGitHub, String> = Ok(FakeGitHub::with(Ok(GitHubActivity::default())));
        assert_eq!(
            block_on(ready.verify("t", "acme-co", &[])).map(|v| v.login),
            Ok(ROBB.into())
        );
    }

    fn pr_page(number: u64, next: Option<&str>) -> SearchPage {
        SearchPage {
            prs: vec![activity(number, Role::Worked)],
            next: next.map(Into::into),
        }
    }

    #[test]
    fn pages_stop_at_the_cap_and_mark_truncated() {
        let mut cursors = Vec::new();
        let (prs, truncated) = block_on(collect_pages(|after| {
            cursors.push(after);
            let n = cursors.len() as u64;
            async move { Ok(pr_page(n, Some("more"))) }
        }))
        .unwrap();
        assert_eq!(cursors.len(), MAX_PAGES);
        assert_eq!(cursors[0], None);
        assert_eq!(cursors[1].as_deref(), Some("more"));
        assert_eq!(prs.len(), MAX_PAGES);
        assert!(truncated);

        let (prs, truncated) = block_on(collect_pages(|_| async { Ok(pr_page(1, None)) })).unwrap();
        assert_eq!(prs.len(), 1);
        assert!(!truncated);
    }

    #[test]
    fn pages_keep_what_came_back_when_a_later_one_fails() {
        let mut calls = 0;
        let (prs, truncated) = block_on(collect_pages(|_| {
            calls += 1;
            let reply = match calls {
                1 => Ok(pr_page(1, Some("c1"))),
                _ => Err(GitHubError::RateLimited),
            };
            async move { reply }
        }))
        .unwrap();
        assert_eq!(prs, [activity(1, Role::Worked)]);
        assert!(truncated);
        let first = block_on(collect_pages(|_| async { Err(GitHubError::RateLimited) }));
        assert_eq!(first, Err(GitHubError::RateLimited));
    }

    #[test]
    fn fetch_without_a_token_asks_nothing() {
        let api = FakeGitHub::with(Ok(GitHubActivity::default()));
        assert_eq!(
            block_on(fetch(&FakeVault::default().entry("github"), &api, &q(&[]))),
            Err("No GitHub token is saved.".into())
        );
        assert!(api.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn fetch_uses_the_saved_token_and_notes_truncation() {
        let api = FakeGitHub::with(Ok(GitHubActivity {
            prs: vec![],
            truncated: true,
            private_visible: true,
        }));
        assert_eq!(
            block_on(fetch(&saved("github_pat_saved"), &api, &q(&[]))),
            Ok(GitHubFound {
                prs: vec![],
                notice: Some("GitHub had more activity than this; some PRs are missing.".into()),
            })
        );
        assert_eq!(*api.asked.lock().unwrap(), ["github_pat_saved"]);
        let both = FakeGitHub::with(Ok(GitHubActivity {
            prs: vec![],
            truncated: true,
            private_visible: false,
        }));
        assert_eq!(
            block_on(fetch(&saved("t"), &both, &q(&[]))).map(|f| f.notice),
            Ok(Some(format!("{} {TRUNCATED}", no_private("acme-co"))))
        );
    }

    #[test]
    fn fetch_reports_github_errors_for_the_ui() {
        for e in [
            GitHubError::RateLimited,
            GitHubError::NotVisible {
                owner: "acme-co".into(),
                repo: Some("api".into()),
            },
        ] {
            let api = FakeGitHub::with(Err(e.clone()));
            assert_eq!(
                block_on(fetch(&saved("t"), &api, &q(&[]))),
                Err(e.to_string())
            );
        }
    }
}
