# AGENTS.md — Castor

Castor is the native Software Management app for Sirius OS. It reads rpm-ostree,
RPM, Flatpak, and AppImage state, manages system updates through the
`castor-helper` Polkit/D-Bus service, updates Flatpaks, and natively manages
AppImages. Agents are first-class users: most operations are available through
the headless `castor` CLI with JSON output.

## Read first

- `README.md` — features, packaging, data sources, and current limitations.
- `src/appimages.rs` — native AppImage manager, state, updater, snapshots.
- `src/backend.rs` — rpm-ostree, RPM, Flatpak, and image-update parsing.
- `src/main.rs` — GTK UI and headless CLI.
- `src/bin/castor-helper.rs` — privileged root operations.

## Hard rules

1. **Do not reintroduce Gear Lever.** Castor owns AppImage installation,
   desktop integration, update checks, updates, snapshots, rollback, removal,
   pause policy, and its update timer. Do not shell out to `gearlever` or
   `it.mijorus.gearlever`.
2. **Never execute an AppImage to inspect it.** Use `7z` for the embedded
   SquashFS metadata and `readelf` for `.upd_info`. Don't run an untrusted
   AppImage with `--appimage-extract` on the host.
3. **Always snapshot before replacing an AppImage.** Keep the previous file so
   rollback can restore it. Keep pinned saved snapshots in their separate
   `saved` directory so automatic snapshots cannot overwrite them. Restore only
   when the AppImage is not running.
4. **Preserve the pause policy.** `castor appimage update --all` and the
   automatic timer skip paused and running apps. A successful manual update
   clears that app's pause. Rollback defaults to pausing.
5. **Do not mutate user AppImages or state during development tests.** Use a
   temporary `HOME` plus `XDG_DATA_HOME`/`XDG_CONFIG_HOME`. Existing integrations
   under `~/.local/share/applications` are the source of truth; state lives in
   `~/.local/share/castor/appimage-state.json` and snapshots under
   `~/.local/share/castor/appimage-snapshots/`.
6. **Do not run privileged helper actions on a development host.** `system
   stage`, `system reboot`, `system policy`, and system Flatpak updates alter
   the machine or require Polkit. Use a disposable VM for those tests.
7. **Removal is for managed AppImages only.** It moves the file to Trash and
   removes desktop/icon/state integration. Do not remove a running AppImage.
   Snapshot deletion is the destructive default; use `--keep-snapshots` when a
   backup should survive.
8. **Never quote desktop field codes.** `%U`, `%F`, `%u`, and `%f` must remain
   unquoted in generated `Exec` lines; quoted field codes expand to an empty
   argument when GNOME launches an AppImage with no file. Castor repairs older
   launchers at startup.
7. **Do not run a global formatter over pre-existing code.** Format only the
   code you changed. The repository has existing formatting that a global
   `cargo fmt` would churn.
8. **A version bump must be pushed.** A COPR tag build checks that `vX.Y.Z`
   matches `Cargo.toml`; a local bump that never reaches `main` leaves the
   packaged version wrong.

## Build and test

```bash
cargo check
cargo test --locked
cargo build --release --locked
desktop-file-validate packaging/org.siriusos.Castor.desktop
```

The host needs GTK4, libadwaita, `7zip`, `binutils`, `flatpak`,
`desktop-file-utils`, and a Polkit authentication agent for interactive helper
operations. Rust dependencies are vendored by the COPR SRPM flow; `Cargo.lock`
is required for CI builds.

AppImage tests are deliberately pure/offline. End-to-end checks use real
AppImage copies in an isolated home, for example:

```bash
TMP=$(mktemp -d)
mkdir -p "$TMP/src"
cp ~/.local/appimages/example.appimage "$TMP/src/example.appimage"
HOME="$TMP" XDG_DATA_HOME="$TMP/.local/share" XDG_CONFIG_HOME="$TMP/.config" \
  target/debug/castor appimage install "$TMP/src/example.appimage" --json
HOME="$TMP" XDG_DATA_HOME="$TMP/.local/share" XDG_CONFIG_HOME="$TMP/.config" \
  target/debug/castor appimage check --json
```

Remember to remove the temporary tree after the test.

## Headless CLI contract

With `--json`, every command prints one object on stdout:

```json
{"ok": true, "data": ...}
```

On failure it exits nonzero and prints:

```json
{"ok": false, "error": "..."}
```

Commands:

