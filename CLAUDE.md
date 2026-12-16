# TimeKeeper

TimeKeeper: a Rust `core` crate, a thin Tauri shell and a React/TypeScript UI, with SQLite for
storage. `v1/` holds the retired Electron app, frozen at tag `v1-final`: nothing here applies to
it, and it takes no new changes.

Read [ARCHITECTURE.md](ARCHITECTURE.md) before changing the data model, the commands or anything that
crosses the Rust↔UI boundary. Run instructions are in the [README](README.md).

## Package manager

npm (`package-lock.json` is committed). There are no path aliases.

## Hard rules

- **Only `src/api.ts` imports `@tauri-apps/*`.** Components call `api`, never `invoke`.
- **`core` never reads local time.** Take `now: DateTime<Utc>` and `today: NaiveDate` as parameters;
  the shell supplies them.
- **Store instants as UTC RFC 3339 and days as local `YYYY-MM-DD`.**
- **Never edit an applied migration.** Append a new one.
- **Data rules belong in `core`.** Commands in `src-tauri/src/lib.rs` stay thin.
- **Never commit a `TK_V1_DB` path or any real v1 data.**

## Adding an operation

Four places, in order. Commands are called by string name, so skipping step 2's registration or the
mock still typechecks and passes UI tests; it fails at runtime (in the app, or in `npm run dev`):

1. `core/src/lib.rs`: a `Store` method, plus a test in `core/src/tests.rs`
2. `src-tauri/src/lib.rs`: a `#[tauri::command]` that calls it, registered in `generate_handler!`
3. `src/api.ts`: a typed wrapper (camelCase args; Tauri maps them to snake_case)
4. `src/mock.ts`: a `case` for the command, or it throws `mock: unknown command`

App commands need no entry in `src-tauri/capabilities/default.json`. Plugin and core JS APIs do:
it grants only what `src/api.ts` calls. Anything the UI loads must fit the CSP in `tauri.conf.json`
(bundle only, no remote URLs). See [Security](ARCHITECTURE.md#security).

## Adding a migration

Append a SQL string to `MIGRATIONS` in `core/src/schema.rs`. `CURRENT_VERSION` follows from the list
length. `migrations_are_idempotent` in `core/src/tests.rs` covers re-running.

A migration always means a minor bump (see [Versioning](#versioning)). Startup backs the database up
before migrating it and refuses one from a newer build; both key on the schema version, not the app
version.

## Versioning

Every PR bumps the app version, `version` in `[workspace.package]` in `Cargo.toml` (the installer
takes it from there): patch for a fix, minor for a feature or any migration, major for retiring v1
(2.0.0, done). Run `cargo update --workspace --offline` so `Cargo.lock` follows, and commit both.

Bump against main as it is when the PR merges: open PRs all edit the same line, so recheck the
number whenever you merge main into a branch.

## Adding a UI setting

Add the key to `UI_SETTINGS` in `src-tauri/src/lib.rs`, then handle its default in the UI.
`set_setting` rejects keys that aren't listed.

## Testing

From the repo root:

```bash
cargo test -p timekeeper-core   # core: schema, timer, totals, import
cargo test -p timekeeper        # shell: debug overrides, login entry (needs dist/)
cargo test -p timekeeper-handoff # hand-off tool (Linux dual boot)
npm test                        # UI: Vitest + jsdom, api.ts mocked; runs once
npm run lint                    # ESLint, type-checked rules
npm run format:check            # Prettier; `npm run format` fixes
npm run typecheck               # src/ and scripts/; `npm run build` checks src/ only
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
```

A pre-commit hook (husky + lint-staged) runs ESLint, Prettier and rustfmt on staged files.
`.npmrc` sets `ignore-scripts`, so `npm ci` doesn't install it: run `npm run prepare` once per
clone.

`npm test` already passes `--run`; calling `npx vitest` directly needs it too, or it starts watch
mode. UI tests run in `America/New_York`, so date tests cross a DST change on every machine.

Tests never touch the real keychain, Linear or GitHub: the `linear.rs`, `github.rs` and `suggest.rs` tests use fakes. The one
exception is `keychain::tests::round_trips_through_the_os_store`, which uses a scratch entry it
deletes. On Windows it runs normally; on Linux it's ignored unless run under a throwaway Secret
Service, as CI does:

```bash
XDG_DATA_HOME=$(mktemp -d) dbus-run-session -- sh -c \
  'echo -n test | gnome-keyring-daemon --unlock --components=secrets >/dev/null &&
   cargo test -p timekeeper keychain -- --ignored'
```

Login-entry tests use scratch registry keys or a scratch autostart dir, never the real ones.

Promise-returning calls must be awaited, `.catch`-ed or `void`-ed (lint enforces it). UI failures
go to `App`'s error banner through the components' `onError` prop; so do uncaught errors and
unhandled rejections, via window listeners in `App`. Render errors are caught by `ErrorBoundary` in
`main.tsx`, which shows the error, its stacks and a Reload button.

CI (`.github/workflows/v2.yml`) runs all of the above on every PR, plus shell-crate
clippy, core tests and shell tests on Windows, where the registry and Credential Manager tests run
for real. `arch-package` builds the Arch package (`packaging/arch/`) in an Arch container, installs
it and checks its contents; it uploads nothing. Clippy warnings fail the build. Clippy needs `dist/` to exist, so run `npm run build` first.
Cargo runs with `--locked`, so a version bump without `cargo update` fails CI.
The Rust version is pinned in `rust-toolchain.toml`; bump it deliberately.

`.github/workflows/v2-audit.yml` runs `cargo deny check advisories sources` (policy in `deny.toml`)
and `npm audit` on the same PRs and weekly. A new advisory can turn it red with no change here:
update the dependency, or add an `ignore` entry with a reason and an expiry. Actions are pinned to
commit SHAs; Dependabot proposes updates monthly. `.npmrc` sets `ignore-scripts`, so a dependency
that needs an install script won't get one.

On Windows, `npm run smoke:windows` builds a debug exe and runs it against temp data dirs: first-run
import (once, v1 untouched), single instance, and crash recovery with a hard kill. It takes about
20 seconds after the build. An installed v2 can stay open, because debug builds have their own
identifier. Quit any `tauri dev` run first, or single instance hands every launch to it.
It isn't in CI. The tray, badge, window, copy buttons and duration editor still need a manual look. The
[debug overrides](ARCHITECTURE.md#debug-overrides) it relies on are debug-only.

To check the import against real data, point `TK_V1_DB` at a **copy** of a v1 database. The test
`imports_real_v1_database_when_provided` is skipped without it:

```bash
TK_V1_DB=/path/to/copy/of/timekeeper.db cargo test -p timekeeper-core
```
