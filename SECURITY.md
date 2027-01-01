# Security

TimeKeeper holds Linear and GitHub credentials that reach into clients' organizations, so I take
reports seriously. It's a one-person project, though: fixes are best effort, with no SLA.

## Reporting a vulnerability

Use GitHub's private reporting: **[Report a vulnerability](https://github.com/robbchar/timekeeper/security/advisories/new)**
(Security tab → Report a vulnerability). Don't open a public issue or pull request for it.

Include what you found, how to reproduce it, and what an attacker gets out of it. I'll reply in the
advisory, and credit you in it if you want.

## Supported versions

| Version                                        | Supported        |
| ---------------------------------------------- | ---------------- |
| 2.x (Tauri, repository root), current `main`   | Yes              |
| v1 (Electron, `v1/`, frozen at tag `v1-final`) | No; it's retired |

v1 gets no fixes, critical or otherwise, and its Dependabot alerts are dismissed automatically.

There are no published builds. The app is built from source and installed locally, so a fix
ships as a commit to `main`.

## Scope

In scope:

- A Linear or GitHub credential leaving the OS credential store through the app, or showing up in
  the database, settings, backups, logs, error messages or the UI.
- The UI loading or running anything from outside the app bundle, navigating away, opening a
  window, or reaching commands its capabilities don't grant.
- The app sending data anywhere but `api.linear.app` and `api.github.com`, or writing to either.
- CI or workflow changes that expose a secret or a write token, or let unpinned code into a build.
- A dependency advisory that the app's code can actually reach and the audit workflow misses.

Out of scope:

- Anything that needs code already running as your OS user, or write access to your files: reading
  the credential store, or a crafted TimeKeeper or v1 database. That user can already read
  everything the app can.
- An unprotected Linux keyring. That's a known limit; see the design notes below.
- Advisories ignored in [`deny.toml`](deny.toml), each with a reason and an expiry, or listed
  under [Known advisories](#known-advisories), unless you can show the app reaches them.
- Tokens created with broader scopes than the recommended ones.

## Known advisories

Dependabot alerts I've looked at and left open on purpose. `cargo deny` doesn't fail on them, so
they need no `deny.toml` entry.

- **glib 0.18.5**, [GHSA-wrw7-89jp-8q8g](https://github.com/advisories/GHSA-wrw7-89jp-8q8g)
  (Dependabot alert #252, medium): `VariantStrIter` is unsound and can crash on a null pointer.
  It comes in through Tauri's GTK3 stack (gtk-rs 0.18, webkit2gtk 2.0), so it's in the Linux
  build only, and the app's own code never calls glib. The fix is glib 0.20, which can't land
  until Tauri moves off the GTK3 bindings. `cargo deny` fails unsound advisories only for direct
  dependencies. Recheck on each Tauri upgrade.

## How it's built

Where credentials live, what the app can reach, the supply-chain checks and the known limits are in
[ARCHITECTURE.md → Security](ARCHITECTURE.md#security).
