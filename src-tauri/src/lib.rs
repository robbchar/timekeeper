//! Tauri shell: wires `timekeeper-core` to a tray icon and the web UI.
//! Everything about the data lives in the core crate; this file only adapts it.

mod evidence;
mod github;
mod idle;
mod integrations;
mod keychain;
mod linear;
mod login;
mod navigation;
mod overrides;
mod suggest;

use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use overrides::Overrides;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, State, WindowEvent, Wry,
};
use timekeeper_core::idle::{
    idle_action, idle_threshold, last_input_across_suspend, IdleAction, IDLE_MINUTES_SETTING,
};
use timekeeper_core::{
    Entry, ImportReport, Integration, IntegrationConfig, IntegrationKind, ManualTime, Project,
    Recovered, RoundingMode, Status, Store, Totals, V1Data, WeekStart, BACKUPS_FOLDER, BACKUP_TIME,
    DB_FILE, PALETTE, ROUNDING_STEPS,
};

/// Settings the UI is allowed to write.
const UI_SETTINGS: &[&str] = &[
    "duration_format",
    "date_format",
    "week_start",
    IDLE_MINUTES_SETTING,
];

/// Release builds have no console, so panics and background failures go here, in the data dir.
const LOG_FILE: &str = "panic.log";
/// The tray's name for the app; a debug build can run beside the installed one, so it says so.
const APP_NAME: &str = if cfg!(debug_assertions) {
    "TimeKeeper (dev)"
} else {
    "TimeKeeper"
};
/// Daily automatic backups kept; older ones are deleted.
const AUTO_BACKUPS_KEPT: usize = 30;
/// How often the ticker checks for today's automatic backup.
const BACKUP_CHECK_EVERY_SECS: u64 = 60 * 60;

struct AppState {
    store: Mutex<Store>,
    startup: Startup,
    /// Where the v2 database lives, shown on the Settings page.
    data_dir: PathBuf,
    /// Where backups go; `Err` if Documents can't be found.
    backups_dir: Result<PathBuf, String>,
    /// The v1 database the import reads, at first run and from Settings.
    v1_db: PathBuf,
    /// The login entry; `None` in debug builds and where start at login isn't supported.
    login: Option<login::LoginItem>,
    /// Where integration credentials live, one entry per project and kind; never SQLite.
    vault: keychain::Keychains,
    /// `Err` if the HTTP client couldn't be built; only Linear's Save and Test fail then.
    linear: Result<linear::Client, String>,
    /// `Err` if the HTTP client couldn't be built; only GitHub's Save and Test fail then.
    github: Result<github::Client, String>,
    /// The unanswered idle prompt, once the user is back; the idle start itself is in the store.
    idle_prompt: Mutex<Option<PendingIdle>>,
}

impl AppState {
    fn lock_store(&self) -> MutexGuard<'_, Store> {
        lock_recovering(&self.store)
    }
}

// Lock recovery and the ticker's panic guard rely on unwinding; abort would make them dead code.
#[cfg(not(panic = "unwind"))]
compile_error!("TimeKeeper must be built with panic = \"unwind\"");

/// A panic while holding the lock poisons it; without this, every later call would panic too.
/// Safe because each `Store` write is one statement or one transaction, which SQLite rolls back if
/// interrupted.
fn lock_recovering<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| {
        eprintln!("store lock was poisoned by an earlier panic; recovering");
        m.clear_poison();
        poisoned.into_inner()
    })
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Startup {
    recovered: Option<Recovered>,
    imported: Option<ImportReport>,
    import_error: Option<String>,
}

/// Asks whether to keep the time between `since` and `returned_at` (UTC, RFC 3339).
#[derive(Clone, Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct IdlePrompt {
    since: String,
    returned_at: String,
}

