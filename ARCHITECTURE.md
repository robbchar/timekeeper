# TimeKeeper architecture

How TimeKeeper is put together and the rules that keep it that way. For running the app and what it does
for the user, see the [README](README.md). For the checklist when changing code, see
[CLAUDE.md](CLAUDE.md).

## Layers

```
core/                 timekeeper-core: pure Rust, owns SQLite
  ↑
src-tauri/src/lib.rs  thin #[tauri::command]s, tray, window, startup
  ↑  invoke()
src/api.ts            the only frontend file that calls the backend
  ↑
src/components/       React UI
```

- **`core`** holds every rule about the data: schema, migrations, the timer, totals and the v1
  import. It has no GUI dependencies and is tested on its own against in-memory SQLite. Its public
  surface is `Store` (`core/src/lib.rs`).
- **`src-tauri/src/lib.rs`** adapts `core` to the app. Each command locks the `Store`, calls `Store`
  methods (usually one), maps the error to a string and, if the timer changed, refreshes the tray.
  It also owns things only a desktop shell can decide: what time it is, what "local" means, where
  files live, the tray, the window and the heartbeat. Logic that could live in `core` belongs in
  `core`.
  A panic doesn't take the app down: builds must unwind (a `compile_error!` enforces it), a
  poisoned `Store` lock is recovered, the ticker survives a failed tick, and panics are appended
  to `<app data dir>/panic.log`. This is safe because every `Store` write is a single statement or
  a single transaction. Startup is the exception: if setup fails (the store can't be opened,
  migrated or backed up first), a message box (a GTK dialog on Linux) shows the error and the
  folders, and the app exits.
- **`src-tauri/src/linear.rs`** and **`src-tauri/src/github.rs`** are the only code that makes
  network calls (see [Integrations](#integrations)), and **`src-tauri/src/keychain.rs`** keeps each
  project's integration credentials in the OS credential store (Windows Credential Manager, or the
  Secret Service on Linux).
  **`src-tauri/src/suggest.rs`** gathers note suggestions from every integration a project has
  turned on and merges them (`evidence.rs` holds the pure merge and formatting).
- **`src/api.ts`** is the single typed boundary. It is the only file under `src/` that imports
  `@tauri-apps/*`. Components and hooks import `api` and never call `invoke` themselves.
- Outside Tauri (`"__TAURI_INTERNALS__"` absent, e.g. `npm run dev` in a browser), `api.ts` routes
  every call to `src/mock.ts`, an in-memory backend with sample data. UI tests mock `./api` itself.

Rust types returned to the UI use `#[serde(rename_all = "camelCase")]`, and Tauri maps camelCase
command arguments (`projectId`) to snake_case parameters (`project_id`), so TypeScript stays
camelCase throughout.

## Data model

Defined in `core/src/schema.rs`.

| Table                  | Holds                                                                                                 |
| ---------------------- | ----------------------------------------------------------------------------------------------------- |
| `projects`             | name, color, archived flag, `legacy_project_id` (v1 id, unique), `rounding_minutes`, `rounding_mode`  |
| `project_integrations` | `project_id`, `kind` (`linear` or `github`), `enabled`, `config` (JSON); one row per kind per project |
| `entries`              | a project, a local day and notes; `legacy_session_id` (unique)                                        |
| `intervals`            | `start_at`, `end_at` (NULL = running), `source`                                                       |
| `settings`             | key/value strings                                                                                     |

- **An entry is a project + a local day + notes.** It has no duration column. `(project_id, day)`
  is not unique: the v1 import makes one entry per session, and `start` and `add_manual_time` reuse
  the newest one.
- **An entry's duration is the sum of its intervals.** Nothing stores a total, so nothing can
  drift out of sync with the intervals.
- **An open interval is the running timer.** There is no separate "timer" state. The partial unique
  index `one_running_interval` (`ON intervals((1)) WHERE end_at IS NULL`) lets at most one interval
  in the whole database be open, so two timers cannot run even if the code has a bug.
- `source` is `timer`, `manual` or `import`, enforced by a `CHECK`.
- **Manual time is a closed `manual` interval.** `add_manual_time` ends it where the entry's first
  interval starts, so it never overlaps the running one. An entry with no intervals ends it at local
  noon (which the shell supplies) or now, whichever is earlier. Manual intervals may overlap another entry's time; totals are sums,
  so that's harmless.
- **Editing a duration edits intervals.** `set_entry_seconds` raises a total by adding a `manual`
  interval that ends where the entry's last interval ends (or at local noon on its day, or now if
  that's earlier, if it has none), and lowers it by trimming or deleting intervals from the latest end backwards, so a raise
  is undone before recorded time. It refuses a running entry and anything over 24 hours. A raise can overlap the entry's own intervals; only their sum is meaningful.
- **A project's color is a palette key** (`teal`, `coral`, …) from `PALETTE` in `core/src/lib.rs`,
  not a CSS color. The UI maps each key to a `--project-<key>` token in `src/styles.css`, with a
  light and a dark value. A new key needs a token too. `snapshot` sends `PALETTE` so the Settings
  picker lists the same keys `set_project_color` accepts. v1 colors aren't imported; imported
  projects get palette keys in order.
- **Rounding happens only when copying.** A project's `rounding_minutes` (NULL = off, else one of
  `ROUNDING_STEPS` in `core/src/lib.rs`) and `rounding_mode` (`up`, `nearest`, `down`) change what
  the entry's Time button copies (`roundSeconds` in `src/format.ts`). Nothing rounded is stored, and
  totals and the shown duration stay exact. `snapshot` sends `ROUNDING_STEPS` so the Settings picker
  lists the steps `set_project_rounding` accepts; turning rounding off keeps the mode.
