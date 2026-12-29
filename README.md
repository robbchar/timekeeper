# TimeKeeper

Tauri 2 + React/TypeScript + SQLite. A tray-first time tracker. It replaced the v1 Electron app at 2.0.0.

- [ARCHITECTURE.md](ARCHITECTURE.md): layers, data model, times, migrations, v1 import, backups and settings.
- [CLAUDE.md](CLAUDE.md): rules and checklists for changing the code.

## Layout

```
core/        Pure Rust: schema, v1 import, timer, totals. No GUI dependencies.
src-tauri/   Tauri shell: tray icon, window, the commands the UI calls.
src/         React UI. `api.ts` is the only file that talks to the backend.
packaging/   The Arch Linux package (`arch/PKGBUILD`).
v1/          The retired Electron app, frozen at tag `v1-final`. Nothing builds or tests it.
```

## Run it (Windows)

One-time prerequisites:

1. **Rust**: install from <https://rustup.rs> (default options).
2. **Microsoft C++ Build Tools**: from <https://visualstudio.microsoft.com/visual-cpp-build-tools/>,
   choose "Desktop development with C++".
3. **WebView2**: already present on Windows 10/11.
4. **Node 26**: pinned in `.nvmrc` (`nvm use` / `fnm use`); `npm install` refuses older versions.
5. The Rust version is pinned in `rust-toolchain.toml`; rustup installs it on first build.

Then, from the repo root:

```bash
npm install
npm run prepare        # once per clone: installs the pre-commit hook
npm run tauri dev      # first build takes a few minutes; later ones are fast
```

Debug builds (`tauri dev` and the smoke test) use the identifier `dev.cathedraltree.timekeeper.dev`,
so they run beside the installed app without touching it. They have their own database, which imports
v1 on first launch, their own keychain entries, and backups in that data folder's `backups`. The
window title and tray say "(dev)".