/// The prompt the UI shows, plus what answering it needs.
struct PendingIdle {
    prompt: IdlePrompt,
    returned_at: DateTime<Utc>,
    /// Where the user went idle again while the prompt waited; asked about once it's answered.
    idle_again: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    status: Status,
    projects: Vec<Project>,
    /// Project color keys; the UI styles each with a `--project-<key>` token.
    palette: &'static [&'static str],
    /// Minutes a project can round copied durations to.
    rounding_steps: &'static [i64],
    /// The project a one-click start uses (`Store::resume_project_id`).
    resume_project_id: Option<i64>,
    settings: std::collections::HashMap<String, String>,
    startup: Startup,
    data_dir: String,
    v1_imported_at: Option<String>,
    /// Whether idle time can be detected here; the idle setting is hidden when it can't.
    idle_supported: bool,
    idle_prompt: Option<IdlePrompt>,
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}
fn local_day(t: DateTime<Utc>) -> NaiveDate {
    t.with_timezone(&Local).date_naive()
}
/// Noon on local day `d`, or an hour later if the zone skips noon.
fn local_noon(d: NaiveDate) -> DateTime<Utc> {
    let noon = d.and_hms_opt(12, 0, 0).expect("12:00:00 is a valid time");
    [noon, noon + Duration::hours(1)]
        .into_iter()
        .find_map(|t| t.and_local_timezone(Local).earliest())
        .map_or_else(|| noon.and_utc(), |t| t.with_timezone(&Utc))
}
/// Local day `d` as UTC instants: its first moment (inclusive) to the next day's (exclusive).
fn local_day_range(d: NaiveDate) -> (DateTime<Utc>, DateTime<Utc>) {
    day_range_in(&Local, d)
}
fn day_range_in<Tz: TimeZone>(tz: &Tz, d: NaiveDate) -> (DateTime<Utc>, DateTime<Utc>) {
    (
        start_of_day_in(tz, d),
        start_of_day_in(tz, d + Duration::days(1)),
    )
}
/// Midnight, or the first hour that exists if the zone skips midnight.
fn start_of_day_in<Tz: TimeZone>(tz: &Tz, d: NaiveDate) -> DateTime<Utc> {
    let midnight = d.and_hms_opt(0, 0, 0).expect("00:00:00 is a valid time");
    (0..=2)
        .map(|h| midnight + Duration::hours(h))
        .find_map(|t| t.and_local_timezone(tz.clone()).earliest())
        .map_or_else(|| midnight.and_utc(), |t| t.with_timezone(&Utc))
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// ------------------------------------------------------------------ commands

#[tauri::command]
fn snapshot(state: State<AppState>) -> Result<Snapshot, String> {
    let store = state.lock_store();
    let mut settings = std::collections::HashMap::new();
    for key in UI_SETTINGS {
        if let Some(v) = store.setting(key).map_err(err)? {
            settings.insert(key.to_string(), v);
        }
    }
    Ok(Snapshot {
        status: store.status(Utc::now()).map_err(err)?,
        projects: store.projects().map_err(err)?,
        palette: PALETTE,
        rounding_steps: ROUNDING_STEPS,
        resume_project_id: store.resume_project_id().map_err(err)?,
        settings,
        startup: state.startup.clone(),
        data_dir: state.data_dir.display().to_string(),
        v1_imported_at: store.setting("v1_imported_at").map_err(err)?,
        idle_supported: idle::supported(),
        idle_prompt: lock_recovering(&state.idle_prompt)
            .as_ref()
            .map(|p| p.prompt.clone()),
    })
}

#[tauri::command]
fn start(
    app: AppHandle,
    state: State<AppState>,
    project_id: i64,
    notes: Option<String>,
) -> Result<Status, String> {
    let status = state
        .lock_store()
        .start(project_id, notes.as_deref(), Utc::now(), today())
        .map_err(err)?;
    refresh_tray(&app, &status);
    Ok(status)
}

#[tauri::command]
fn stop(app: AppHandle, state: State<AppState>) -> Result<Status, String> {
    let status = state.lock_store().stop(Utc::now()).map_err(err)?;
    refresh_tray(&app, &status);
    Ok(status)
}

/// Keep leaves the idle time on the entry; discard trims it and keeps timing from the return.
/// A second idle stretch while the prompt waited is marked, so the next tick asks about it.
#[tauri::command]
fn answer_idle_prompt(
    app: AppHandle,
    state: State<AppState>,
    keep: bool,
) -> Result<Status, String> {
    let status = {
        let mut store = state.lock_store();
        let mut pending = lock_recovering(&state.idle_prompt);
        let now = Utc::now();
        let status = match (keep, pending.as_ref()) {
            (true, _) => store.keep_idle().and_then(|()| store.status(now)),
            (false, Some(p)) => store.discard_idle(p.returned_at, local_day(p.returned_at), now),
            (false, None) => store.status(now),
        }
        .map_err(err)?;
        if let Some(again) = pending.take().and_then(|p| p.idle_again) {
            store.mark_idle(again, now).map_err(err)?;
        }
        status
    };
    refresh_tray(&app, &status);
    Ok(status)
}

#[tauri::command]
fn entries(
    state: State<AppState>,
    from: String,
    to: String,
    project_id: Option<i64>,
) -> Result<Vec<Entry>, String> {
    let parse = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(err);
    state
        .lock_store()
        .entries(parse(&from)?, parse(&to)?, project_id, Utc::now())
        .map_err(err)
}

#[tauri::command]
fn totals(state: State<AppState>, project_id: Option<i64>) -> Result<Totals, String> {
    let store = state.lock_store();
    let week_start = WeekStart::from_setting(store.setting("week_start").map_err(err)?.as_deref());
    store
        .totals(today(), week_start, project_id, Utc::now())
        .map_err(err)
}

#[tauri::command]
fn set_notes(state: State<AppState>, entry_id: i64, notes: String) -> Result<(), String> {
    state
        .lock_store()
        .set_notes(entry_id, &notes, Utc::now())
        .map_err(err)
}

#[tauri::command]
fn add_manual_time(
    app: AppHandle,
    state: State<AppState>,
    project_id: i64,
    day: String,
    seconds: i64,
    notes: Option<String>,
) -> Result<Entry, String> {
    let day = NaiveDate::parse_from_str(&day, "%Y-%m-%d").map_err(err)?;
    let now = Utc::now();
    let mut store = state.lock_store();
    let entry = store
        .add_manual_time(
            ManualTime {
                project_id,
                day,
                seconds,
                notes: notes.as_deref(),
            },
            now,
            today(),
            local_noon(day),
        )
        .map_err(err)?;
    // The time is saved; the tray refresh is best-effort. The UI refreshes itself.
    if entry.running {
        if let Ok(status) = store.status(now) {
            drop(store);
            refresh_tray(&app, &status);
        }
    }
    Ok(entry)
}

#[tauri::command]
fn set_entry_seconds(state: State<AppState>, entry_id: i64, seconds: i64) -> Result<(), String> {
    state
        .lock_store()
        .set_entry_seconds(entry_id, seconds, Utc::now(), local_noon)
        .map_err(err)
}

#[tauri::command]
fn delete_entry(state: State<AppState>, entry_id: i64) -> Result<(), String> {
    state.lock_store().delete_entry(entry_id).map_err(err)
}

#[tauri::command]
fn create_project(state: State<AppState>, name: String) -> Result<Project, String> {
    state
        .lock_store()
        .create_project(&name, Utc::now())
        .map_err(err)
}

/// The ticker picks up the new name for the tray within a second.
#[tauri::command]
fn rename_project(state: State<AppState>, project_id: i64, name: String) -> Result<(), String> {
    state
        .lock_store()
        .rename_project(project_id, &name)
        .map_err(err)
}

#[tauri::command]
fn set_project_color(state: State<AppState>, project_id: i64, color: String) -> Result<(), String> {
    state
        .lock_store()
        .set_project_color(project_id, &color)
        .map_err(err)
}

#[tauri::command]
fn set_project_archived(
    state: State<AppState>,
    project_id: i64,
    archived: bool,
) -> Result<(), String> {
    state
        .lock_store()
        .set_project_archived(project_id, archived)
        .map_err(err)
}

/// Starts the integration with no credential, whatever an earlier database left in the keychain.
#[tauri::command(async)]
fn add_integration(
    state: State<AppState>,
    project_id: i64,
    kind: IntegrationKind,
) -> Result<Integration, String> {
    integrations::add_with_fresh_credential(&state.vault, project_id, kind, || {
        state
            .lock_store()
            .add_integration(project_id, kind)
            .map_err(err)
    })
}

#[tauri::command]
fn set_integration_enabled(
    state: State<AppState>,
    project_id: i64,
    kind: IntegrationKind,
    enabled: bool,
) -> Result<(), String> {
    state
        .lock_store()
        .set_integration_enabled(project_id, kind, enabled)
        .map_err(err)
}

#[tauri::command]
fn set_integration_config(
    state: State<AppState>,
    project_id: i64,
    config: IntegrationConfig,
) -> Result<IntegrationConfig, String> {
    state
        .lock_store()
        .set_integration_config(project_id, config)
        .map_err(err)
}

#[tauri::command]
fn set_project_rounding(
    state: State<AppState>,
    project_id: i64,
    minutes: Option<i64>,
    mode: RoundingMode,
) -> Result<(), String> {
    state
        .lock_store()
        .set_project_rounding(project_id, minutes, mode)
        .map_err(err)
}

/// The saved credential's last four characters, or `None`; never the secret itself.
// Off the main thread: on Linux a locked keyring prompts, and the window must stay live.
#[tauri::command(async)]
fn integration_credential_status(
    state: State<AppState>,
    project_id: i64,
    kind: IntegrationKind,
) -> Result<Option<integrations::KeyStatus>, String> {
    integrations::credential_status(&state.vault, project_id, kind)
}

#[tauri::command]
async fn save_integration_credential(
    state: State<'_, AppState>,
    project_id: i64,
    kind: IntegrationKind,
    secret: String,
) -> Result<integrations::Connected, String> {
    let project = project_by_id(&state, project_id)?;
    integrations::save_credential(
        &state.vault,
        &project,
        kind,
        &secret,
        &state.linear,
        &state.github,
    )
    .await
}

#[tauri::command]
async fn test_integration(
    state: State<'_, AppState>,
    project_id: i64,
    kind: IntegrationKind,
) -> Result<integrations::Connected, String> {
    let project = project_by_id(&state, project_id)?;
    integrations::test_credential(&state.vault, &project, kind, &state.linear, &state.github).await
}

/// Deletes the credential, then the row; a failed delete keeps the row so nothing is orphaned.
// Off the main thread, like `integration_credential_status`.
#[tauri::command(async)]
fn remove_integration(
    state: State<AppState>,
    project_id: i64,
    kind: IntegrationKind,
) -> Result<(), String> {
    integrations::remove_credential(&state.vault, project_id, kind)?;
    state
        .lock_store()
        .remove_integration(project_id, kind)
        .map_err(err)
}

fn project_by_id(state: &AppState, project_id: i64) -> Result<Project, String> {
    state
        .lock_store()
        .projects()
        .map_err(err)?
        .into_iter()
        .find(|p| p.id == project_id)
        .ok_or_else(|| format!("no project with id {project_id}"))
}

/// Lines for the notes of `project_id`'s entry on local `day`, from each source it has turned on.
#[tauri::command]
async fn suggest_notes(
    state: State<'_, AppState>,
    project_id: i64,
    day: String,
) -> Result<suggest::Suggested, String> {
    let day = NaiveDate::parse_from_str(&day, "%Y-%m-%d").map_err(err)?;
    let project = project_by_id(&state, project_id)?;
    let (start, end) = local_day_range(day);
    Ok(suggest::suggest(
        &project,
        start,
        end,
        &state.vault,
        &state.linear,
        &state.github,
    )
    .await)
}

#[tauri::command]
fn set_setting(state: State<AppState>, key: String, value: String) -> Result<(), String> {
    if !UI_SETTINGS.contains(&key.as_str()) {
        return Err(format!("unknown setting {key}"));
    }
    state.lock_store().set_setting(&key, &value).map_err(err)
}

/// Whether the app starts at login; `None` where that isn't supported.
#[tauri::command]
fn start_at_login(state: State<AppState>) -> Result<Option<bool>, String> {
    state
        .login
        .as_ref()
        .map(|l| l.state().map(|e| e == login::LoginEntry::Enabled))
        .transpose()
}

#[tauri::command]
fn set_start_at_login(state: State<AppState>, enabled: bool) -> Result<(), String> {
    let Some(item) = &state.login else {
        return Err("starting at login isn't supported here".into());
    };
    // "on" is saved only once the entry exists, and "off" before it goes, so a failure
    // midway never leaves a saved "on" that the next launch would restore.
    let save = |value| {
        state
            .lock_store()
            .set_setting(login::SETTING, value)
            .map_err(err)
    };
    if enabled {
        item.set(true)?;
        save("on")
    } else {
        save("off")?;
        item.set(false)
    }
}

// Runs off the main thread, and reads v1 before locking the store, so neither
// the window nor other commands wait on the v1 read.
#[tauri::command(async)]
fn import_v1_again(state: State<AppState>) -> Result<ImportReport, String> {
    let v1 = V1Data::read(&state.v1_db).map_err(err)?;
    state
        .lock_store()
        .import_v1_again(v1, local_day)
        .map_err(err)
}

/// Copies the database to a timestamped file in the backups folder.
#[tauri::command(async)]
fn backup_now(state: State<AppState>) -> Result<String, String> {
    let name = format!("timekeeper-{}.db", Local::now().format(BACKUP_TIME));
    let path = state.backups_dir.clone()?.join(name);
    Store::backup_to(&state.data_dir.join(DB_FILE), &path).map_err(err)?;
    Ok(path.display().to_string())
}

/// Under Documents, outside the app data dir, so uninstalling with "delete app data" doesn't take
/// the backups too. Debug builds keep theirs beside their own data, so they never touch the real ones.
fn backups_dir(
    data_dir: Result<PathBuf, String>,
    debug: bool,
    documents: Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    if debug {
        data_dir.map(|d| d.join("backups"))
    } else {
        documents.map(|d| d.join(BACKUPS_FOLDER))
    }
}

/// Documents, or `~/Documents` when Linux has none configured; the hand-off uses the same rule.
fn documents(app: &AppHandle) -> Result<PathBuf, String> {
    timekeeper_core::documents_dir(app.path().document_dir().ok(), app.path().home_dir().ok())
        .ok_or_else(|| "Could not find the Documents folder.".to_string())
}

/// `TK_DATA_DIR` if set, else the per-user app data dir.
fn data_dir(app: &AppHandle, data_dir_override: Option<&Path>) -> Result<PathBuf, String> {
    match data_dir_override {
        Some(dir) => Ok(dir.to_path_buf()),
        None => app.path().app_data_dir().map_err(err),
    }
}

/// Debug builds get their own identifier, so they run beside the installed app: their own
/// single-instance lock, data dir, WebView2 profile and keychain service.
fn for_debug(config: &mut tauri::Config) {
    config.identifier.push_str(".dev");
    for window in &mut config.app.windows {
        window.title.push_str(" (dev)");
    }
}

/// Writes today's automatic backup if it's missing. A failure is logged and retried next check.
fn daily_backup(state: &AppState) {
    let written = state.backups_dir.clone().and_then(|dir| {
        let db = state.data_dir.join(DB_FILE);
        Store::daily_backup(&db, &dir, local_day(Utc::now()), AUTO_BACKUPS_KEPT).map_err(err)
    });
    if let Err(e) = written {
        append_log(
            &state.data_dir.join(LOG_FILE),
            &format!("automatic backup failed: {e}"),
        );
    }
}

// ---------------------------------------------------------------------- tray

struct TrayHandles {
    tray: TrayIcon<Wry>,
    status_item: MenuItem<Wry>,
    toggle_item: MenuItem<Wry>,
    idle_icon: Image<'static>,
    timing_icon: Image<'static>,
    asking_icon: Image<'static>,
    /// Small red dot laid over the window's taskbar button while timing (Windows).
    #[cfg_attr(not(windows), allow(dead_code))]
    overlay_dot: Image<'static>,
    /// Amber "!" laid over the taskbar button while the idle prompt waits (Windows).
    #[cfg_attr(not(windows), allow(dead_code))]
    overlay_bang: Image<'static>,
    /// What the icons currently show, so they're only swapped on change.
    showing: Mutex<TrayMark>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrayMark {
    None,
    Timing,
    /// The idle prompt is waiting; it replaces the timing dot.
    Asking,
}

fn format_elapsed(secs: i64) -> String {
    format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn idle_prompt_pending(app: &AppHandle) -> bool {
    app.try_state::<AppState>()
        .is_some_and(|s| lock_recovering(&s.idle_prompt).is_some())
}

fn refresh_tray(app: &AppHandle, status: &Status) {
    let Some(h) = app.try_state::<TrayHandles>() else {
        return;
    };
    let asking = status.running.is_some() && idle_prompt_pending(app);
    let (label, toggle) = match &status.running {
        Some(r) => (
            format!(
                "{} — {}",
                r.project_name,
                format_elapsed(status.elapsed_seconds)
            ),
            "Stop timing",
        ),
        None => ("Not timing".to_string(), "Start timing"),
    };
    let toggle = if asking {
        "Answer idle prompt…"
    } else {
        toggle
    };
    let _ = h.status_item.set_text(&label);
    let _ = h.toggle_item.set_text(toggle);
    let _ = h.tray.set_tooltip(Some(format!("{APP_NAME} — {label}")));

    let mark = match (&status.running, asking) {
        (None, _) => TrayMark::None,
        (Some(_), false) => TrayMark::Timing,
        (Some(_), true) => TrayMark::Asking,
    };
    let mut showing = lock_recovering(&h.showing);
    if *showing != mark {
        *showing = mark;
        let (icon, _overlay) = match mark {
            TrayMark::None => (&h.idle_icon, None),
            TrayMark::Timing => (&h.timing_icon, Some(&h.overlay_dot)),
            TrayMark::Asking => (&h.asking_icon, Some(&h.overlay_bang)),
        };
        let _ = h.tray.set_icon(Some(icon.clone()));
        if let Some(win) = app.get_webview_window("main") {
            // Windows shows a badge on the taskbar button; elsewhere, swap the window icon.
            #[cfg(windows)]
            let _ = win.set_overlay_icon(_overlay.cloned());
            #[cfg(not(windows))]
            let _ = win.set_icon(icon.clone());
        }
    }
}

/// A red dot with a white ring, for the taskbar overlay.
fn red_dot(size: u32) -> Image<'static> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 / 2.0;
    let r = c - 1.5;
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let i = ((y * size + x) * 4) as usize;
            if d <= r - 2.0 {
                rgba[i..i + 4].copy_from_slice(&[0xE5, 0x48, 0x4D, 0xFF]);
            } else if d <= r {
                rgba[i..i + 4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
            }
        }
    }
    Image::new_owned(rgba, size, size)
}

/// The app icon with a red dot in the corner, shown while timing.
fn with_red_dot(base: &Image<'_>) -> Image<'static> {
    let (w, h) = (base.width(), base.height());
    let mut rgba = base.rgba().to_vec();
    let r = w.min(h) as f32 * 0.22;
    let (cx, cy) = (w as f32 - r - 1.0, h as f32 - r - 1.0);
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let i = ((y * w + x) * 4) as usize;
            if d <= r {
                rgba[i..i + 4].copy_from_slice(&[0xE5, 0x48, 0x4D, 0xFF]);
            } else if d <= r + 1.5 {
                rgba[i..i + 4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
            }
        }
    }
    Image::new_owned(rgba, w, h)
}

const AMBER: [u8; 3] = [0xF5, 0xA5, 0x24];
const INK: [u8; 3] = [0x20, 0x20, 0x20];

/// An amber disc with a white rim and a dark "!", centered at (`cx`, `cy`) with radius `r`.
/// Drawn with 4×4 samples per pixel so it stays legible when Windows scales it to 16px.
fn draw_bang(rgba: &mut [u8], w: u32, h: u32, cx: f32, cy: f32, r: f32) {
    let rim = r * 0.12;
    let bar = r * 0.36;
    let (bar_top, bar_bottom) = (cy - r * 0.68 + bar / 2.0, cy + r * 0.18 - bar / 2.0);
    let dot_cy = cy + r * 0.36 + bar / 2.0;
    let color_at = |x: f32, y: f32| -> Option<[u8; 3]> {
        let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        let bar_d = ((x - cx).powi(2) + (y - y.clamp(bar_top, bar_bottom)).powi(2)).sqrt();
        let dot_d = ((x - cx).powi(2) + (y - dot_cy).powi(2)).sqrt();
        if bar_d <= bar / 2.0 || dot_d <= bar / 2.0 {
            Some(INK)
        } else if d <= r {
            Some(AMBER)
        } else if d <= r + rim {
            Some([0xFF; 3])
        } else {
            None
        }
    };
    const N: u32 = 4;
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut hits) = ([0f32; 3], 0u32);
            for sy in 0..N {
                for sx in 0..N {
                    let px = x as f32 + (sx as f32 + 0.5) / N as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / N as f32;
                    if let Some(c) = color_at(px, py) {
                        sum.iter_mut().zip(c).for_each(|(s, c)| *s += c as f32);
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            // Composite the covered fraction over what's already there.
            let a = hits as f32 / (N * N) as f32;
            let i = ((y * w + x) * 4) as usize;
            let dst_a = rgba[i + 3] as f32 / 255.0;
            let out_a = a + dst_a * (1.0 - a);
            for k in 0..3 {
                let src = sum[k] / hits as f32;
                let dst = rgba[i + k] as f32;
                rgba[i + k] = ((src * a + dst * dst_a * (1.0 - a)) / out_a).round() as u8;
            }
            rgba[i + 3] = (out_a * 255.0).round() as u8;
        }
    }
}

/// The "!" badge alone, for the taskbar overlay.
fn bang_badge(size: u32) -> Image<'static> {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 / 2.0;
    draw_bang(&mut rgba, size, size, c, c, (c - 0.5) / 1.12);
    Image::new_owned(rgba, size, size)
}

