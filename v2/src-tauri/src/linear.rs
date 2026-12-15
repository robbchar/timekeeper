//! Linear's GraphQL API. Only this module makes network calls, and only to `ENDPOINT`.
//! The key reaches Linear and the keychain; the UI only ever gets its last four characters.

use crate::evidence::{PrRef, Ticket};
use crate::keychain::SecretStore;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use std::future::Future;
use std::time::Duration;

pub const ENDPOINT: &str = "https://api.linear.app/graphql";
const TIMEOUT: Duration = Duration::from_secs(15);
const NO_KEY: &str = "No Linear API key is saved.";
const EMPTY_KEY: &str = "Paste a Linear API key first.";
/// Pages fetched before giving up, so a broad day can't run into Linear's rate limit.
/// 20 pages of 10 issues still covers 200 issues.
const MAX_PAGES: usize = 20;
const TRUNCATED: &str = "Linear had more activity than this; some issues are missing.";
const TRUNCATED_ANY_TEAM: &str =
    "Linear had more activity than this. Set a team key in Settings to narrow it.";

#[derive(Debug, Clone, PartialEq)]
pub enum LinearError {
    /// The request never got a reply; holds the underlying reason.
    Offline(String),
    Unauthorized,
    RateLimited,
    Linear(String),
    Unexpected(u16),
    /// The HTTP client couldn't be built at startup (e.g. TLS or proxy setup failed).
    Setup(String),
}

impl std::fmt::Display for LinearError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Offline(reason) => write!(
                f,
                "Couldn't reach Linear ({reason}). Check your internet connection and try again."
            ),
            Self::Unauthorized => f.write_str(
                "Linear didn't accept this key. Check that it's a personal API key that hasn't been revoked.",
            ),
            Self::RateLimited => {
                f.write_str("Linear's rate limit was reached. Try again in a few minutes.")
            }
            Self::Linear(message) => write!(f, "Linear returned an error: {message}"),
            Self::Unexpected(status) => {
                write!(f, "Unexpected response from Linear (HTTP {status}).")
            }
            Self::Setup(reason) => write!(f, "Couldn't set up the connection to Linear: {reason}"),
        }
    }
}

/// The span of one local day, as UTC instants: `start` inclusive, `end` exclusive.
#[derive(Debug, Clone, PartialEq)]
pub struct ActivityQuery {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Only this team's issues; `None` means any team.
    pub team_key: Option<String>,
}

impl ActivityQuery {
    fn contains(&self, at: &str) -> bool {
        DateTime::parse_from_rfc3339(at)
            .is_ok_and(|t| (self.start..self.end).contains(&t.with_timezone(&Utc)))
    }
}

/// What the viewer did to one issue during the queried day.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IssueActivity {
    pub identifier: String,
    /// States the viewer moved the issue to, in order.
    pub moved_to: Vec<String>,
    pub commented: bool,
    /// Linked GitHub PRs updated that day.
    pub prs: Vec<PrRef>,
    /// The issue's first label, which names its group in the notes.
    pub label: Option<String>,
    /// The Linear project, the group name for unlabelled issues.
    pub project: Option<String>,
}