On Windows, `npm run tauri build` produces the installer, `target/release/bundle/nsis/TimeKeeper_<version>_x64-setup.exe`.
The installer is Windows-only: `bundle.targets` is `nsis`, so other platforms get no bundle. On Arch
Linux, build the [package](#install-upgrade-uninstall-arch--omarchy) instead.

The app icon's source is `src-tauri/icons/icon.svg`. After editing it, regenerate the sizes with
`npm run icons`. Keep the clock hands out of the bottom-right corner, where the timing dot covers
part of the ring.

To work on the UI alone in a browser (in-memory sample data, no Rust needed): `npm run dev`
and open <http://localhost:1420>.

## Install, upgrade, uninstall (Windows)

- **Install**: run the setup exe. It installs for the current user only (no admin prompt) into
  `%LOCALAPPDATA%\TimeKeeper`, with a Start menu shortcut. If v1 (the Electron "TimeKeeper") is
  still installed, uninstall it first: it uses the same shortcut names, so installing over it
  leaves two "TimeKeeper" entries in Apps, and removing v1 afterwards deletes the shortcuts.
- **Upgrade**: run a newer setup exe. When its version is higher, it offers to uninstall the old
  build first, which opens the old uninstaller. Either answer keeps your data as long as you leave
  "Delete the application data" unticked there. A build that changes the database's schema copies
  the database to `Documents\TimeKeeper backups` before it updates it. Builds before 2.0.0 were
  named "TimeKeeper v2", and the installer looks for the old install by name, so it won't offer
  to remove one. Uninstall "TimeKeeper v2" yourself first, leaving "Delete the application data"
  unticked; otherwise both stay installed and both start at login.
- **Uninstall**: Settings → Apps → TimeKeeper. Your data is kept unless you tick "Delete the
  application data", which removes `%APPDATA%\dev.cathedraltree.timekeeper`. Backups in Documents
  are never touched. It also removes the start-at-login entry.
- **Start at login**: Settings → Startup → "Start TimeKeeper when I log in" (off by default). It
  starts in the tray with no window. Either choice survives upgrades, including turning it off in
  Task Manager's Startup apps, which turns the toggle off too. Release builds only: debug builds
  hide the toggle. On Linux the same toggle writes
  `~/.config/autostart/dev.cathedraltree.timekeeper.desktop`; deleting that file, or turning it off
  in your desktop's startup settings, turns the toggle off.
- **Version**: set it in `[workspace.package]` in `Cargo.toml`. The crates inherit it, and
  `tauri.conf.json` has no `version`, so the installer uses it too. A PR that adds a migration
  bumps the minor version, so the installer can tell builds on either side of a schema change apart.
- **Don't change** `identifier`, `productName` or `bundle.publisher` in `tauri.conf.json` lightly.
  - The identifier names the data folder.
  - The installer finds an existing install by `productName`. A renamed build installs alongside
    the old one, and both use the same data folder.
  - The old install's folder is read from `HKCU\Software\<publisher>\<productName>`, so a new
    publisher breaks "uninstall before installing" ("Unable to uninstall!"). Choosing "Do not
    uninstall" gets past it once.

## Install, upgrade, uninstall (Arch / Omarchy)

There's no download: you build the package from this repo. `-s` installs what the build needs
(Node, rustup, the WebKit libraries) through pacman, `-i` installs the package, and `-f` rebuilds
even when this version was built before. Without `-f`, makepkg reinstalls the old build.

```bash
git clone https://github.com/robbchar/timekeeper.git
cd timekeeper/packaging/arch
makepkg -sif
```

- **Upgrade**: `git pull`, then `makepkg -sif` again in `packaging/arch`. On a dual boot, keep both
  systems on the same minor version; see the [hand-off](#dual-boot-linux--windows-hand-off).
- **Uninstall**: `sudo pacman -R timekeeper`. Your data in
  `~/.local/share/dev.cathedraltree.timekeeper/` and your backups stay.
- **What it installs**: `timekeeper` and `timekeeper-handoff` in `/usr/bin`, a launcher entry and
  icons, and the hand-off's systemd user units, which stay off until you enable them.
- **Backups** go to your Documents folder (`xdg-user-dir DOCUMENTS`), or `~/Documents` when none is
  set. For a lowercase folder, run `xdg-user-dirs-update --set DOCUMENTS ~/documents`, and
  TimeKeeper follows it.
- If TimeKeeper can't start, a dialog shows the reason and the folders.

## Your data

- TimeKeeper keeps its database at `%APPDATA%\dev.cathedraltree.timekeeper\timekeeper.db`
  (Linux: `~/.local/share/dev.cathedraltree.timekeeper/`). On a dual-boot PC the
  [hand-off](#dual-boot-linux--windows-hand-off) keeps the two in step.
- **Settings → Back up now** writes a copy of the database to
  `Documents\TimeKeeper backups\timekeeper-<date>_<time>.db`. It's safe while the timer runs.
- Backups are also automatic, in the same folder:
  - `timekeeper-auto-<date>.db` once a day. Only the newest 30 of these are kept.
  - `timekeeper-before-update-<date>_<time>.db` before a new build updates the database's schema.
    These are kept forever. If this copy can't be written, the app doesn't start, rather than
    update without one.
- To restore a backup, quit TimeKeeper, delete `timekeeper.db-wal` and `timekeeper.db-shm` if present, and
  copy the backup over `timekeeper.db`.
- If TimeKeeper can't open its database (for example, it was written by a newer build), it shows a message
  with the reason and the folders instead of starting. Install the newer build, or restore a
  backup.
- On first launch it imports v1 from `%APPDATA%\timekeeper\timekeeper.db`. The v1 file is opened
  **read-only** and never changed.
- To bring in time recorded in v1 since then, use **Settings → Import new sessions from v1**. It
  adds only sessions v2 doesn't have yet, so running it twice adds nothing.
- Sessions still open in v1 are left out until you end them there. The next import brings them in
  whole.
- An imported session you later edit in v1 keeps its imported values in v2. An imported entry you
  delete in v2 comes back, with v1's current values, the next time you import.
- v1 sessions whose project was deleted, or whose start time can't be read, are skipped and counted
  in the import notice rather than failing the import.
- Integration tokens (a Linear key, a GitHub token), if you add them, live in Windows Credential
  Manager, or on Linux in the Secret Service (GNOME Keyring or KWallet, which must be running), one
  per project and integration, not in `timekeeper.db` or backups. **Remove** in Settings deletes
  the token. The app talks to `api.linear.app` and `api.github.com` only when you save or test a
  token or press **Suggest**, and to nothing else. It only reads from them.

## Dual boot: Linux ↔ Windows hand-off

For one PC that boots both. Linux holds the live data. `timekeeper-handoff` copies it to the Windows
folder at shutdown and brings Windows' changes back at login, so each OS shows the same hours,
including a timer left running. Design: [ARCHITECTURE.md](ARCHITECTURE.md#linux--windows-hand-off).

**Windows, once.** Run these in an admin terminal, and keep device encryption (BitLocker) off.
Omarchy's dual-boot guide already needs that.

Fast Startup and hibernation off. Turning hibernation off turns Fast Startup off too:

```bash
powercfg /h off
```

Hardware clock in UTC, so neither OS shifts the other's time:

```bash
reg add "HKEY_LOCAL_MACHINE\System\CurrentControlSet\Control\TimeZoneInformation" /v RealTimeIsUniversal /d 1 /t REG_DWORD /f
```

Windows Update can turn Fast Startup back on. The symptom is a "Couldn't reach" or "Couldn't read"
notice at login.

**Linux, once.**

- Mount the Windows partition at boot, owned by you. Find its UUID with `lsblk -f` and your ids with
  `id -u` and `id -g`, then add this to `/etc/fstab`:

  ```
  UUID=<windows-partition-uuid>  /mnt/windows  ntfs3  uid=1000,gid=1000,windows_names,nofail,x-systemd.before=user@1000.service  0  0
  ```

  `nofail` alone lets shutdown unmount the partition before push runs.
  `x-systemd.before=user@<your uid>.service` keeps it mounted until your session has stopped. Use
  your own uid (from `id -u`) in both places.

- No Linux hibernation, including suspend-then-hibernate. A hibernated Linux keeps the partition
  mounted, and booting Windows meanwhile skips both hand-offs and risks the NTFS disk. Plain suspend
  is fine.
- Keep both on the same minor version (2.2.0 and 2.2.3 work together): the database's layout only
  changes in a minor release. A mismatch is refused, never migrated or overwritten: the tool refuses
  a newer Windows copy, and TimeKeeper on Windows refuses a newer Linux one.
- Enter integration tokens (Linear key, GitHub token) once on each OS. They live in that OS's
  keychain.
- Start TimeKeeper at login with its own start-at-login setting. Don't add a Hyprland `exec-once` line or
  another autostart: it could start TimeKeeper before the pull has finished.
- The tool tells whether TimeKeeper is running by who has the database open, whatever the binary is called.
  It also looks for a process named `timekeeper` as a backstop. A package that renames the binary
  can update `V2_PROCESS` in `handoff/src/host.rs`.
- Notices use `notify-send`.

**Install.** The [Arch package](#install-upgrade-uninstall-arch--omarchy) ships the tool and its two
systemd user units, both off. Then:

```bash
install -Dm600 /usr/share/doc/timekeeper/handoff.env.example ~/.config/timekeeper/handoff.env   # then edit it
systemctl --user daemon-reload
systemctl --user enable timekeeper-handoff.service timekeeper-handoff-notify.service
```

Edit `handoff.env` to set your mount point and Windows user name. The first login after that pulls
the Windows data.

After the first reboot, check that push ran. This should show "Pushed the Linux copy to Windows.":

```bash
journalctl --user -u timekeeper-handoff -b -1
```

**Day to day.** Nothing to do. Quit TimeKeeper and shut down Linux: it pushes. Log in: it pulls. If
something needs you, the notice is shown at each login until a pull or `keep` clears it.

- `timekeeper-handoff status` shows the record, both copies, what a pull would do and any notice.
  It changes nothing.
- **Both sides changed** (you used Windows, and Linux too without a push in between): nothing was
  copied. Pick the winner with `timekeeper-handoff keep linux` or `timekeeper-handoff keep windows`.
  The other copy is backed up to `Documents/TimeKeeper backups` first. Quit TimeKeeper before running it.
- **Corrupt Windows copy:** `keep` refuses, because it can't back it up. Move `timekeeper.db` (and
  any `-wal` or `-shm`) out of the Windows folder by hand, then run `timekeeper-handoff keep linux`.
- **A timer running across a switch:** back within 2 minutes, it keeps running and the reboot
  counts. Slower, it stops at the last heartbeat.
- **Start at login:** if it's off on Linux, that setting crosses over, and a later Windows upgrade
  won't restore Windows' login entry. Turn it back on in Windows Settings after an upgrade, or keep
  it on in Linux.
- Logs: `journalctl --user -u timekeeper-handoff`.

## Behaviour worth knowing

- Closing the window hides it; the app lives in the tray. Quit from the tray menu. Quitting stops a
  running timer at that moment, keeping any idle time.
- Left-click the tray icon to open the window. The tray menu shows the running time and can
  start/stop the last-used project (or the first active one, if that project is archived). While timing, the tray icon gets a red dot, and on Windows the
  taskbar button gets a red-dot badge too. Windows 11 hides new tray icons in the "^" overflow;
  drag it onto the taskbar to keep it visible.
- Idle time (Windows, and Linux on Wayland desktops such as Hyprland; not GNOME): if you come back
  to a running timer after 20 minutes without touching the keyboard or mouse, the window comes up
  and asks whether to **Keep** that time or **Discard** it. Discard drops only the time away: timing
  carries on from when you came back. Sleep counts as idle too. If you go idle again before
  answering, you're asked about that stretch next. The prompt can't be closed without answering.
  While it waits, the tray icon and taskbar badge show an amber "!" instead of the red dot, and the
  tray's start/stop item opens the prompt. The 20 minutes, or turning it off, is on the Settings
  page. Idle time while the timer is stopped is ignored.
- The running timer is an open interval in the database, so a crash loses nothing. If the app dies
  while timing, the next launch stops the timer at the last heartbeat (written every 30s) and says so,
  or where you went idle if that came first.
- To switch projects while timing, pick another in the timer's list and press **Switch to …**, or
  press **Start** on one of today's entries. The timer moves over with no gap, and the time adds to
  that project's entry for today. The running entry has **Stop**. Past days and archived projects
  have no Start.
- The project picker beside **Totals** filters the totals and the day list. While it's on, a line
  above the days names the project, and **Show all** clears it.
- Copy buttons on each day's entry: **Time**, **Notes**, **Date**. Formats, and which day the week starts on, are on the Settings page.
  Time can be `02:15:30`, `2:15`, `2.26` or FreshBooks' `2h 15m`; the choice also sets how
  durations are shown.
- Projects are renamed, recolored and archived on the Settings page. An archived project leaves the
  timer's list but keeps its history and stays in the totals filter.
- Each project can round what **Time** copies (5–60 minute steps; up, nearest or down). The hover
  text shows the exact value too; nothing rounded is stored.
- Integrations are per project, added from **Add integration** on the Settings page. Linear takes
  an optional team key (e.g. `LABS`); GitHub takes an owner (the client org or your user account)
  and, optionally, repo names. Each has its own token, checked before it is saved: Linear's key must
  be accepted, and GitHub's fine-grained token must see the owner and its repos and have
  **Pull requests: Read-only** and **Contents: Read-only**. Contents covers a PR's commits; the app
  reads only who wrote each commit and when, never code. Test shows when a GitHub token expires.
  To fill in the token form, open
  `https://github.com/settings/personal-access-tokens/new?target_name=<org>&pull_requests=read&contents=read`,
  then set Repository access to all or selected repos. Repository permissions don't appear while
  it's on public repos only.
- For projects with an integration on, **Suggest** under the timer's notes and under each day's
  entry appends lines for that day. Linear gives one line per label (or project, for unlabelled
  issues) with the keys of the issues you moved, commented on or had a PR change on, e.g.
  `product access isolation (LABS-778, LABS-864)`. GitHub adds a line per pull request you worked on
  (commits, merging or commenting on your own PR), named by its title, e.g.
  `Fix login redirect (PR 298)`, then a `review (PRs 302, 310)` line for ones you only reviewed. A
  worked PR whose branch or title names a ticket Linear didn't report fetches that ticket, so it
  shows as the ticket. A PR whose ticket Linear reported shows as the ticket only; PRs from several
  repos on one line read `web#302, api#88`. Issues you only created or were assigned are left
  out. It never replaces what you wrote; in the day list it opens the notes so you can trim the
  lines before they save. If a source fails, a notice beside the button says so and the other
  source's lines still appear. Commits you push to a colleague's PR are found only if the PR also
  involves you.

## Tests

See [CLAUDE.md](CLAUDE.md#testing).