/// The app icon with the "!" badge in the corner, shown while the idle prompt waits.
fn with_bang(base: &Image<'_>) -> Image<'static> {
    let (w, h) = (base.width(), base.height());
    let mut rgba = base.rgba().to_vec();
    let r = w.min(h) as f32 * 0.28;
    let edge = r * 1.12 + 0.5;
    draw_bang(&mut rgba, w, h, w as f32 - edge, h as f32 - edge, r);
    Image::new_owned(rgba, w, h)
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn toggle_from_tray(app: &AppHandle) {
    // The prompt has to be answered first, so the interval can't change under it.
    if idle_prompt_pending(app) {
        show_main(app);
        return;
    }
    let state = app.state::<AppState>();
    let result = {
        let mut store = state.lock_store();
        let now = Utc::now();
        match store.status(now) {
            Ok(s) if s.running.is_some() => store.stop(now).map(Some),
            Ok(_) => match store.resume_project_id() {
                Ok(Some(p)) => store.start(p, None, now, today()).map(Some),
                Ok(None) => Ok(None),
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        }
    };
    match result {
        Ok(Some(status)) => {
            refresh_tray(app, &status);
            let _ = app.emit("timer-changed", ());
        }
        Ok(None) => show_main(app), // no projects yet
        Err(e) => eprintln!("tray toggle failed: {e}"),
    }
}

/// A deliberate quit stops the timer now, so the next launch has nothing to recover.
/// Idle time is kept: quitting doesn't answer the prompt with Discard.
fn quit(app: &AppHandle) {
    if let Err(e) = app.state::<AppState>().lock_store().stop(Utc::now()) {
        eprintln!("stopping the timer on quit failed: {e}");
    }
    app.exit(0);
}

fn build_tray(app: &AppHandle) -> tauri::Result<TrayHandles> {
    let status_item = MenuItem::with_id(app, "status", "Not timing", false, None::<&str>)?;
    let toggle_item = MenuItem::with_id(app, "toggle", "Start timing", true, None::<&str>)?;
    let show_item = MenuItem::with_id(app, "show", "Open TimeKeeper", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &status_item,
            &PredefinedMenuItem::separator(app)?,
            &toggle_item,
            &show_item,
            &PredefinedMenuItem::separator(app)?,
            &quit_item,
        ],
    )?;
    let idle_icon = app
        .default_window_icon()
        .expect("app icon")
        .clone()
        .to_owned();
    let timing_icon = with_red_dot(&idle_icon);
    let asking_icon = with_bang(&idle_icon);

    let tray = TrayIconBuilder::with_id("main")
        .icon(idle_icon.clone())
        .tooltip(APP_NAME)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "toggle" => toggle_from_tray(app),
            "show" => show_main(app),
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(TrayHandles {
        tray,
        status_item,
        toggle_item,
        idle_icon,
        timing_icon,
        asking_icon,
        overlay_dot: red_dot(32),
        overlay_bang: bang_badge(32),
        showing: Mutex::new(TrayMark::None),
    })
}

/// Keeps the tray's elapsed time current, writes the heartbeat and watches for idle time.
fn spawn_ticker(app: AppHandle, heartbeat_every_secs: u64, idle_after: Option<Duration>) {
    std::thread::spawn(move || {
        let mut ticks: u64 = 0;
        let mut prev_input = None;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            ticks += 1;
            // A panic in one tick is logged by the hook; the ticker keeps going.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tick(
                    &app,
                    ticks,
                    heartbeat_every_secs,
                    idle_after,
                    &mut prev_input,
                )
            }));
        }
    });
}