- **Archiving hides a project from the timer's picker and its entries' Start buttons, nothing
  else.** Its entries, history and totals filter are unchanged, and a running timer keeps running.
  Which project a start defaults to is `resume_project_id` (the last one timed unless archived,
  else the first active one). The tray uses it directly, and `snapshot` sends it for the timer picker and Add time.
- Deleting a project cascades to its entries and their intervals.
- Deleting an entry cascades to its intervals. `delete_entry` refuses the running entry; stop the
  timer first.

Because the running timer is a row, a crash loses nothing. While timing, the shell writes a
heartbeat every 30 seconds (and `start` writes one at once); `heartbeat_at` is not updated while
idle. At startup, `recover_stale` closes any interval whose heartbeat is more than two minutes
old at the last heartbeat time, and the UI says so. If an idle start is saved (below), it closes
there instead, since nobody was asked about that time.

### Idle time

Each second the ticker reads how long since the last input (`src-tauri/src/idle.rs`), and
`core::idle::idle_action` decides what to do with it. Windows asks `GetLastInputInfo`. Wayland has
no such call, so on Linux a thread on its own Wayland connection (not GTK's) holds an
`ext-idle-notify-v1` notification with a 5-second timeout: `idled` dates the last input 5 seconds
back, `resumed` makes it now, and in between input counts as just now. It asks for
`get_input_idle_notification` (protocol version 2), which counts keyboard and mouse input alone, so
an idle inhibitor such as a playing video can't hide time away; on version 1 it falls back to
`get_idle_notification`.

1. While timing, once there has been no input for the threshold (`idle_minutes`, default 20),
   `mark_idle` saves the last input time as `idle_since`. Only the first mark counts. If more
   than 30 seconds pass between ticks, the PC slept: the last input seen before the gap counts,
   not the input that woke it (`last_input_across_suspend`).
2. When input arrives after `idle_since`, the shell holds an `IdlePrompt` in memory, shows the
   window and emits `timer-changed`. `snapshot` carries the prompt, and the UI shows `IdleDialog`
   over an inert page.
3. `answer_idle_prompt` keeps the time (`keep_idle` clears the mark) or discards it
   (`discard_idle`: in one transaction, end the open interval at `idle_since` and open a new one
   at the prompt's return time on that day's entry, so time back before answering counts).

The timer keeps running while the prompt waits. If the user goes idle again before answering, the
shell remembers that start and marks it once the prompt is answered, so the next tick asks about
the second stretch. `start` and `stop` clear `idle_since`, which drops any open prompt. Quit just
stops the timer, so idle time is kept. Where the last input can't be read (an X11 session, a
compositor without the protocol such as GNOME's, another OS), `idle::supported()` is false,
`idle_for` returns `None`, `snapshot.idleSupported` is false and the UI hides the setting. On Linux
that's settled on first use, when the shell connects, and logged once.

## Times and days

- **Instants are stored as UTC RFC 3339 strings** (`start_at`, `end_at`, `created_at`, …).
- **Days are local `YYYY-MM-DD` strings** (`entries.day`).
- **Only the shell decides what "now" and "local" mean.** `core` never reads the clock or the local
  time zone for its rules. `Store` methods take `now: DateTime<Utc>` and `today: NaiveDate`, and the
  import and `set_entry_seconds` take `local_day` / `local_noon` closures. The shell supplies them from `today()`, `local_day()` and `local_noon()` in
  `src-tauri/src/lib.rs`. `local_day_range()` turns a local day into the UTC span from its first
  moment to the next day's, for queries to other systems.
- This keeps `core` deterministic in tests. The import is the one place `core` calls
  `Utc::now()`: for the `v1_imported_at` setting and as `created_at` for v1 projects whose
  `createdAt` can't be parsed. Both are UTC and don't affect any day boundary.

## Migrations

`MIGRATIONS` in `core/src/schema.rs` is an ordered list of SQL steps. `PRAGMA user_version` records
how many have been applied. On open, `migrate` runs each pending step in its own transaction and
bumps `user_version` in that same transaction, so a failed step leaves the database untouched.

- Add a migration by **appending** to `MIGRATIONS`, and bump the minor version (see the README).
- **Never edit an applied migration.** Databases that already ran it won't run it again.
- There is no separate "create tables" schema: new databases run every migration from step 1.
- **Backed up first:** the shell opens the store with `Store::open_with_backup`. When the file
  exists, has a schema (`user_version` > 0) and is behind the build, it is copied with `backup_to`
  to `timekeeper-before-update-<local date>_<time with ms>.db` in the backups folder before
  anything migrates. If the copy fails, the open fails and nothing is migrated.
- **Newer databases are refused:** `Error::SchemaTooNew` when `user_version` is above
  `CURRENT_VERSION`, so an older build never runs against data it doesn't understand.
  `open_with_backup` checks on a read-only connection first, because `Store::open` sets WAL mode
  before `migrate` can refuse; `migrate` checks again for any other caller.

## v1 import

`core/src/import.rs`, called by the shell from `open_store` at startup (`Store::import_v1`) and by
the `import_v1_again` command from Settings (`Store::import_v1_again`).

- **When it runs:** at startup, only when the v2 store is empty and the `v1_imported_at` setting is
  unset, and only if v1's database exists at `<config dir>/timekeeper/timekeeper.db`. After that,
  only when the user clicks "Import new sessions from v1" in Settings, which errors if the file is
  missing.
- **Read-only:** the v1 file is opened with `SQLITE_OPEN_READ_ONLY`, with a busy timeout because v1
  may be running. v2 never writes to it.
- **Read, then write:** `V1Data::read` loads v1's rows before the store is locked; a missing file is
  `Error::NoV1Database`, which the first-run import treats as "nothing to import".
- **One transaction:** the whole import commits or none of it does, and it sets `v1_imported_at`, so
  Settings shows the latest import.
- **Mapping rules:** see the module doc in `import.rs`, the source of truth. In short, each v1
  session becomes one entry with one `import` interval of `startTime` + `duration`.
- **Safe to re-run:** rows are keyed on the legacy ids; sessions already imported are counted as
  `already_imported`. A v1 project with the same name as one made by hand in v2 takes over that
  project instead of creating a twin.
- **Open sessions wait:** the first import takes sessions v1 hasn't ended (`endTime` NULL) as they
  stand. `import_v1_again` skips them and counts them as `still_open`, so a later run brings them in
  with their full duration.
- **Limits of re-running:** nothing already imported is updated, so a v1 edit to an imported session
  never comes across. Deletions aren't recorded, so an imported entry deleted in v2 comes back on the
  next import.
- The startup result (or error) is passed to the UI in `Startup` and shown once. A re-import's report
  is the command's return value, shown under the button.

## Backups

The `backup_now` command (Settings → Data) calls `Store::backup_to`, which runs `VACUUM INTO` on
its own read-only connection: one consistent snapshot, WAL included, so it's safe while the timer
runs and doesn't hold the store lock. It writes to `<name>.partial` and renames on success, so a
failed write never leaves a file that looks like a backup. The shell picks the path,
`<Documents>/TimeKeeper backups/timekeeper-<local date>_<time with ms>.db`, outside the app data dir
so the uninstaller's "delete app data" option leaves backups alone. `<Documents>` is the OS's
Documents folder; on Linux with none configured (no `XDG_DOCUMENTS_DIR`) it's `~/Documents`, the XDG
default. `timekeeper_core::documents_dir` is that rule, shared with the hand-off. An existing file
is never overwritten. Debug builds use `<data dir>/backups` instead, so dev and smoke runs never write to the
real one.

Two kinds of backup are automatic, in the same folder:

- **Daily:** the ticker calls `Store::daily_backup` on its first tick and hourly after, so a PC that
  stays on still gets one a day. It writes `timekeeper-auto-<local date>.db` unless that day's
  file exists, then deletes all but the newest 30 `timekeeper-auto-<date>.db` files, plus any
  `timekeeper-auto-<date>.db.partial` left by an interrupted run (one would make `VACUUM INTO`
  fail every retry that day). Nothing else in the folder is ever deleted. A failure is appended to `panic.log` and retried an hour later.
- **Before a migration:** see [Migrations](#migrations). These are never pruned.

## Linux ↔ Windows hand-off

For a dual-boot PC. `timekeeper-handoff` (`handoff/`) runs only on Linux and keeps both OSes on the
same data. The two never run at once, so there is nothing to merge: one copy is live, the other is a
copy. The app itself is unchanged and doesn't know the tool exists.

- **Linux owns the data.** The live database is the usual Linux one. The Windows folder
  (`TK_HANDOFF_WINDOWS_DIR`, set in `~/.config/timekeeper/handoff.env`) holds a copy that the Windows app
  runs against as if nothing were different.
- **Push at shutdown, pull at login.** Push writes a snapshot of the Linux database into the Windows
  folder. Pull runs before the app starts and brings the Windows copy over if Windows was used.
- **Fingerprints are content.** The tool hashes every table's rows in a fixed order, so WAL
  checkpoints, file bytes and clocks never decide anything. The record is the fingerprint of the
  last copy both sides agreed on, in `~/.local/state/timekeeper-handoff/record`.
- **The decision is a pure function** in `core/src/handoff.rs` (`decide_pull`, `may_push`). The
  binary does the file work.

| Windows vs record     | Linux vs record | Pull does                                                                |
| --------------------- | --------------- | ------------------------------------------------------------------------ |
| same                  | same            | nothing                                                                  |
| changed               | same            | back up the Linux copy, take the Windows copy                            |
| same                  | changed         | nothing; notice that Windows is stale; the next push fixes it            |
| changed               | changed         | nothing; notice; resolve with `keep`                                     |
| missing or unreadable | any             | nothing; notice. An unmounted folder is never "Windows deleted the data" |

First run, with no record:

- Windows copy only: take it.
- Linux copy only: nothing to pull; the next push writes it.
- Both: a conflict, unless the Linux copy has no projects (the app was launched once before setup). Then
  back up the Linux copy and take the Windows one.

Rules the tool holds to:

- **Push never overwrites a changed Windows copy.** If Windows differs from the record when push
  runs, push writes nothing, and the next login reports a conflict.
- **Push waits for the app to exit** (up to 10 s), so the snapshot has its last writes. On timeout it
  pushes anyway and says the push may be short. Pull and `keep` refuse while the app runs, and check
  again right before they replace the Linux copy. A refused pull leaves a notice.
- **Running means holding the file.** The tool counts the app as running if a process named `timekeeper`
  exists, or if any other process has the Linux database or its `-wal` open (read from
  `/proc/<pid>/fd`). The open-file check works whatever the binary is called.
- **WAL leftovers.** A pull reads `timekeeper.db-wal` and `-shm` beside the Windows copy. A push
  removes them, so the Windows app never replays an old WAL onto the new file.
- **Atomic writes.** Every copy and file goes to a temp name, then a rename.
- **Backups first.** Before a pull or `keep` replaces a copy, it goes to
  `<Documents>/TimeKeeper backups/timekeeper-before-handoff-<date>_<time>-<linux|windows>.db`. The
  tool prunes only its own, keeping the newest 30.
- **It never migrates.** It refuses a Windows copy whose schema is newer than the
  `timekeeper-core` it was built with, with a notice to update TimeKeeper on Linux. The Linux app would only
  fail to start. Keep both OSes on the same minor version: the schema only changes in a minor
  release, and a mismatch is refused either way (a newer Windows copy here, a newer Linux copy by
  the Windows app at startup), never migrated or overwritten.
- **A running timer isn't touched.** It follows `recover_stale`: back within two minutes, it keeps
  running and the reboot counts; slower, it stops at the last heartbeat.
- **Per-machine settings cross over.** `start_at_login` is one: a missing autostart file on Linux
  saves `off`, and Windows' upgrade won't restore its login entry from that. Documented, not fixed.
  Integration settings cross over too, but their tokens live in each OS's keychain.

A failed pull or a conflict writes a notice file in the state folder. `timekeeper-handoff notify`
shows it with `notify-send` after the desktop is up, and it stays until a later pull or `keep`
clears it. Everything is also in the journal.

Two systemd user units, in `handoff/systemd/`:

- `timekeeper-handoff.service` runs `pull` before `graphical-session-pre.target`, so it finishes
  before the graphical session starts and nothing in the session can open the database mid-pull.
  It runs `push` when the session stops. A failed pull leaves the unit active, so push still runs at
  shutdown. A pull that hangs is stopped after a minute, so it can't block the desktop.
- `timekeeper-handoff-notify.service` runs `notify` after the first one and the desktop are up. It
  retries for about 10 s while the notification service starts.

The app starts at login from its own setting, inside the graphical session, so it starts after the pull.

## Settings

Settings are rows in the `settings` table. The UI may only read and write the keys in `UI_SETTINGS`
in `src-tauri/src/lib.rs`:

| Key               | Values                                                                   |
| ----------------- | ------------------------------------------------------------------------ |
| `duration_format` | `hms`, `hm`, `decimal`, `hm_units`; unset or unknown is `hms` (frontend) |
| `date_format`     | default `iso` (frontend)                                                 |
| `week_start`      | `sunday`; anything else is Monday                                        |
| `idle_minutes`    | minutes, `0` = off; default 20                                           |

`set_setting` rejects any other key but does not validate values, and `snapshot` returns only these.
Internal keys (`v1_imported_at`, `heartbeat_at`, `last_project_id`, `start_at_login`, `idle_since`) share the
table but are not UI-writable.

### Start at login

Windows and Linux release builds only (`src-tauri/src/login.rs`); elsewhere, and in debug builds so
dev and smoke runs never point the entry at a debug exe, `start_at_login` returns `null` and the UI
hides the toggle. On Windows it is a per-user value named after `productName` under
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, holding `"<exe>" --hidden`. Task Manager's
Startup apps on/off switch is a flag under `Explorer\StartupApproved\Run` with the same name.

Windows is the source of truth for the toggle, but the choice is also saved as `start_at_login`
(`on`/`off`). Upgrading with "uninstall before installing" (the default when the version goes up)
deletes the Run value, so
each launch reconciles the two:

| Windows has                   | Action                                      |
| ----------------------------- | ------------------------------------------- |
| Task Manager flag says off    | leave it, save `off`                        |
| Run value, no "off" flag      | rewrite it only if the exe moved, save `on` |
| neither, saved `on`           | write the Run value again                   |
| neither, saved `off` or unset | nothing                                     |

The toggle saves `on` only after writing the Run value, and `off` before deleting it, so a failure
midway can't leave a saved `on` that the next launch would restore.

Uninstalling (not upgrading) deletes the Run value (Tauri's NSIS template). The Task Manager flag is
left on purpose: the uninstaller can't tell an upgrade from an uninstall, and the flag is what keeps
a Task Manager "off" through an upgrade.

On Linux it is an XDG autostart file, `$XDG_CONFIG_HOME/autostart/<identifier>.desktop` (usually
`~/.config/autostart/dev.cathedraltree.timekeeper.desktop`), whose `Exec` is `"<path>" --hidden`.
The path is `$APPIMAGE` when the exe runs inside that AppImage's mount (`$APPDIR`), since the mount
changes on every launch; the variable alone isn't trusted, as anything an AppImage starts inherits
it. The same reconcile runs, with two differences: `Hidden=true` or `X-GNOME-Autostart-enabled=false`
(what desktop startup settings write) is the "off" flag, and a missing file means off, since nothing
but the user deletes it. Turning the toggle on rewrites the whole file, through a temp file and a
rename; a launch that finds a stale path changes only `Exec`, keeping any keys the user added. A
path that isn't UTF-8 or holds a control character can't go in a desktop file, so the toggle is
hidden.

## Integrations

Suggests notes from where your work leaves a trace. Each project has its own list of integrations,
one of each kind: **Linear** and **GitHub**. Both are opt-in, since each is one client's system.
Nothing is ever written to either.

- **Storage.** A `project_integrations` row per (project, kind) holds `enabled` and `config`, JSON
  validated in `core` per kind: Linear `{ teamKey }` (uppercase letters and digits, null = any
  team); GitHub `{ owner, repos }` (`owner` is the client org or user account; `repos` are names
  under it, empty = every repo the token can see). Turning an integration off keeps its config and
  credential; **Remove** deletes both. Adding a new kind needs no schema change, but still append a
  migration (a no-op is fine) in the same release: it bumps the schema version, so an older build
  refuses the database with `SchemaTooNew` instead of failing to read a kind it doesn't know.
- **Credentials** are one token per (project, kind) in Windows Credential Manager, or the Secret
  Service (GNOME Keyring, KWallet) on Linux: service `dev.cathedraltree.timekeeper`, user
  `integration-<projectId>-<kind>` (debug builds use service `dev.cathedraltree.timekeeper.dev` and
  a `-dev` user suffix, so `tauri dev` never touches the installed app's entries). They are never in SQLite, settings or backups, and never
  reach the webview: the UI gets only the last four characters, the account name, the expiry and a
  warning. Entries outlive the database, so `add_integration` first deletes any entry left for that
  (project, kind) (a failed delete aborts the add): a new integration never inherits a secret from
  an earlier database that reused the project id. On other platforms nothing can be saved. After a database hand-off to another OS
  ([#127](https://github.com/robbchar/timekeeper/issues/127)), tokens are entered again there.
- **Legacy Linear key.** Before integrations there was one app-wide Linear key (user
  `linear-api-key`). At startup, after migration 5, `move_legacy_linear_key` copies it to every
  project that has a Linear row, and deletes the old entry only after every copy succeeded. With
  no project using Linear it does nothing, and a project that already has a credential keeps it.
  Failures are logged and the move is retried on the next launch.
- **Linux connects per call.** `keychain.rs` uses `keyring-core` with the zbus Secret Service store
  directly rather than `keyring::v1`, which connects once per process and keeps a failure, so a
  keyring that starts after the app (a login launch) still works. With no Secret Service, Save
  fails before the token is sent anywhere, with a message naming GNOME Keyring and KWallet; other
  connection failures show their real cause. There is no plain-file fallback. Calls run under
  `block_in_place`, since an unlock prompt can block for as long as the user takes.
- **Save checks first.** `save_integration_credential` verifies the token and stores it only if the
  service accepts it; `test_integration` repeats the check with the stored one.
  - Linear asks for `{ viewer { name } }`.
  - GitHub confirms the token's user, that it can see `owner`, that each listed repo is visible,
    and that it can read pull requests and one PR's first commit (probing each listed repo, or the
    owner's first private repo when none are listed). Failures name the likely causes: the org
    still has to approve the token, it blocks fine-grained tokens, or the owner is misspelled. A
    token without Pull requests access gets "This token can't read pull requests. Give it Pull
    requests: Read-only access." Without Contents, GitHub refuses a PR's commit nodes, and the token
    gets "This token can't read commits. Give it Contents: Read-only access." A probed repo with
    no PRs can't show that, so Suggest reports it instead. Any other refused field is reported
    with its path, e.g. `(at search.nodes.0.repository)`.
    With no repos listed and no private repo visible, Save still succeeds (a client with only
    public repos works) but shows a warning, since a token awaiting approval reads only public
    resources. Save and Test show the token's expiry from GitHub's reply; it isn't stored.
- **Two endpoints.** `linear.rs` POSTs to `https://api.linear.app/graphql` with
  `Authorization: <key>` (no `Bearer`); `github.rs` POSTs to `https://api.github.com/graphql` with a
  bearer token (github.com only, fine-grained token, Pull requests and Contents: Read-only). Both
  time out after 15 s. Nothing else in the app uses the network. Both only query; nothing is
  written, and GitHub's Contents permission is used only for commit authors and dates, never for
  file contents.
- **Suggest** (`suggest_notes`, on demand only) takes a project and a local day, runs every enabled
  integration at the same time, merges what they found and returns `{ lines, notices }`. The UI
  appends the lines to the notes and never replaces them.
- **Linear** asks for issues you commented on or created that day, plus issues assigned to you or
  that you're subscribed to updated since the day began (filtered by team key, if set).
  `Issue.history` can't be filtered server-side, so `parse_activity` keeps only issues that took
  time inside the day: states _you_ moved it to, commenting, or a GitHub PR attached to it that was
  updated that day. A PR update only counts on an issue assigned to you, since anyone could have
  made it. Creating an issue or being assigned one is not work. It fetches 10 issues per page (each
  with 100 history entries, which keeps the query under Linear's 10,000-point complexity limit), at
  most 20 pages; past that the result carries a notice. A failure after the first page (e.g. rate
  limited) keeps the pages already fetched, with the same notice; only a first-page failure is an
  error. The further back the day, the more issues have been updated since, so old days hit that
  cap sooner. A state change you make on an issue you neither own nor follow isn't found.
- **GitHub** searches the project's `owner` (and `repos`, when listed) for pull requests updated
  since the day began (no upper bound: a PR opened later can hold a commit from the day), drops any
  PR outside that owner or the listed repos, then keeps those where your own events fall inside the day's `[start, end)`. Each PR is
  _worked_ or _reviewed_, never both:
  - **Worked:** a commit you authored in the window (on anyone's PR), or a PR you authored that
    merged or got a comment or review reply from you in the window.
  - **Reviewed:** a PR you didn't author and didn't commit to in the window, where you submitted a
    review or left a comment (conversation or review) in the window.
  - Being asked to review, or opening a PR with nothing else that day, isn't work.
  - **Known limit:** commits you push to a colleague's PR are found only when the PR also involves
    you (author, reviewer, commenter, assignee, mentioned), because GitHub search has no committer
    qualifier.
  - It reads at most 5 pages of results; past that the result carries a notice.
- **Merging** (`evidence.rs`, pure). The Linear lines are unchanged: one per first label (or
  project, when unlabelled), e.g. `product access isolation (LABS-778, LABS-864)`, then a bare line
  for issues with neither. A GitHub PR is dropped when Linear reported a ticket for it: the PR's URL
  is linked to that ticket, or the ticket key is a whole token in the PR's branch or title (so
  `gre-406-tasking` matches `GRE-406`). This holds for reviewed PRs too; only reviews with no Linear
  work get their own line. Then:
  - each unmatched worked PR gets its own line named by its title, e.g. `Fix login redirect (PR 685)`,
    after the label groups (a PR with no title falls back to the bare line);
  - unmatched reviewed PRs go on one `review (…)` line after those;
  - the bare line `(…)` comes last: tickets with no label or project, plus any untitled PRs,
    e.g. `(GRE-415)`;
  - **Ticket lookup.** Linear only reports tickets you touched there, so before merging, Suggest
    reads the ticket keys (`GRE-302`, whole tokens, any case) that unmatched _worked_ PRs name in
    their branch or title, keeps those in the project's team (if set) and fetches them from Linear
    in one request (`issues` filtered by `id in [keys]`, which takes identifiers, passed as
    variables; unknown keys just don't come back). Only tickets whose key was asked for are kept.
    Found tickets join the list, so the PR folds into them. A reviewed PR never brings a ticket in. The lookup
    runs only when Linear is enabled and its fetch succeeded; if it fails, a Linear notice is shown
    and the PR keeps its title line;
  - PRs read generically (`PR 302`, `PRs 302, 310`) while a line holds one repo, and as
    `web#302, api#88` once it holds more than one; they sort by repo, then number.
- **Notices.** A source that fails (no credential, token refused or expired, rate limited, offline,
  can't see the org or repos) or is truncated becomes a notice naming it, shown beside the button
  and never added to the notes. The other source's lines are still used; if Linear fails, GitHub
  PRs fall back to the unmatched rules above (no lookup).
- **Late replies** go to the notes editor as it is when they arrive (`SuggestButton` calls the
  latest callback). The timer panel keys the button to its target entry, so a reply for an entry
  you've switched away from is dropped.
- **Errors** map to plain messages: HTTP 401 or `AUTHENTICATION_ERROR` → the token was refused; HTTP
  429 or `RATELIMITED` → rate limited; no reply at all (DNS, refused, TLS, timeout) → offline, with
  the underlying reason; any other GraphQL error → the service's own message.
- **Commands.** `add_integration`, `set_integration_enabled`, `set_integration_config`,
  `integration_credential_status`, `save_integration_credential`, `test_integration`,
  `remove_integration` work for any kind; config and enabled are saved by separate commands so a
  toggle never races a field edit.
- **Settings UI.** Settings → Integrations lists each active project with its integrations and an
  **Add integration** dropdown offering only the kinds it lacks. The Suggest button (labelled
  **Suggest**) shows when a project has at least one enabled integration.

## Shell behavior

- **Tray-first.** Closing the window hides it. The app quits only from the tray menu.
- **Quitting stops the timer** at that moment, so the timer never runs while the app is closed.
  Idle time is kept, as if the prompt were answered Keep.
- **Single instance.** Launching again shows the existing window, unless that launch passed
  `--hidden`. The lock is keyed by the identifier, so a debug build never hands off to an installed
  release build.
- **Hidden start.** The window is created hidden (`visible: false`) and shown during setup, unless
  the app was launched with `--hidden`, as the login entry does.
- **Indicators.** While timing, the tray icon gets a red dot. On Windows the taskbar button gets an
  overlay badge. While the idle prompt waits, both show an amber "!" badge instead (`with_bang`,
  `bang_badge`), and the tray's start/stop item opens the window.
- **Tray changes reach the UI** through the `timer-changed` event, which `api.onTimerChanged`
  subscribes to.
- The database lives at `<app data dir>/timekeeper.db` (identifier `dev.cathedraltree.timekeeper`).
- **Debug builds run beside the installed app.** `for_debug` in `lib.rs` appends `.dev` to the
  identifier before the app is built. That moves the data dir, WebView2 profile, keychain service
  and single-instance lock away from the release build's. It also adds "(dev)" to the window
  title, and `APP_NAME` does the same for the tray.

## Debug overrides

Debug builds read these environment variables (`src-tauri/src/overrides.rs`); release builds ignore
them. An invalid value fails startup instead of being ignored.

| Variable              | Replaces                                         |
| --------------------- | ------------------------------------------------ |
| `TK_DATA_DIR`         | the app data dir; backups follow, in `backups/`  |
| `TK_V1_IMPORT_DB`     | the v1 database both imports read                |
| `TK_HEARTBEAT_SECS`   | the 30-second heartbeat interval                 |
| `TK_STALE_AFTER_SECS` | the two-minute stale window `recover_stale` uses |
| `TK_IDLE_SECS`        | the `idle_minutes` setting, in seconds           |

They exist for `scripts/smoke-windows.ts`, apart from `TK_IDLE_SECS`, which is for trying the idle
prompt by hand. `TK_DATA_DIR` doesn't move WebView2's profile; the
script sets `WEBVIEW2_USER_DATA_FOLDER` for that. Single instance is keyed by the app identifier, not the
data dir, so an overridden run still hands off to any other running debug build. It never hands off
to an installed release build.

## Linux packaging

On Linux, TimeKeeper installs as an Arch package built locally from `packaging/arch/PKGBUILD` with
`makepkg -sif`. There's no Tauri bundle target for Linux (`bundle.targets` is `nsis`): Tauri's
`.deb`, `.rpm` and AppImage don't fit Arch, and an AppImage couldn't ship the hand-off's systemd
units, so makepkg is the native route. The PKGBUILD builds the binary with
`tauri build --no-bundle`, builds `timekeeper-handoff`, and installs:

| What                               | Where                                                             |
| ---------------------------------- | ----------------------------------------------------------------- |
| `timekeeper`, `timekeeper-handoff` | `/usr/bin/`                                                       |
| Launcher entry                     | `/usr/share/applications/timekeeper.desktop`                      |
| Icons                              | `/usr/share/icons/hicolor/{32x32,128x128,256x256,scalable}/apps/` |
| Hand-off units, off until enabled  | `/usr/lib/systemd/user/`                                          |
| `handoff.env.example`              | `/usr/share/doc/timekeeper/`                                      |

- The version is read from `Cargo.toml` when makepkg reads the PKGBUILD, so it can't drift. A
  `pkgver()` function would rewrite the tracked PKGBUILD on every bump.
- The binary stays `timekeeper`: the hand-off's process check and its units depend on the names.
- The `arch-package` CI job runs the same `makepkg` in an Arch container, installs the result and
  checks its files and libraries, that nothing lands in `/etc` and that the hand-off isn't enabled.
  It uploads nothing (see [Security](#security)).

## Security

TimeKeeper reads a client's Linear and GitHub on the user's behalf, so it holds credentials that
reach into another organization. This section is written to be shared with that organization.

**Where credentials live**

- One credential per project and service: a Linear personal API key or a GitHub fine-grained
  token. It is kept only in the OS credential store: Windows Credential Manager, or the Secret
  Service (GNOME Keyring, KWallet) on Linux. With no credential store, saving fails; there is no
  plain-file fallback.
- A credential is checked with the service before it is stored, and is never written to the
  database, settings, backups or logs. The UI never receives it: it gets the last four characters,
  plus, after Save or Test, the account name and (for a GitHub token) the expiry. Error messages
  can carry the service's reply or a network or OS error, but never the credential.
- Removing an integration deletes its credential from the OS it's removed on. Turning an
  integration off, or archiving its project, keeps the credential. On a dual-boot machine each OS
  keeps its own copy, and the database that moves between them holds none. Revoking the credential
  at Linear or GitHub is the way to be sure no copy still works.

**What the app can reach**

- Two fixed endpoints over HTTPS, `api.linear.app/graphql` and `api.github.com/graphql`, with
  read-only queries, on demand. There are no writes to either service, no updater and no telemetry.
- Recommended scopes: a Linear key with Read permission, limited to the client's teams; a GitHub
  fine-grained token for the client's organization and only the repositories needed, with
  Metadata, Pull requests and Contents read-only and a short expiry. Contents is needed because
  commits on a pull request count as work; it also lets the token read those repositories' code.
- The UI runs under a strict Content Security Policy (`tauri.conf.json`): scripts, styles and
  images from the app bundle only, and network access only to the app's own backend.
  `src-tauri/src/navigation.rs` stops the window navigating anywhere else, and new windows are
  refused. Besides the app's own commands, the UI may only listen for events and write to the
  clipboard (`capabilities/default.json`), and no command returns a credential.

**Supply chain**

- Dependencies are pinned by `Cargo.lock` and `package-lock.json`. CI installs exactly those
  (`npm ci`, `cargo --locked`), and `.npmrc` stops npm packages running install scripts. The Rust
  toolchain is pinned in `rust-toolchain.toml`.
- `.github/workflows/v2-audit.yml` runs `cargo deny` (RustSec advisories; crates from crates.io
  only, per `deny.toml`) and `npm audit` on every change and weekly.
- v2's workflows pin their actions to commits. Every workflow in the repository runs with a
  read-only token and no secrets. CI builds nothing that gets installed: the app is built and
  installed locally by its one user. The `arch-package` job builds the Arch package only to check
  it, and uploads nothing.
- The repository has Dependabot alerts, secret scanning and push protection on: GitHub flags
  known-vulnerable dependencies, scans the code and its history for committed credentials, and
  blocks any push that contains one. v1 is unsupported, so repository rules dismiss every alert on
  `v1/package-lock.json` as it's raised.

**Limits**

- Any program running as the same OS user can read that user's credential store. That holds for
  every desktop app that stores credentials. The defenses are the narrow scopes above, a short
  expiry, and revoking the token at Linear or GitHub if the machine is ever compromised.
- On Linux, a keyring with no password is stored unencrypted on disk. Omarchy creates one by
  default, since it logs in automatically. Give the keyring a password, or at least keep
  `~/.local/share/keyrings` out of backups and syncing. Full-disk encryption covers it only while
  the machine is off.