impl IssueActivity {
    /// The issue as evidence, grouped by its label, else its project.
    pub fn ticket(&self) -> Ticket {
        Ticket {
            key: self.identifier.clone(),
            group: self.label.clone().or_else(|| self.project.clone()),
            prs: self.prs.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Activity {
    pub issues: Vec<IssueActivity>,
    /// More matching issues than `MAX_PAGES` holds, or Linear failed partway through.
    pub truncated: bool,
}

pub trait LinearApi {
    /// The name of the Linear user `key` belongs to.
    fn viewer(&self, key: &str) -> impl Future<Output = Result<String, LinearError>> + Send;
    /// The issues the key's user moved, commented on or had a PR change on in `query`'s span.
    fn activity(
        &self,
        key: &str,
        query: &ActivityQuery,
    ) -> impl Future<Output = Result<Activity, LinearError>> + Send;
    /// The issues with these keys (`GRE-302`), in one request; unknown keys are left out.
    fn tickets_by_key(
        &self,
        key: &str,
        keys: &[String],
    ) -> impl Future<Output = Result<Vec<Ticket>, LinearError>> + Send;
}

/// A client that failed to build at startup; Linear stays unavailable but the app still runs.
impl<T: LinearApi + Sync> LinearApi for Result<T, String> {
    async fn viewer(&self, key: &str) -> Result<String, LinearError> {
        match self {
            Ok(api) => api.viewer(key).await,
            Err(reason) => Err(LinearError::Setup(reason.clone())),
        }
    }
    async fn activity(&self, key: &str, query: &ActivityQuery) -> Result<Activity, LinearError> {
        match self {
            Ok(api) => api.activity(key, query).await,
            Err(reason) => Err(LinearError::Setup(reason.clone())),
        }
    }
    async fn tickets_by_key(&self, key: &str, keys: &[String]) -> Result<Vec<Ticket>, LinearError> {
        match self {
            Ok(api) => api.tickets_by_key(key, keys).await,
            Err(reason) => Err(LinearError::Setup(reason.clone())),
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

    fn request(&self, key: &str, body: &Value) -> reqwest::Result<reqwest::Request> {
        // Personal API keys go in as-is; `Bearer` is only for OAuth tokens.
        self.http
            .post(&self.endpoint)
            .header(reqwest::header::AUTHORIZATION, key)
            .json(body)
            .build()
    }

    /// Sends `body` and returns the reply's status and text.
    async fn post(&self, key: &str, body: &Value) -> Result<(u16, String), LinearError> {
        // A key that can't be a header value (e.g. a pasted newline) is a bad key, not an outage.
        let request = self
            .request(key, body)
            .map_err(|_| LinearError::Unauthorized)?;
        let response = self.http.execute(request).await.map_err(offline)?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(offline)?;
        Ok((status, text))
    }
}

impl LinearApi for Client {
    async fn viewer(&self, key: &str) -> Result<String, LinearError> {
        let (status, body) = self
            .post(key, &json!({ "query": "{ viewer { name } }" }))
            .await?;
        parse_viewer(status, &body)
    }

    async fn activity(&self, key: &str, query: &ActivityQuery) -> Result<Activity, LinearError> {
        collect_pages(|after| async move {
            let (status, body) = self
                .post(key, &activity_body(query, after.as_deref()))
                .await?;
            parse_activity(status, &body, query)
        })
        .await
    }

    async fn tickets_by_key(&self, key: &str, keys: &[String]) -> Result<Vec<Ticket>, LinearError> {
        if !keys.iter().any(|k| split_key(k).is_some()) {
            return Ok(Vec::new());
        }
        let (status, body) = self.post(key, &tickets_body(keys)).await?;
        parse_tickets(status, &body)
    }
}

/// Follows cursors for up to `MAX_PAGES`. A failure after the first page keeps what came back,
/// marked truncated, instead of losing it to one bad reply.
async fn collect_pages<F, Fut>(mut fetch: F) -> Result<Activity, LinearError>
where
    F: FnMut(Option<String>) -> Fut,
    Fut: Future<Output = Result<ActivityPage, LinearError>>,
{
    let mut activity = Activity::default();
    let mut after = None;
    for n in 0..MAX_PAGES {
        let page = match fetch(after.take()).await {
            Ok(page) => page,
            Err(e) if n == 0 => return Err(e),
            Err(_) => break,
        };
        activity.issues.extend(page.issues);
        after = page.next;
        if after.is_none() {
            return Ok(activity);
        }
    }
    activity.truncated = true;
    Ok(activity)
}

// `Issue.history` can't be filtered: cast a wide net, keep only the viewer's day in `parse_activity`.
// 10 issues × 100 history entries is about 4,600 of Linear's 10,000 points per query; 25 was over.
const ACTIVITY_QUERY: &str = "query Activity(
  $filter: IssueFilter!, $comments: CommentFilter!, $attachments: AttachmentFilter!, $after: String
) {
  issues(first: 10, after: $after, filter: $filter, includeArchived: true) {
    pageInfo { hasNextPage endCursor }
    nodes {
      identifier
      assignee { isMe }
      history(first: 100) { nodes { createdAt actor { isMe } toState { name } } }
      comments(first: 1, filter: $comments) { nodes { id } }
      attachments(first: 10, filter: $attachments) { nodes { url } }
      labels(first: 1) { nodes { name } }
      project { name }
    }
  }
}";

fn activity_body(query: &ActivityQuery, after: Option<&str>) -> Value {
    let at = |t: &DateTime<Utc>| t.to_rfc3339_opts(SecondsFormat::Secs, true);
    let (start, end) = (at(&query.start), at(&query.end));
    let me = json!({ "isMe": { "eq": true } });
    let in_day = json!({ "gte": start, "lt": end });
    let since = json!({ "gte": start });
    let touched = json!({ "or": [
        { "comments": { "some": { "user": me, "createdAt": in_day } } },
        { "creator": me, "createdAt": in_day },
        { "assignee": me, "updatedAt": since },
        { "subscribers": { "some": me }, "updatedAt": since },
    ] });
    let filter = match &query.team_key {
        Some(key) => json!({ "and": [{ "team": { "key": { "eq": key } } }, touched] }),
        None => touched,
    };
    json!({
        "query": ACTIVITY_QUERY,
        "variables": {
            "filter": filter,
            "comments": { "user": me, "createdAt": in_day },
            "attachments": { "updatedAt": in_day },
            "after": after,
        },
    })
}

// One page covers `MAX_LOOKUP` keys; attachments and labels are capped like the activity query.
const TICKETS_QUERY: &str = "query Tickets($filter: IssueFilter!) {
  issues(first: 50, filter: $filter, includeArchived: true) {
    nodes {
      identifier
      attachments(first: 10) { nodes { url } }
      labels(first: 1) { nodes { name } }
      project { name }
    }
  }
}";
/// Keys looked up per request; a day's PRs rarely name more.
const MAX_LOOKUP: usize = 50;

/// Splits `GRE-302` into its team key and number; anything else can't be an issue key.
fn split_key(key: &str) -> Option<(&str, u64)> {
    let (team, number) = key.split_once('-')?;
    Some((team, number.parse().ok()?))
}

/// `id in [keys]` takes identifiers and skips unknown ones; `issue(id:)` fails the whole query on
/// one. Keys go in as variables, so nothing typed by the user becomes query text.
fn tickets_body(keys: &[String]) -> Value {
    let keys: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|k| split_key(k).is_some())
        .take(MAX_LOOKUP)
        .collect();
    json!({ "query": TICKETS_QUERY, "variables": { "filter": { "id": { "in": keys } } } })
}

/// The issues in a `TICKETS_QUERY` reply, grouped like `IssueActivity::ticket`.
fn parse_tickets(status: u16, body: &str) -> Result<Vec<Ticket>, LinearError> {
    let data = reply_data(status, body)?;
    let Some(nodes) = data["issues"]["nodes"].as_array() else {
        return Err(LinearError::Unexpected(status));
    };
    Ok(nodes.iter().map(|n| issue_base(n).ticket()).collect())
}

/// The identifier, linked PRs, label and project of an issue node.
fn issue_base(node: &Value) -> IssueActivity {
    IssueActivity {
        identifier: node["identifier"].as_str().unwrap_or_default().to_owned(),
        prs: node["attachments"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| PrRef::from_url(a["url"].as_str()?))
            .collect(),
        label: node["labels"]["nodes"][0]["name"]
            .as_str()
            .map(str::to_owned),
        project: node["project"]["name"].as_str().map(str::to_owned),
        ..IssueActivity::default()
    }
}

/// Keeps the innermost cause (DNS, refused, TLS, timeout), which says more than reqwest's summary.
fn offline(e: reqwest::Error) -> LinearError {
    let mut cause: &dyn std::error::Error = &e;
    while let Some(inner) = cause.source() {
        cause = inner;
    }
    LinearError::Offline(cause.to_string())
}

/// The `data` of a successful GraphQL reply, or the user-facing error it stands for.
fn reply_data(status: u16, body: &str) -> Result<Value, LinearError> {
    match status {
        401 => return Err(LinearError::Unauthorized),
        429 => return Err(LinearError::RateLimited),
        _ => {}
    }
    let mut json: Value =
        serde_json::from_str(body).map_err(|_| LinearError::Unexpected(status))?;
    if let Some(error) = json["errors"].get(0) {
        return Err(match error["extensions"]["code"].as_str() {
            Some("AUTHENTICATION_ERROR") => LinearError::Unauthorized,
            Some("RATELIMITED") => LinearError::RateLimited,
            _ => match error["message"].as_str() {
                Some(message) => LinearError::Linear(message.into()),
                None => LinearError::Unexpected(status),
            },
        });
    }
    match json["data"].take() {
        data @ Value::Object(_) if status == 200 => Ok(data),
        _ => Err(LinearError::Unexpected(status)),
    }
}

/// Maps Linear's reply to `{ viewer { name } }` onto the viewer's name or a user-facing error.
fn parse_viewer(status: u16, body: &str) -> Result<String, LinearError> {
    let data = reply_data(status, body)?;
    match data["viewer"]["name"].as_str() {
        Some(name) => Ok(name.into()),
        None => Err(LinearError::Unexpected(status)),
    }
}

struct ActivityPage {
    issues: Vec<IssueActivity>,
    /// The cursor for the next page, if there is one.
    next: Option<String>,
}

/// Keeps, per issue, only what the viewer did inside `query`'s span; drops issues that took no time.
fn parse_activity(
    status: u16,
    body: &str,
    query: &ActivityQuery,
) -> Result<ActivityPage, LinearError> {
    let data = reply_data(status, body)?;
    let issues = &data["issues"];
    let Some(nodes) = issues["nodes"].as_array() else {
        return Err(LinearError::Unexpected(status));
    };
    let is_me = |user: &Value| user["isMe"].as_bool() == Some(true);
    let str_of = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let mut found = Vec::new();
    for node in nodes {
        let mut history: Vec<&Value> = node["history"]["nodes"]
            .as_array()
            .map(|h| {
                h.iter()
                    .filter(|e| query.contains(&str_of(&e["createdAt"])))
                    .collect()
            })
            .unwrap_or_default();
        history.sort_by_key(|e| str_of(&e["createdAt"]));
        let mut issue = IssueActivity {
            commented: node["comments"]["nodes"]
                .as_array()
                .is_some_and(|c| !c.is_empty()),
            ..issue_base(node)
        };
        for entry in history {
            if let (true, Some(state)) = (is_me(&entry["actor"]), entry["toState"]["name"].as_str())
            {
                if issue.moved_to.last().map(String::as_str) != Some(state) {
                    issue.moved_to.push(state.to_owned());
                }
            }
        }
        // Creating or being assigned isn't work; a PR update only counts on the viewer's own issue.
        let pr_of_mine = is_me(&node["assignee"]) && !issue.prs.is_empty();
        if !issue.moved_to.is_empty() || issue.commented || pr_of_mine {
            found.push(issue);
        }
    }
    let next = match issues["pageInfo"]["hasNextPage"].as_bool() {
        Some(true) => issues["pageInfo"]["endCursor"].as_str().map(str::to_owned),
        _ => None,
    };
    Ok(ActivityPage {
        issues: found,
        next,
    })
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Connected {
    pub hint: String,
    pub viewer: String,
}

/// The key's last four characters: the only part of it the UI ever sees.
pub(crate) fn hint(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    chars[chars.len().saturating_sub(4)..].iter().collect()
}

/// Stores `key` only once Linear accepts it, so a typo never gets saved.
pub async fn save_key(
    secrets: &impl SecretStore,
    api: &impl LinearApi,
    key: &str,
) -> Result<Connected, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err(EMPTY_KEY.into());
    }
    // Before Linear sees the key, so it never leaves the machine when it can't be kept.
    secrets.writable()?;
    let viewer = api.viewer(key).await.map_err(|e| e.to_string())?;
    secrets.set(key)?;
    Ok(Connected {
        hint: hint(key),
        viewer,
    })
}

#[derive(Debug, PartialEq)]
pub struct LinearFound {
    pub tickets: Vec<Ticket>,
    /// For the user, not the notes: why the tickets may be incomplete.
    pub notice: Option<String>,
}

/// The issues the saved key's user worked on during `query`'s span, as tickets.
pub async fn fetch(
    secrets: &impl SecretStore,
    api: &impl LinearApi,
    query: &ActivityQuery,
) -> Result<LinearFound, String> {
    let key = secrets.get()?.ok_or(NO_KEY)?;
    let activity = api.activity(&key, query).await.map_err(|e| e.to_string())?;
    let notice = activity.truncated.then(|| {
        if query.team_key.is_some() {
            TRUNCATED
        } else {
            TRUNCATED_ANY_TEAM
        }
        .to_owned()
    });
    Ok(LinearFound {
        tickets: activity.issues.iter().map(IssueActivity::ticket).collect(),
        notice,
    })
}

/// The tickets named `keys` (`GRE-302`), or none without asking Linear when there are no keys.
pub async fn fetch_tickets(
    secrets: &impl SecretStore,
    api: &impl LinearApi,
    keys: &[String],
) -> Result<Vec<Ticket>, String> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let key = secrets.get()?.ok_or(NO_KEY)?;
    let mut found = api
        .tickets_by_key(&key, keys)
        .await
        .map_err(|e| e.to_string())?;
    // Linear once ignored part of a filter and sent its 50 newest; keep only what was asked.
    found.retain(|t| keys.iter().any(|k| k.eq_ignore_ascii_case(&t.key)));
    Ok(found)
}