/// When the previous tick ran and the last input it saw, to notice a sleep in between.
type PrevInput = Option<(DateTime<Utc>, DateTime<Utc>)>;

fn tick(
    app: &AppHandle,
    ticks: u64,
    heartbeat_every_secs: u64,
    idle_after: Option<Duration>,
    prev_input: &mut PrevInput,
) {
    let state = app.state::<AppState>();
    let (status, asked) = {
        let store = state.lock_store();
        let now = Utc::now();
        let status = store.status(now);
        if ticks.is_multiple_of(heartbeat_every_secs) {
            if let Ok(Status {
                running: Some(_), ..
            }) = &status
            {
                let _ = store.heartbeat(now);
            }
        }
        let asked = match &status {
            Ok(s) => check_idle(&state, &store, s, now, idle_after, prev_input),
            Err(_) => false,
        };
        (status, asked)
    };
    if asked {
        show_main(app);
        let _ = app.emit("timer-changed", ());
    }
    if let Ok(status) = status {
        refresh_tray(app, &status);
    }
    // Hourly, not just at launch, so a PC that stays on still gets one a day.
    if ticks == 1 || ticks.is_multiple_of(BACKUP_CHECK_EVERY_SECS) {
        daily_backup(&state);
    }
}

/// Marks the idle start once the threshold passes, and raises the prompt when the user is back.
/// Returns whether a prompt was just raised.
fn check_idle(
    state: &AppState,
    store: &Store,
    status: &Status,
    now: DateTime<Utc>,
    idle_after: Option<Duration>,
    prev_input: &mut PrevInput,
) -> bool {
    let Some(last_input) = idle::idle_for()
        .and_then(|idle| Duration::from_std(idle).ok())
        .map(|idle| now - idle)
    else {
        return false;
    };
    let seen = last_input_across_suspend(prev_input.replace((now, last_input)), last_input, now);
    let mut pending = lock_recovering(&state.idle_prompt);
    if status.running.is_none() {
        *pending = None;
        return false;
    }
    let threshold = idle_after.or_else(|| {
        let setting = store.setting(IDLE_MINUTES_SETTING).ok().flatten();
        idle_threshold(setting.as_deref())
    });
    let Ok(since) = store.idle_since() else {
        return false;
    };
    // Starting another project clears the mark; an open prompt goes with it.
    if since.is_none() {
        *pending = None;
    }
    if let Some(p) = pending.as_mut() {
        // Gone idle again before answering: remember it for after the answer.
        if let IdleAction::MarkIdle(at) = idle_action(threshold, true, None, seen, now) {
            p.idle_again.get_or_insert(at);
        }
        return false;
    }
    match idle_action(threshold, true, since, seen, now) {
        IdleAction::MarkIdle(at) => {
            let _ = store.mark_idle(at, now);
            false
        }
        IdleAction::Ask { since, returned_at } => {
            *pending = Some(PendingIdle {
                prompt: IdlePrompt {
                    since: timekeeper_core::ts(since),
                    returned_at: timekeeper_core::ts(returned_at),
                },
                returned_at,
                idle_again: None,
            });
            true
        }
        IdleAction::Nothing => false,
    }
}