```text
castor [--json] appimage list
castor [--json] appimage check
castor [--json] appimage install PATH...
castor [--json] appimage update --all
castor [--json] appimage update PATH...
castor [--json] appimage snapshot PATH...
castor [--json] appimage restore [--no-pause] PATH...
castor [--json] appimage rollback [--no-pause] PATH...
castor [--json] appimage pause PATH...
castor [--json] appimage resume PATH...
castor [--json] appimage remove [--keep-snapshots] PATH...
castor [--json] flatpak list
castor [--json] flatpak check
castor [--json] flatpak update [--user] [--system]
castor [--json] status
castor [--json] system check
castor [--json] system stage
castor [--json] system reboot
castor [--json] system policy <none|check|stage|apply>
```

The legacy flags `--list-appimages`, `--check-appimage-updates`,
`--update-appimages`, and `--install-appimage` remain supported for existing
automation. `castor PATH` opens the GUI and installs the AppImage. `castor` with
no arguments starts the GUI.

`flatpak update --system`, `system stage`, `system reboot`, and `system policy`
may prompt for system authorization. Don't call them from a non-interactive
agent unless authorization is arranged.

## AppImage implementation map

- `read_appimages` reads desktop entries from XDG applications and maps
  `TryExec`/`Exec` to AppImage files. It includes existing Gear Lever-created
  integrations, so no migration step is needed.
- `install_appimage` copies the file into `~/.local/appimages`, extracts only the
  root desktop entry and icon via `7z`, and writes a desktop file with
  `DESKTOPINTEGRATION=1`. Icon names keep non-image dotted suffixes, `.DirIcon`
  pointer files are resolved, and extracted bytes must look like an image.
- `repair_desktop_exec_field_codes` rewrites older AppImage launchers whose
  `Exec` field codes were quoted; it runs at Castor startup.
- Update sources come from `.upd_info`: `gh-releases-zsync` via the GitHub API
  (with zsync SHA-1 and size/digest checks) and `zsync|https://…` static files.
  Apps without embedded update information show `No update source`.
- `update_all` and the timer skip paused/running apps. Manual updates update the
  selected paths and clear their pause.
- One previous snapshot is kept per app in a directory keyed by the app path.
  Rollback restores that snapshot, updates the desktop version, and optionally
  pauses.
- A second, pinned saved snapshot is kept per app under the same directory's
  `saved/` subdirectory. `save_snapshots` replaces an existing saved snapshot;
  `restore_saved_snapshots` restores it without touching the automatic
  previous-version snapshot.
- The automatic timer runs `/usr/libexec/castor-appimage-update`, which calls
  `castor appimage update --all`.
- `remove_appimages` moves managed AppImage files to Trash, removes their
  desktop entries and managed icons, and deletes the app's snapshot directory
  and state unless snapshots are kept. If snapshots are kept, the state record
  remains so a re-imported app at the same path can still see them.
- Dropping AppImage files anywhere on the Castor window goes through the same
  `install_appimage` path as **Open With Software**.

## Agent workflow

1. Orient with `castor --json status`.
2. Inspect targeted inputs with `appimage list`, `appimage check`, or
   `flatpak check`.
3. Make the smallest change with an explicit command. For AppImages prefer
   manual `appimage update PATH...`; it clears a pause and snapshots the old
   version. If the app updates outside Castor (for example CurseForge’s own
   updater), take `appimage snapshot PATH...` first and restore it later with
   `appimage restore PATH...`.
4. Verify with the same list/status command and report the concrete result.
5. For release changes, update tests and docs before tagging.

## Release checklist

1. Bump `Cargo.toml` (and refresh `Cargo.lock` by building).
2. Add the matching release to `packaging/org.siriusos.Castor.metainfo.xml`.
3. Add the RPM changelog entry in
   `packaging/sirius-os-software.spec`.
4. Update README claims, counts, and the identity version.
5. Run `cargo test --locked` and `cargo build --release --locked`.
6. Commit, push to `main`, and push the signed tag `vX.Y.Z` only after tests
   pass. `.github/workflows/copr.yml` verifies the tag matches `Cargo.toml` and
   submits the SRPM to COPR.
7. If the UI changed, refresh the README screenshots.

## Current known gaps

- AppImages without embedded `gh-releases-zsync`/static-zsync information cannot
  be update-checked automatically.
- Flatpak installation/removal and RPM package layering are not implemented.
- The new `UpdateFlatpaks` helper operation still needs a Polkit VM test.
- Manual snapshots do not disable an app’s own in-app updater. For
  self-updating apps, keep the app’s updater set to user-triggered installs and
  snapshot before clicking its Update action.
- The native AppImage manager has unit and isolated-directory verification but
  no automated VM/RPM test in CI.