/// The name of the user the saved key belongs to.
pub async fn test_connection(
    secrets: &impl SecretStore,
    api: &impl LinearApi,
) -> Result<String, String> {
    let key = secrets.get()?.ok_or(NO_KEY)?;
    api.viewer(&key).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::keychain::{fakes::FakeVault, Vault};
    use std::sync::Mutex;
    use tauri::async_runtime::block_on;

    fn keychain() -> impl SecretStore {
        FakeVault::default().entry("linear")
    }

    /// Answers every call with `reply` / `activity` and records the keys it was asked about.
    struct FakeLinear {
        reply: Result<String, LinearError>,
        activity: Result<Activity, LinearError>,
        asked: Mutex<Vec<String>>,
        tickets: Result<Vec<Ticket>, LinearError>,
        looked_up: Mutex<Vec<Vec<String>>>,
    }

    impl FakeLinear {
        fn replying(reply: Result<&str, LinearError>) -> Self {
            Self {
                reply: reply.map(str::to_owned),
                activity: Ok(Activity::default()),
                asked: Mutex::default(),
                tickets: Ok(Vec::new()),
                looked_up: Mutex::default(),
            }
        }

        fn with_activity(activity: Result<Activity, LinearError>) -> Self {
            Self {
                activity,
                ..Self::replying(Ok("Robb"))
            }
        }
    }

    impl LinearApi for FakeLinear {
        async fn viewer(&self, key: &str) -> Result<String, LinearError> {
            self.asked.lock().unwrap().push(key.into());
            self.reply.clone()
        }
        async fn activity(
            &self,
            key: &str,
            _query: &ActivityQuery,
        ) -> Result<Activity, LinearError> {
            self.asked.lock().unwrap().push(key.into());
            self.activity.clone()
        }
        async fn tickets_by_key(
            &self,
            key: &str,
            keys: &[String],
        ) -> Result<Vec<Ticket>, LinearError> {
            self.asked.lock().unwrap().push(key.into());
            self.looked_up.lock().unwrap().push(keys.to_vec());
            self.tickets.clone()
        }
    }

    /// 2026-10-16 in New York (UTC-4).
    fn day() -> ActivityQuery {
        ActivityQuery {
            start: "2026-10-16T04:00:00Z".parse().unwrap(),
            end: "2026-10-17T04:00:00Z".parse().unwrap(),
            team_key: None,
        }
    }

    fn issue_node(extra: Value) -> Value {
        let mut node = json!({
            "identifier": "LABS-852",
            "history": { "nodes": [] },
            "comments": { "nodes": [] },
            "attachments": { "nodes": [] },
        });
        for (k, v) in extra.as_object().unwrap() {
            node[k] = v.clone();
        }
        node
    }

    fn page(nodes: Vec<Value>, next: Option<&str>) -> String {
        json!({ "data": { "issues": {
            "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
            "nodes": nodes,
        } } })
        .to_string()
    }

    fn parse(nodes: Vec<Value>) -> Vec<IssueActivity> {
        parse_activity(200, &page(nodes, None), &day())
            .unwrap()
            .issues
    }

    // Probed from the live API with a fake key.
    const UNAUTHORIZED_BODY: &str = r#"{"errors":[{"message":"Authentication required, not authenticated","extensions":{"type":"authentication error","code":"AUTHENTICATION_ERROR","statusCode":401,"userError":true,"userPresentableMessage":"You need to authenticate to access this operation.","meta":{},"http":{"status":401}}}]}"#;

    #[test]
    fn parse_viewer_reads_the_name() {
        let body = r#"{"data":{"viewer":{"name":"Robb Charnock"}}}"#;
        assert_eq!(parse_viewer(200, body), Ok("Robb Charnock".into()));
    }

    #[test]
    fn parse_viewer_real_unauthorized_response() {
        assert_eq!(
            parse_viewer(401, UNAUTHORIZED_BODY),
            Err(LinearError::Unauthorized)
        );
    }

    #[test]
    fn parse_viewer_authentication_error_code_without_401() {
        let body =
            r#"{"errors":[{"message":"nope","extensions":{"code":"AUTHENTICATION_ERROR"}}]}"#;
        assert_eq!(parse_viewer(400, body), Err(LinearError::Unauthorized));
    }

    #[test]
    fn parse_viewer_rate_limited() {
        let body =
            r#"{"errors":[{"message":"Rate limit exceeded","extensions":{"code":"RATELIMITED"}}]}"#;
        assert_eq!(parse_viewer(400, body), Err(LinearError::RateLimited));
    }

    #[test]
    fn parse_viewer_http_429_is_rate_limited() {
        assert_eq!(
            parse_viewer(429, "Too Many Requests"),
            Err(LinearError::RateLimited)
        );
    }

    #[test]
    fn parse_viewer_other_graphql_error_keeps_the_message() {
        let body = r#"{"errors":[{"message":"Something broke","extensions":{"code":"INTERNAL"}}]}"#;
        assert_eq!(
            parse_viewer(200, body),
            Err(LinearError::Linear("Something broke".into()))
        );
    }

    #[test]
    fn parse_viewer_html_is_unexpected() {
        assert_eq!(
            parse_viewer(200, "<html>Sign in to the Wi-Fi</html>"),
            Err(LinearError::Unexpected(200))
        );
        assert_eq!(
            parse_viewer(502, "Bad gateway"),
            Err(LinearError::Unexpected(502))
        );
    }

    #[test]
    fn parse_viewer_missing_name_is_unexpected() {
        assert_eq!(
            parse_viewer(200, r#"{"data":{"viewer":null}}"#),
            Err(LinearError::Unexpected(200))
        );
    }

    #[test]
    fn errors_read_as_the_spec_says() {
        assert_eq!(
            LinearError::Offline("dns error".into()).to_string(),
            "Couldn't reach Linear (dns error). Check your internet connection and try again."
        );
        assert_eq!(
            LinearError::Unauthorized.to_string(),
            "Linear didn't accept this key. Check that it's a personal API key that hasn't been revoked."
        );
        assert_eq!(
            LinearError::RateLimited.to_string(),
            "Linear's rate limit was reached. Try again in a few minutes."
        );
        assert_eq!(
            LinearError::Linear("x".into()).to_string(),
            "Linear returned an error: x"
        );
        assert_eq!(
            LinearError::Unexpected(500).to_string(),
            "Unexpected response from Linear (HTTP 500)."
        );
    }

    #[test]
    fn request_sends_the_raw_key_to_linear() {
        let request = Client::new()
            .unwrap()
            .request("lin_api_abc", &json!({ "query": "{ viewer { name } }" }))
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert_eq!(request.url().as_str(), ENDPOINT);
        assert_eq!(
            request.headers()[reqwest::header::AUTHORIZATION],
            "lin_api_abc"
        );
    }

    #[test]
    fn viewer_rejects_a_key_that_cant_be_a_header() {
        let client = Client::new().unwrap();
        assert_eq!(
            block_on(client.viewer("lin_api\nabc")),
            Err(LinearError::Unauthorized)
        );
    }

    #[test]
    fn viewer_unreachable_is_offline() {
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
        let err = block_on(client.viewer("k")).unwrap_err();
        assert!(
            matches!(&err, LinearError::Offline(reason) if !reason.is_empty()),
            "{err:?}"
        );
    }

    #[test]
    fn a_client_that_failed_to_build_reports_it_instead_of_calling() {
        let broken: Result<FakeLinear, String> = Err("no TLS".into());
        assert_eq!(
            block_on(broken.viewer("k")),
            Err(LinearError::Setup("no TLS".into()))
        );
        assert_eq!(
            LinearError::Setup("no TLS".into()).to_string(),
            "Couldn't set up the connection to Linear: no TLS"
        );
    }

    #[test]
    fn a_built_client_answers_as_usual() {
        let ready: Result<FakeLinear, String> = Ok(FakeLinear::replying(Ok("Robb")));
        assert_eq!(block_on(ready.viewer("k")), Ok("Robb".into()));
    }

    #[test]
    fn hint_is_the_last_four_characters() {
        assert_eq!(hint("lin_api_abcd1234"), "1234");
    }

    #[test]
    fn hint_of_a_short_key() {
        assert_eq!(hint("ab"), "ab");
        assert_eq!(hint(""), "");
    }

    #[test]
    fn save_key_stores_a_key_linear_accepts() {
        let secrets = keychain();
        let api = FakeLinear::replying(Ok("Robb"));
        let connected = block_on(save_key(&secrets, &api, "  lin_api_abcd1234\n")).unwrap();
        assert_eq!(
            connected,
            Connected {
                hint: "1234".into(),
                viewer: "Robb".into()
            }
        );
        assert_eq!(
            secrets.get().unwrap().as_deref(),
            Some("lin_api_abcd1234"),
            "trimmed"
        );
        assert_eq!(*api.asked.lock().unwrap(), ["lin_api_abcd1234"]);
    }

    #[test]
    fn save_key_stores_nothing_when_linear_refuses() {
        let secrets = keychain();
        for reply in [LinearError::Unauthorized, LinearError::Offline("x".into())] {
            let api = FakeLinear::replying(Err(reply.clone()));
            let err = block_on(save_key(&secrets, &api, "lin_api_typo")).unwrap_err();
            assert_eq!(err, reply.to_string());
            assert_eq!(secrets.get().unwrap(), None);
        }
    }

    /// A store that can't keep anything, like `Keychain` outside Windows.
    struct ReadOnlyKeychain;

    impl SecretStore for ReadOnlyKeychain {
        fn get(&self) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn set(&self, _secret: &str) -> Result<(), String> {
            unreachable!("save_key checks writable() first")
        }
        fn delete(&self) -> Result<(), String> {
            Ok(())
        }
        fn writable(&self) -> Result<(), String> {
            Err("read-only".into())
        }
    }

    #[test]
    fn save_key_never_sends_a_key_it_cant_keep() {
        let api = FakeLinear::replying(Ok("Robb"));
        let err = block_on(save_key(&ReadOnlyKeychain, &api, "lin_api_abcd1234")).unwrap_err();
        assert_eq!(err, "read-only");
        assert!(api.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn save_key_refuses_an_empty_key_without_asking_linear() {
        let secrets = keychain();
        let api = FakeLinear::replying(Ok("Robb"));
        let err = block_on(save_key(&secrets, &api, "   ")).unwrap_err();
        assert_eq!(err, "Paste a Linear API key first.");
        assert!(api.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn test_connection_uses_the_saved_key() {
        let secrets = keychain();
        secrets.set("lin_api_saved").unwrap();
        let api = FakeLinear::replying(Ok("Robb"));
        assert_eq!(block_on(test_connection(&secrets, &api)), Ok("Robb".into()));
        assert_eq!(*api.asked.lock().unwrap(), ["lin_api_saved"]);
    }

    #[test]
    fn test_connection_without_a_key() {
        let api = FakeLinear::replying(Ok("Robb"));
        assert_eq!(
            block_on(test_connection(&keychain(), &api)),
            Err("No Linear API key is saved.".into())
        );
        assert!(api.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn parse_activity_keeps_my_state_changes_inside_the_day() {
        let history = json!({ "history": { "nodes": [
            // Newest first, as Linear may return them.
            { "createdAt": "2026-10-17T05:00:00.000Z", "actor": { "isMe": true }, "toState": { "name": "Done" } },
            { "createdAt": "2026-10-16T20:00:00.000Z", "actor": { "isMe": true }, "toState": { "name": "In Review" } },
            { "createdAt": "2026-10-16T18:00:00.000Z", "actor": { "isMe": false }, "toState": { "name": "Blocked" } },
            { "createdAt": "2026-10-16T14:00:00.000Z", "actor": { "isMe": true }, "toState": { "name": "In Progress" } },
            { "createdAt": "2026-10-16T03:59:59.000Z", "actor": { "isMe": true }, "toState": { "name": "Todo" } },
        ] } });
        let issues = parse(vec![issue_node(history)]);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].moved_to, ["In Progress", "In Review"]);
        assert!(!issues[0].commented);
    }

    #[test]
    fn parse_activity_collapses_repeated_moves_to_one_state() {
        let history = json!({ "history": { "nodes": [
            { "createdAt": "2026-10-16T14:00:00Z", "actor": { "isMe": true }, "toState": { "name": "In Progress" } },
            { "createdAt": "2026-10-16T15:00:00Z", "actor": { "isMe": true }, "toState": null },
            { "createdAt": "2026-10-16T16:00:00Z", "actor": { "isMe": true }, "toState": { "name": "In Progress" } },
        ] } });
        assert_eq!(
            parse(vec![issue_node(history)])[0].moved_to,
            ["In Progress"]
        );
    }

    #[test]
    fn parse_activity_drops_issues_i_only_created_or_was_assigned() {
        let assigned = json!({ "history": { "nodes": [
            { "createdAt": "2026-10-16T14:00:00Z", "actor": { "isMe": false }, "toAssignee": { "isMe": true } },
        ] } });
        let created = json!({ "creator": { "isMe": true }, "createdAt": "2026-10-16T15:00:00Z" });
        assert!(parse(vec![issue_node(assigned), issue_node(created)]).is_empty());
    }

    #[test]
    fn parse_activity_ignores_someone_elses_pr_on_an_issue_i_created() {
        let handed_off = json!({
            "creator": { "isMe": true },
            "createdAt": "2026-10-16T15:00:00Z",
            "assignee": { "isMe": false },
            "attachments": { "nodes": [{ "url": "https://github.com/o/app/pull/12" }] },
        });
        assert!(parse(vec![issue_node(handed_off)]).is_empty());
    }

    #[test]
    fn parse_activity_comments_and_prs_come_prefiltered() {
        let extra = json!({
            "comments": { "nodes": [{ "id": "c1" }] },
            "attachments": { "nodes": [
                { "url": "https://github.com/robbchar/timekeeper/pull/104" },
                { "url": "https://www.figma.com/file/abc" },
            ] },
        });
        let issues = parse(vec![issue_node(extra)]);
        assert!(issues[0].commented);
        assert_eq!(
            issues[0].prs,
            [PrRef {
                owner: "robbchar".into(),
                repo: "timekeeper".into(),
                number: 104
            }]
        );
    }

    #[test]
    fn parse_activity_reads_the_first_label_and_the_project() {
        let commented = json!({ "nodes": [{ "id": "c1" }] });
        let tagged = json!({
            "comments": commented,
            "labels": { "nodes": [{ "name": "product access isolation" }, { "name": "bug" }] },
            "project": { "name": "Elevate" },
        });
        let issues = parse(vec![issue_node(tagged)]);
        assert_eq!(issues[0].label.as_deref(), Some("product access isolation"));
        assert_eq!(issues[0].project.as_deref(), Some("Elevate"));
        let bare = parse(vec![issue_node(
            json!({ "comments": commented, "labels": { "nodes": [] }, "project": null }),
        )]);
        assert_eq!(bare[0].label, None);
        assert_eq!(bare[0].project, None);
    }

    #[test]
    fn parse_activity_drops_issues_with_nothing_from_me_that_day() {
        let other = json!({ "history": { "nodes": [
            { "createdAt": "2026-10-16T14:00:00Z", "actor": { "isMe": false }, "toState": { "name": "Done" } },
        ] } });
        assert!(parse(vec![issue_node(other), issue_node(json!({}))]).is_empty());
    }

    #[test]
    fn parse_activity_counts_a_pr_alone_only_on_my_issues() {
        let pr = json!({ "url": "https://github.com/o/app/pull/12" });
        let followed = json!({ "attachments": { "nodes": [pr] }, "assignee": { "isMe": false } });
        let mine = json!({
            "identifier": "LABS-2",
            "attachments": { "nodes": [pr] },
            "assignee": { "isMe": true },
        });
        let issues = parse(vec![issue_node(followed), issue_node(mine)]);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].identifier, "LABS-2");
        assert_eq!(
            issues[0].prs,
            [PrRef {
                owner: "o".into(),
                repo: "app".into(),
                number: 12
            }]
        );
    }

    #[test]
    fn parse_activity_reads_the_next_cursor() {
        let body = page(vec![], Some("cursor-1"));
        let next = parse_activity(200, &body, &day()).unwrap().next;
        assert_eq!(next.as_deref(), Some("cursor-1"));
        let last = parse_activity(200, &page(vec![], None), &day())
            .unwrap()
            .next;
        assert_eq!(last, None);
    }

    #[test]
    fn parse_activity_shares_viewer_error_handling() {
        assert_eq!(
            parse_activity(401, UNAUTHORIZED_BODY, &day()).err(),
            Some(LinearError::Unauthorized)
        );
        assert_eq!(
            parse_activity(429, "", &day()).err(),
            Some(LinearError::RateLimited)
        );
        assert_eq!(
            parse_activity(200, r#"{"data":{"issues":null}}"#, &day()).err(),
            Some(LinearError::Unexpected(200))
        );
    }

    #[test]
    fn activity_body_bounds_the_day_in_utc() {
        let body = activity_body(&day(), None);
        let vars = &body["variables"];
        let in_day = json!({ "gte": "2026-10-16T04:00:00Z", "lt": "2026-10-17T04:00:00Z" });
        assert_eq!(vars["comments"]["createdAt"], in_day);
        assert_eq!(vars["comments"]["user"], json!({ "isMe": { "eq": true } }));
        assert_eq!(vars["attachments"]["updatedAt"], in_day);
        assert_eq!(
            vars["filter"]["or"][0]["comments"]["some"]["createdAt"],
            in_day
        );
        assert_eq!(vars["after"], Value::Null);
        assert!(body["query"]
            .as_str()
            .unwrap()
            .starts_with("query Activity("));
    }

    #[test]
    fn activity_body_filters_by_team_and_pages_on() {
        let query = ActivityQuery {
            team_key: Some("LABS".into()),
            ..day()
        };
        let body = activity_body(&query, Some("cursor-1"));
        let filter = &body["variables"]["filter"];
        assert_eq!(
            filter["and"][0],
            json!({ "team": { "key": { "eq": "LABS" } } })
        );
        assert!(filter["and"][1]["or"].is_array());
        assert_eq!(body["variables"]["after"], "cursor-1");
    }

    #[test]
    fn tickets_body_filters_by_identifier_in_variables() {
        let keys = ["GRE-302".to_owned(), "LABS-7".to_owned(), "bad".to_owned()];
        let body = tickets_body(&keys);
        assert_eq!(
            body["variables"]["filter"],
            json!({ "id": { "in": ["GRE-302", "LABS-7"] } })
        );
        let query = body["query"].as_str().unwrap();
        assert!(query.starts_with("query Tickets($filter: IssueFilter!)"));
        assert!(!query.contains("GRE") && !query.contains("302"));
    }

    #[test]
    fn tickets_query_fits_linears_per_query_limit() {
        let tenths = complexity_tenths(TICKETS_QUERY);
        assert!(
            tenths <= 100_000,
            "TICKETS_QUERY costs {tenths} tenths of a point"
        );
    }

    #[test]
    fn parse_tickets_groups_by_label_then_project_and_keeps_prs() {
        let body = json!({ "data": { "issues": { "nodes": [
            issue_node(json!({
                "identifier": "GRE-302",
                "labels": { "nodes": [{ "name": "feature" }, { "name": "bug" }] },
                "project": { "name": "Elevate" },
                "attachments": { "nodes": [
                    { "url": "https://github.com/acme/web/pull/685" },
                    { "url": "https://www.figma.com/file/abc" },
                ] },
            })),
            issue_node(json!({
                "identifier": "GRE-9",
                "labels": { "nodes": [] },
                "project": { "name": "Elevate" },
            })),
            issue_node(json!({ "identifier": "GRE-1" })),
        ] } } })
        .to_string();
        let pr = PrRef {
            owner: "acme".into(),
            repo: "web".into(),
            number: 685,
        };
        let ticket = |key: &str, group: Option<&str>, prs| Ticket {
            key: key.into(),
            group: group.map(Into::into),
            prs,
        };
        assert_eq!(
            parse_tickets(200, &body),
            Ok(vec![
                ticket("GRE-302", Some("feature"), vec![pr]),
                ticket("GRE-9", Some("Elevate"), vec![]),
                ticket("GRE-1", None, vec![]),
            ])
        );
    }

    #[test]
    fn parse_tickets_reports_errors_and_odd_replies() {
        assert_eq!(
            parse_tickets(401, UNAUTHORIZED_BODY),
            Err(LinearError::Unauthorized)
        );
        assert_eq!(
            parse_tickets(200, r#"{"data":{"issues":null}}"#),
            Err(LinearError::Unexpected(200))
        );
    }

    #[test]
    fn fetch_tickets_asks_only_when_there_are_keys() {
        let secrets = keychain();
        secrets.set("lin_api_saved").unwrap();
        let api = FakeLinear::replying(Ok("Robb"));
        assert_eq!(block_on(fetch_tickets(&secrets, &api, &[])), Ok(vec![]));
        assert!(api.looked_up.lock().unwrap().is_empty());
        block_on(fetch_tickets(&secrets, &api, &["GRE-1".to_owned()])).unwrap();
        assert_eq!(*api.looked_up.lock().unwrap(), [["GRE-1"]]);
    }

    #[test]
    fn fetch_tickets_keeps_only_the_keys_asked_for() {
        let secrets = keychain();
        secrets.set("lin_api_saved").unwrap();
        let ticket = |key: &str| Ticket {
            key: key.into(),
            group: Some("feature".into()),
            prs: vec![],
        };
        let api = FakeLinear {
            tickets: Ok(vec![
                ticket("GRE-419"),
                ticket("GRE-302"),
                ticket("GRE-370"),
            ]),
            ..FakeLinear::replying(Ok("Robb"))
        };
        assert_eq!(
            block_on(fetch_tickets(&secrets, &api, &["gre-302".to_owned()])),
            Ok(vec![ticket("GRE-302")])
        );
    }

    #[test]
    fn a_client_that_failed_to_build_reports_it_for_lookups_too() {
        let broken: Result<FakeLinear, String> = Err("no TLS".into());
        assert_eq!(
            block_on(broken.tickets_by_key("k", &["GRE-1".to_owned()])),
            Err(LinearError::Setup("no TLS".into()))
        );
    }

    type Tokens = std::iter::Peekable<std::vec::IntoIter<String>>;

    /// Linear's documented score, in tenths of a point: a scalar is 1, an object 10, and a
    /// connection's children count `first` times. Every connection must pass `first`.
    fn complexity_tenths(query: &str) -> u64 {
        let mut tokens = Vec::new();
        let mut word = String::new();
        for c in query.chars() {
            if c.is_alphanumeric() || c == '_' || c == '$' {
                word.push(c);
                continue;
            }
            if !word.is_empty() {
                tokens.push(std::mem::take(&mut word));
            }
            if "{}():".contains(c) {
                tokens.push(c.into());
            }
        }
        let mut tokens = tokens.into_iter().peekable();
        while tokens.next_if(|t| t != "{").is_some() {}
        tokens.next();
        selection(&mut tokens, false)
    }

    /// `paged`: the enclosing field passed a literal `first`.
    fn selection(tokens: &mut Tokens, paged: bool) -> u64 {
        let mut total = 0;
        while let Some(field) = tokens.next() {
            if field == "}" {
                break;
            }
            // Unpaged, Linear charges its default page size; this scorer would charge 1.
            assert!(
                paged || (field != "nodes" && field != "edges"),
                "a connection has no literal `first`"
            );
            let mut first = None;
            if tokens.next_if_eq("(").is_some() {
                while let Some(t) = tokens.next() {
                    if t == ")" {
                        break;
                    }
                    if t == "first" {
                        tokens.next_if_eq(":");
                        first = tokens.next().and_then(|n| n.parse::<u64>().ok());
                    }
                }
            }
            total += match (tokens.next_if_eq("{").is_some(), first) {
                (false, _) => 1,
                (true, Some(n)) => n * selection(tokens, true),
                (true, None) => 10 + selection(tokens, false),
            };
        }
        total
    }

    #[test]
    fn complexity_matches_linears_documented_example() {
        let example =
            r#"{ user(id: "x") { createdIssues(first: 10) { nodes { id title createdAt } } } }"#;
        assert_eq!(complexity_tenths(example), 140);
    }

    #[test]
    #[should_panic(expected = "no literal `first`")]
    fn complexity_refuses_a_connection_without_first() {
        complexity_tenths("{ issues { nodes { id } } }");
    }

    #[test]
    fn activity_query_fits_linears_per_query_limit() {
        // Linear always rejects a single query over 10,000 points; compare in tenths, unrounded.
        let tenths = complexity_tenths(ACTIVITY_QUERY);
        assert!(
            tenths <= 100_000,
            "ACTIVITY_QUERY costs {tenths} tenths of a point"
        );
    }

    fn issue_page(id: &str, next: Option<&str>) -> ActivityPage {
        ActivityPage {
            issues: vec![IssueActivity {
                identifier: id.into(),
                ..Default::default()
            }],
            next: next.map(Into::into),
        }
    }

    #[test]
    fn collect_pages_keeps_earlier_pages_when_a_later_one_fails() {
        let mut calls = 0;
        let activity = block_on(collect_pages(|_| {
            calls += 1;
            let reply = match calls {
                1 => Ok(issue_page("A-1", Some("c1"))),
                _ => Err(LinearError::RateLimited),
            };
            async move { reply }
        }))
        .unwrap();
        assert_eq!(activity.issues[0].identifier, "A-1");
        assert!(activity.truncated);
    }

    #[test]
    fn collect_pages_reports_a_first_page_failure() {
        let result = block_on(collect_pages(|_| async { Err(LinearError::RateLimited) }));
        assert_eq!(result, Err(LinearError::RateLimited));
    }

    #[test]
    fn collect_pages_follows_cursors_and_stops_at_max_pages() {
        let mut cursors = Vec::new();
        let activity = block_on(collect_pages(|after| {
            cursors.push(after);
            let n = cursors.len();
            async move { Ok(issue_page(&format!("A-{n}"), Some("more"))) }
        }))
        .unwrap();
        assert_eq!(cursors.len(), MAX_PAGES);
        assert_eq!(cursors[0], None);
        assert_eq!(cursors[1].as_deref(), Some("more"));
        assert_eq!(activity.issues.len(), MAX_PAGES);
        assert!(activity.truncated);
    }

    #[test]
    fn fetch_turns_activity_into_tickets() {
        let secrets = keychain();
        secrets.set("lin_api_saved").unwrap();
        let issue = IssueActivity {
            identifier: "LABS-1".into(),
            commented: true,
            label: Some("access".into()),
            project: Some("Elevate".into()),
            prs: vec![PrRef {
                owner: "o".into(),
                repo: "r".into(),
                number: 7,
            }],
            ..IssueActivity::default()
        };
        let api = FakeLinear::with_activity(Ok(Activity {
            issues: vec![issue],
            truncated: true,
        }));
        assert_eq!(
            block_on(fetch(&secrets, &api, &day())),
            Ok(LinearFound {
                tickets: vec![Ticket {
                    key: "LABS-1".into(),
                    group: Some("access".into()),
                    prs: vec![PrRef {
                        owner: "o".into(),
                        repo: "r".into(),
                        number: 7,
                    }],
                }],
                notice: Some(
                    "Linear had more activity than this. Set a team key in Settings to narrow it."
                        .into()
                ),
            })
        );
        assert_eq!(*api.asked.lock().unwrap(), ["lin_api_saved"]);
    }

    #[test]
    fn fetch_keeps_the_truncation_notice_apart_from_the_tickets() {
        let secrets = keychain();
        secrets.set("k").unwrap();
        let api = FakeLinear::with_activity(Ok(Activity {
            issues: vec![],
            truncated: true,
        }));
        let query = ActivityQuery {
            team_key: Some("LABS".into()),
            ..day()
        };
        assert_eq!(
            block_on(fetch(&secrets, &api, &query)),
            Ok(LinearFound {
                tickets: vec![],
                notice: Some("Linear had more activity than this; some issues are missing.".into()),
            })
        );
        let complete = FakeLinear::with_activity(Ok(Activity::default()));
        assert_eq!(
            block_on(fetch(&secrets, &complete, &query)).map(|f| f.notice),
            Ok(None)
        );
    }

    #[test]
    fn fetch_without_a_key_asks_nothing() {
        let api = FakeLinear::with_activity(Ok(Activity::default()));
        assert_eq!(
            block_on(fetch(&keychain(), &api, &day())),
            Err("No Linear API key is saved.".into())
        );
        assert!(api.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn fetch_reports_linear_errors_for_the_ui() {
        let secrets = keychain();
        secrets.set("k").unwrap();
        for e in [
            LinearError::RateLimited,
            LinearError::Offline("dns error".into()),
        ] {
            let api = FakeLinear::with_activity(Err(e.clone()));
            assert_eq!(block_on(fetch(&secrets, &api, &day())), Err(e.to_string()));
        }
    }

    #[test]
    fn a_client_that_failed_to_build_reports_it_for_activity_too() {
        let broken: Result<FakeLinear, String> = Err("no TLS".into());
        assert_eq!(
            block_on(broken.activity("k", &day())),
            Err(LinearError::Setup("no TLS".into()))
        );
    }
}