/// Release builds have no console, so panics are also appended to the log in the data dir.
fn log_panics_to(path: std::path::PathBuf) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        append_log(&path, &info.to_string());
    }));
}

fn append_log(path: &Path, message: &str) {
    let line = format!("{} {message}\n", Utc::now().to_rfc3339());
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
}

// ----------------------------------------------------------------------- run

/// Brings the login entry in line with the saved choice; see `login::reconcile`.
fn sync_login_item(state: &AppState) -> Result<(), String> {
    let Some(item) = &state.login else {
        return Ok(());
    };
    let setting = state.lock_store().setting(login::SETTING).map_err(err)?;
    let saved_on = setting.as_deref() == Some("on");
    let on = login::reconcile(item.state()?, saved_on);
    // Also repoints the entry if the install moved.
    if on {
        item.refresh()?;
    }
    if on != saved_on {
        let value = if on { "on" } else { "off" };
        state
            .lock_store()
            .set_setting(login::SETTING, value)
            .map_err(err)?;
    }
    Ok(())
}

/// Gives each Linear project the old app-wide key, then drops it; see `integrations`.
fn move_legacy_linear_key(state: &AppState) -> Result<(), String> {
    let projects = state.lock_store().projects().map_err(err)?;
    let linear_projects: Vec<i64> = projects
        .iter()
        .filter(|p| {
            p.integrations
                .iter()
                .any(|i| i.config.kind() == IntegrationKind::Linear)
        })
        .map(|p| p.id)
        .collect();
    integrations::move_legacy_linear_key(&state.vault, &linear_projects).map(drop)
}

/// Release builds only, so dev and smoke-test runs never point the entry at a debug exe.
fn login_item(app: &tauri::App) -> Option<login::LoginItem> {
    if cfg!(debug_assertions) {
        return None;
    }
    login::LoginItem::for_current_exe(&app.package_info().name, &app.config().identifier)
}

/// v1 (Electron) kept its database in the per-user config dir under "timekeeper".
fn v1_db_path(app: &AppHandle, overrides: &Overrides) -> tauri::Result<PathBuf> {
    if let Some(path) = &overrides.v1_import_db {
        return Ok(path.clone());
    }
    let config = app.path().config_dir()?;
    Ok(config.join("timekeeper").join("timekeeper.db"))
}

fn open_store(
    app: &AppHandle,
    overrides: &Overrides,
    v1_db: &Path,
    backups: &Result<PathBuf, String>,
) -> Result<(Store, Startup, PathBuf), Box<dyn std::error::Error>> {
    let dir = data_dir(app, overrides.data_dir.as_deref())?;
    std::fs::create_dir_all(&dir)?;
    log_panics_to(dir.join(LOG_FILE));
    let mut store = Store::open_with_backup(&dir.join(DB_FILE), || {
        let name = format!(
            "timekeeper-before-update-{}.db",
            Local::now().format(BACKUP_TIME)
        );
        backups
            .clone()
            .map(|dir| dir.join(name))
            .map_err(timekeeper_core::Error::Invalid)
    })?;
    let mut startup = Startup::default();

    // First run: bring in v1's data, opened read-only. No v1 database is fine.
    if store.is_empty()? && store.setting("v1_imported_at")?.is_none() {
        match V1Data::read(v1_db).and_then(|v1| store.import_v1(v1, local_day)) {
            Ok(report) => startup.imported = Some(report),
            Err(timekeeper_core::Error::NoV1Database(_)) => {}
            Err(e) => startup.import_error = Some(e.to_string()),
        }
    }

    startup.recovered = store.recover_stale(Utc::now(), overrides.stale_after)?;
    Ok((store, startup, dir))
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let overrides = Overrides::from_env()?;
    let v1_db = v1_db_path(&handle, &overrides)?;
    let backups = backups_dir(
        data_dir(&handle, overrides.data_dir.as_deref()),
        cfg!(debug_assertions),
        documents(&handle),
    );
    let (store, startup, data_dir) = open_store(&handle, &overrides, &v1_db, &backups)?;
    let status = store.status(Utc::now())?;
    let state = AppState {
        store: Mutex::new(store),
        startup,
        data_dir,
        backups_dir: backups,
        v1_db,
        login: login_item(app),
        vault: keychain::Keychains::new(&app.config().identifier),
        linear: linear::Client::new().map_err(|e| {
            eprintln!("building the Linear client failed: {e}");
            e.to_string()
        }),
        github: github::Client::new().map_err(|e| {
            eprintln!("building the GitHub client failed: {e}");
            e.to_string()
        }),
        idle_prompt: Mutex::new(None),
    };
    if let Err(e) = sync_login_item(&state) {
        eprintln!("syncing the login entry failed: {e}");
    }
    if let Err(e) = move_legacy_linear_key(&state) {
        eprintln!("moving the Linear key failed: {e}");
    }
    app.manage(state);
    let tray = build_tray(&handle)?;
    app.manage(tray);
    refresh_tray(&handle, &status);
    // The window starts hidden (tauri.conf.json) so a login launch never flashes it.
    if !login::launched_hidden(std::env::args_os()) {
        show_main(&handle);
    }
    spawn_ticker(handle, overrides.heartbeat_every_secs, overrides.idle_after);
    Ok(())
}

/// The window starts hidden, so a failed setup would otherwise exit without a sign. Says why, and
/// where the data and backups are, before Tauri ends the app.
fn startup_failed(app: &AppHandle, error: &dyn std::error::Error) {
    let data_dir_override = Overrides::from_env().ok().and_then(|o| o.data_dir);
    let data = data_dir(app, data_dir_override.as_deref());
    let backups = backups_dir(data.clone(), cfg!(debug_assertions), documents(app));
    let shown = |p: &Result<PathBuf, String>| match p {
        Ok(p) => p.display().to_string(),
        Err(e) => format!("unknown ({e})"),
    };
    if let Ok(dir) = &data {
        append_log(&dir.join(LOG_FILE), &format!("startup failed: {error}"));
    }
    show_error(
        "TimeKeeper couldn't start",
        &format!(
            "{error}\n\nYour data: {}\nBackups: {}",
            shown(&data),
            shown(&backups)
        ),
    );
}

#[cfg(windows)]
fn show_error(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, caption) = (wide(message), wide(title));
    // SAFETY: both strings are NUL-terminated and outlive the call; there is no owner window.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        )
    };
}

#[cfg(target_os = "linux")]
fn show_error(title: &str, message: &str) {
    use gtk::prelude::*;
    eprintln!("{title}: {message}");
    // Tauri initializes GTK on the main thread, where setup runs; anywhere else, stderr has to do.
    if !gtk::is_initialized_main_thread() {
        return;
    }
    let dialog = gtk::MessageDialog::new(
        None::<&gtk::Window>,
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Error,
        gtk::ButtonsType::Ok,
        message,
    );
    dialog.set_title(title);
    dialog.run();
    dialog.close();
}

#[cfg(not(any(windows, target_os = "linux")))]
fn show_error(title: &str, message: &str) {
    eprintln!("{title}: {message}");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut context = tauri::generate_context!();
    if cfg!(debug_assertions) {
        for_debug(context.config_mut());
    }
    // Only `tauri dev` loads the UI from the dev server; every other build serves it bundled.
    let dev_url = tauri::is_dev()
        .then(|| context.config().build.dev_url.clone())
        .flatten();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A login launch while already running leaves the window as it is. Before setup has
            // managed the state (the startup error dialog pumps messages), there's nothing to show.
            if !login::launched_hidden(args) && app.try_state::<AppState>().is_some() {
                show_main(app)
            }
        }))
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(navigation::guard(dev_url))
        .setup(|app| setup(app).inspect_err(|e| startup_failed(app.handle(), e.as_ref())))
        .on_window_event(|window, event| {
            // The tray is the app; closing the window just hides it.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            start,
            stop,
            answer_idle_prompt,
            entries,
            totals,
            set_notes,
            add_manual_time,
            set_entry_seconds,
            delete_entry,
            create_project,
            rename_project,
            set_project_color,
            set_project_archived,
            set_setting,
            import_v1_again,
            backup_now,
            start_at_login,
            set_start_at_login,
            add_integration,
            set_integration_enabled,
            set_integration_config,
            set_project_rounding,
            integration_credential_status,
            save_integration_credential,
            test_integration,
            remove_integration,
            suggest_notes
        ])
        .run(context)
        .expect("error while running TimeKeeper");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn show_error_without_gtk_only_prints() {
        // Tests never initialize GTK, like a launch with no display: this must return, not panic or block.
        show_error("TimeKeeper couldn't start", "test");
    }

    #[test]
    fn lock_recovering_survives_a_poisoned_lock() {
        let m = Mutex::new(1);
        let _ = std::panic::catch_unwind(|| {
            let _guard = m.lock().unwrap();
            panic!("poison it");
        });
        assert!(m.is_poisoned());

        *lock_recovering(&m) += 1;
        assert_eq!(*lock_recovering(&m), 2);
        assert!(!m.is_poisoned());
    }

    #[test]
    fn release_backups_go_to_documents_and_debug_backups_beside_the_data() {
        let docs = PathBuf::from("C:/Users/me/Documents");
        let data = PathBuf::from("C:/Users/me/AppData/Roaming/dev.cathedraltree.timekeeper.dev");
        assert_eq!(
            backups_dir(Ok(data.clone()), false, Ok(docs.clone())),
            Ok(docs.join("TimeKeeper backups"))
        );
        assert_eq!(
            backups_dir(Err("no app data".into()), false, Ok(docs.clone())),
            Ok(docs.join("TimeKeeper backups"))
        );
        assert_eq!(
            backups_dir(Ok(data.clone()), true, Ok(docs)),
            Ok(data.join("backups"))
        );
        assert_eq!(
            backups_dir(Ok(data.clone()), true, Err("no Documents".into())),
            Ok(data.join("backups"))
        );
    }

    #[test]
    fn installs_as_timekeeper_under_the_same_identifier() {
        let config: tauri::Config =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        // A new productName installs beside the old app; a new identifier loses the data folder.
        assert_eq!(config.product_name.as_deref(), Some("TimeKeeper"));
        assert_eq!(config.identifier, "dev.cathedraltree.timekeeper");
    }

    #[test]
    fn debug_builds_get_their_own_identifier_and_window_title() {
        let mut config: tauri::Config =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config.identifier, "dev.cathedraltree.timekeeper");
        for_debug(&mut config);
        assert_eq!(config.identifier, "dev.cathedraltree.timekeeper.dev");
        assert_eq!(config.app.windows[0].title, "TimeKeeper (dev)");
    }

    fn pixel(img: &Image<'_>, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width() + x) * 4) as usize;
        img.rgba()[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn the_bang_badge_is_amber_with_a_dark_mark() {
        let b = bang_badge(32);
        assert_eq!(pixel(&b, 0, 0)[3], 0, "corners stay clear");
        assert_eq!(pixel(&b, 8, 16), [AMBER[0], AMBER[1], AMBER[2], 0xFF]);
        assert_eq!(pixel(&b, 16, 10), [INK[0], INK[1], INK[2], 0xFF]);
    }

    #[test]
    fn with_bang_marks_only_the_corner() {
        let base = Image::new_owned(vec![0x1F; 64 * 64 * 4], 64, 64);
        let marked = with_bang(&base);
        assert_eq!(pixel(&marked, 4, 4), pixel(&base, 4, 4));
        assert_ne!(pixel(&marked, 52, 52), pixel(&base, 52, 52));
    }

    #[test]
    fn local_noon_is_noon_on_that_local_day() {
        for d in ["2026-03-08", "2026-03-29", "2026-07-15", "2026-11-01"] {
            let day = NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap();
            let local = local_noon(day).with_timezone(&Local).naive_local();
            assert_eq!(local, day.and_hms_opt(12, 0, 0).unwrap(), "{d}");
        }
    }

    #[test]
    fn day_range_is_local_midnight_to_midnight() {
        let tz = chrono::FixedOffset::west_opt(4 * 3600).unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 10, 16).unwrap();
        let (start, end) = day_range_in(&tz, day);
        assert_eq!(start.to_rfc3339(), "2026-10-16T04:00:00+00:00");
        assert_eq!(end.to_rfc3339(), "2026-10-17T04:00:00+00:00");
    }

    #[test]
    fn local_day_range_starts_at_local_midnight() {
        for d in ["2026-03-08", "2026-03-29", "2026-07-15", "2026-11-01"] {
            let day = NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap();
            let (start, end) = local_day_range(day);
            let local = start.with_timezone(&Local).naive_local();
            assert_eq!(local, day.and_hms_opt(0, 0, 0).unwrap(), "{d}");
            let hours = (end - start).num_hours();
            assert!((23..=25).contains(&hours), "{d}: {hours}h");
        }
    }
}
