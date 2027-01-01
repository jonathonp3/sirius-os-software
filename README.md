# Castor — Software Management for Sirius OS

**Castor** is the native Software Management app for Sirius OS. It is a Rust
GTK4/libadwaita application that reads host state from rpm-ostree, RPM, and
Flatpak, manages system updates through a branded Polkit/D-Bus helper, checks
and updates Flatpaks, and natively manages AppImages without Gear Lever.

The current milestone also exposes Castor’s operations through a headless CLI
with stable JSON output for agents. Installing or removing RPM packages and
Flatpaks and repository actions remain future work; AppImages without embedded
update metadata still require manual update handling.

## Screenshots

![Castor Updates page](screenshots/updates.png)

![Castor Installed packages page](screenshots/installed.png)

More live host captures are in `screenshots/`: `flatpaks.png`,
`appimages.png`, and `image.png`. The Flatpak and AppImage captures predate the
0.6.0 action menus.

## What is implemented

### Updates

- Booted custom image reference, version, and deployment state
- Real `rpm-ostree upgrade --check` availability check
- Download size and layer count when the check reports an update
- **Download & Stage** button for the available update, with confirmation and
  administrator authentication
- **Update in progress** dialog with a Hide action while downloading and
  staging
- **Update ready** dialog after staging, with Later and a definitive
  **Restart & Update**
- Staged-update banner with **Restart & Update**
- Staged-update wording makes clear that a normal shutdown or later restart
  applies the update on the next start
- **Restart & Update** uses the active session's normal logind reboot, so it
  does not require a second administrator authentication
- Automatic-upgrade policy selector: Off, Check only, Download and stage, or
  Download, stage, and reboot
- Automatic-reboot policy requires an explicit destructive-action confirmation
- Current `rpm-ostreed-automatic.timer` state

### Update helper and Polkit service

The GUI never runs as root. A separate non-GTK `castor-helper` binary performs
only these operations:

- `stage-update` — runs `rpm-ostree upgrade` and requires a staged deployment
  to exist afterward
- `reboot` — refuses unless a staged deployment is present, then runs
  `systemctl reboot`; retained for CLI/tooling, while the GUI uses the session
  logind reboot
- `set-auto-policy <none|check|stage|apply>` — updates
  `/etc/rpm-ostreed.conf`, reloads rpm-ostreed, and enables or disables
  `rpm-ostreed-automatic.timer`
- `flatpak-update` — runs `flatpak update --system --noninteractive
  --assumeyes` for the system-wide installation

The helper refuses to run unless it is root. Castor invokes it for staging and
automatic-policy changes, and for system-wide Flatpak updates:

- **RPM install:** the GUI calls the D-Bus methods
  `org.siriusos.Castor.Helper1.{StageUpdate,SetAutomaticPolicy,UpdateFlatpaks}` on
  `org.siriusos.Castor.Helper`. D-Bus activation starts
  `castor-helper.service`, which runs `/usr/libexec/castor-helper --dbus` as
  root. Every method asks `pkcheck` to authorize the caller's system-bus name
  against the branded action `org.siriusos.Castor.manage-updates` with
  `auth_admin_keep` for active local sessions.
- **Development build:** no system service is installed, so the GUI falls back
  to the same helper through `pkexec`.

Restart & Update does not use the helper. It calls
`org.freedesktop.login1.Manager.Reboot` in the active user session, the same
logind path as GNOME's power menu, so applying a staged update does not ask
for administrator authentication again. The helper's admin-authorized
`reboot`/D-Bus `Reboot` entry point remains available for CLI tooling.

The packaged files are:

- `/usr/share/polkit-1/actions/org.siriusos.Castor.policy`
- `/usr/share/dbus-1/system.d/org.siriusos.Castor.Helper.conf`
- `/usr/share/dbus-1/system-services/org.siriusos.Castor.Helper.service`
- `/usr/lib/systemd/system/castor-helper.service`

The helper checks the caller directly with `pkcheck --system-bus-name`; it does
not trust the GUI or assume that a caller is allowed. A non-root call without a
successful Polkit authorization returns an access-denied error. The service is
activated on demand by D-Bus, so it is not enabled as an always-running daemon.
Long-running methods block until the privileged command returns; the GUI's
zbus connection has no method-call timeout, so it remains busy while a staging
operation runs instead of reporting a spurious failure.

### Installed

- Complete RPM inventory from the host
- Search by package name, version, or summary
- Layered-package count and `Layered` badges when local RPM layers exist
- Architecture and summary shown in each row
- Read-only display; no install, remove, or override actions

### Flatpaks

- Installed Flatpak application inventory
- Application ID, version, origin, branch, and system/user installation
- **Check for updates** action that lists available updates for system and
  user installations in an Available Flatpak updates group
- **Update all Flatpaks** action; only scopes with available updates are
  touched. User updates run directly, and system updates use the authenticated
  `UpdateFlatpaks` helper operation
- Automatic daily updates for system and user Flatpak installations
- No install or remove actions

### AppImages

- Native AppImage inventory discovered from installed desktop entries under
  `~/.local/share/applications`; existing Gear Lever-managed integrations are
  picked up without migration
- **Install AppImage…** file picker and **Open With Software** handling for
  `application/vnd.appimage` and `application/x-appimage`
- Dropping one or more AppImage files anywhere on the Castor window installs
  them through the same AppImage library and integration flow
- Safe metadata extraction with `7z` for the embedded desktop entry and icon;
  AppImages are never executed to read their metadata
- Launcher icon extraction keeps dotted icon names such as
  `ai.storyteller.artcraft-launcher`, resolves `.DirIcon` pointer files, and
  validates image bytes before writing the icon
- Generated desktop `Exec` lines keep `%U`/`%F` field codes unquoted, and
  startup repairs older AppImage launchers whose field codes were quoted
- Current version, embedded update-source type, available update, running
  state, pause state, rollback availability, and saved-snapshot state
- AppImage update sources are checked automatically at startup and whenever
  **Refresh**/F5 is used; **Check for updates** in the AppImage menu remains
  available for an explicit check
- Update checks for embedded `.upd_info` sources:
  - `gh-releases-zsync|owner|repo|release|pattern` through the GitHub API,
    with zsync SHA-1 comparison and asset-size/digest fallback
  - `zsync|https://…` static zsync update information
- Manual updates for selected AppImages, with progress and error feedback
- A previous-version snapshot is saved automatically before every Castor
  update. **Roll back previous version…** restores it and can pause automatic
  updates for the rolled-back apps.
- **Save snapshot of selected** keeps a separate pinned snapshot of the current
  AppImage; **Restore saved snapshot…** restores that pinned copy. Saved
  snapshots are stored per app and are not overwritten by Castor’s automatic
  rollback snapshots. One saved snapshot is kept per app; saving again replaces
  it.
- **Remove selected AppImages…** moves the AppImage files to Trash, removes
  their Castor desktop entries and icons, and deletes saved and rollback
  snapshots unless that option is unchecked
- Per-app pause state. The automatic updater skips paused and currently running
  AppImages; a successful manual update clears the pause
- Automatic daily updates delivered by a user systemd timer started at login
- Apps without embedded update information remain listed with **No update
  source**

Pinned snapshots do not disable an app’s own updater. For self-updating apps,
take the snapshot before triggering the app’s in-app update, and keep that
updater set to user-triggered installs. CurseForge, for example, does not
install automatically on quit.

Castor’s desktop entry registers it for `application/vnd.appimage` and
`application/x-appimage`. If Gear Lever is still installed and remains the
default handler, remove it or make Castor the default explicitly:

```bash
xdg-mime default org.siriusos.Castor.desktop application/vnd.appimage
```

### Agent CLI and headless automation

Castor can be driven without starting the GUI. With `--json`, every command
returns one JSON object on stdout using a stable envelope:

```json
{"ok": true, "data": {"appimages": []}}
```

Failures return a nonzero exit status and:

```json
{"ok": false, "error": "…"}
```

Commands:

```bash
castor --json status
castor --json appimage list
castor --json appimage check
castor --json appimage install ~/Downloads/Example.AppImage
castor --json appimage update --all
castor --json appimage update /path/to/Example.AppImage
castor --json appimage snapshot /path/to/Example.AppImage
castor --json appimage restore --no-pause /path/to/Example.AppImage
castor --json appimage rollback --no-pause /path/to/Example.AppImage
castor --json appimage remove /path/to/Example.AppImage
castor --json appimage remove --keep-snapshots /path/to/Example.AppImage
castor --json appimage pause /path/to/Example.AppImage
castor --json appimage resume /path/to/Example.AppImage
castor --json flatpak list
castor --json flatpak check
castor --json flatpak update --user
castor --json flatpak update --system
castor --json system check
castor --json system stage
castor --json system reboot
castor --json system policy stage
```

`castor <AppImage>` opens the GUI and installs the AppImage as if it had been
opened with Software. Authenticated commands (`system stage`, `system policy`,
and `flatpak update --system`) use the same helper and Polkit action as the
GUI. `system reboot` uses the active session’s logind path.
Manual AppImage updates clear the selected app’s pause state; `--all` and the
automatic timer skip paused and running apps.
`appimage snapshot` replaces the app’s pinned saved snapshot;
`appimage restore` restores it, while `appimage rollback` restores the
automatic previous-version snapshot. Both snapshot and restore accept any local
AppImage path, including files not yet integrated into Castor.
`appimage remove` moves the AppImage to Trash, removes its desktop entry and
icon, and deletes its snapshots unless `--keep-snapshots` is given.

Legacy automation flags (`--list-appimages`, `--check-appimage-updates`,
`--update-appimages`, and `--install-appimage`) remain supported. See
[AGENTS.md](AGENTS.md) for agent-oriented safety and release guidance.

### Automatic Flatpak updates

The RPM installs:

- `/usr/libexec/castor-flatpak-update`, which runs
  `flatpak update --noninteractive --assumeyes` for the requested scope
- `/usr/lib/systemd/system/castor-flatpak-update.service` and
  `/usr/lib/systemd/system/castor-flatpak-update.timer`, a daily enabled timer
  for the system installation
- `/usr/lib/systemd/user/castor-flatpak-update-user.service` and
  `/usr/lib/systemd/user/castor-flatpak-update-user.timer`, a daily timer for
  the user installation
- `/etc/xdg/autostart/castor-flatpak-update-user.desktop`, which starts the
  user timer at login

The system timer updates system-wide Flatpak applications and runtimes as root.
The user timer updates per-user Flatpaks without a prompt. The COPR RPM
enables the system timer through its package preset; the direct RPM enables it
in its install scriptlet.

Useful checks:

```bash
systemctl list-timers castor-flatpak-update.timer
journalctl -u castor-flatpak-update.service
systemctl --user list-timers castor-flatpak-update-user.timer
journalctl --user -u castor-flatpak-update-user.service
```

To opt out, mask the timers:

```bash
sudo systemctl mask castor-flatpak-update.timer
systemctl --user mask castor-flatpak-update-user.timer
```

### Automatic AppImage updates

The RPM installs:

- `/usr/libexec/castor-appimage-update`, which runs
  `castor appimage update --all`
- `/usr/lib/systemd/user/castor-appimage-update.service`
- `/usr/lib/systemd/user/castor-appimage-update.timer`, a daily timer with
  `Persistent=true` and a randomized 30-minute delay
- `/etc/xdg/autostart/castor-appimage-update.desktop`, which starts the timer
  at login

The timer updates every unpaused, Castor-managed AppImage without prompting,
skips currently running AppImages, and keeps the previous version as a
rollback snapshot before replacing a file. It does not use Gear Lever.

Useful checks:

```bash
systemctl --user list-timers castor-appimage-update.timer
systemctl --user status castor-appimage-update.timer
journalctl --user -u castor-appimage-update.service
systemctl --user start castor-appimage-update.service
```

To opt out, mask the timer:

```bash
systemctl --user mask castor-appimage-update.timer
```

Automatic Flatpak and AppImage updates are enabled by the RPM installation.

### Image

- Current BlueBuild/rpm-ostree image reference, version, digest, and state
- Booted and previous deployments
- Locally layered packages and base package removals
- Automatic-upgrade policy and timer state

### Shell and identity

- `AdwNavigationSplitView` sidebar and page headers
- Native `AdwHeaderBar`, menu, About window, `AdwPreferencesPage` groups,
  `AdwActionRow` rows, search entry, and list states
- Flatpak and AppImage action menus, selectable AppImage rows, and live
  update/snapshot/restore/rollback/pause status rows
- Refresh all data with the header action, main menu, or F5 / Ctrl+R
- Quit with Ctrl+Q
- About window from the main menu
- Dedicated `org.siriusos.Castor` icon, desktop entry, and AppStream metadata
- Automatic Sweet and Space-dark libadwaita color overlays matched to GNOME’s GTK theme and light/dark mode
- RPM packaging and CI release workflows

## Theme integration

Castor follows GNOME's GTK theme and light/dark color scheme and includes
bundled libadwaita overlays for the Sweet family and Space-dark. Selecting one
of those themes with the Quick Theme Switcher extension—or changing
`gtk-theme` or `color-scheme` another way—updates the open window without a
restart. There is no per-app switch to enable.

Themes without a bundled overlay use their own libadwaita CSS when present,
otherwise libadwaita's default colors. Per-user overrides live at
`~/.local/share/themes/<gtk-theme>/libadwaita/{light,dark}.css`.

See [App theme integration](https://github.com/jonathonp3/sirius-os-themes/blob/main/docs/app-theme-integration.md)
for the switch flow, bundled variants, and resolution order.

## Scope and limitations

Not implemented:

- Installing or removing RPM packages and layered packages
- Searching remote Fedora/RPM Fusion repositories
- Installing or removing Flatpaks
- Update checking for AppImages without embedded GitHub/zsync update
  information
- Repository management
- A dedicated systemd service for automatic background staging outside the
  existing rpm-ostreed timer
- An automated VM integration job in CI

The in-app write paths are system update staging and policy changes, system
Flatpak updates, AppImage installation/update/snapshot/restore/rollback/pause/
removal, and the session reboot. The package also installs the automatic
Flatpak and AppImage update timers described above. Installing or removing
packages and Flatpaks remains read-only in the GUI.

## Data sources

| Area | Source |
| --- | --- |
| Image and deployments | `rpm-ostree status --json` |
| Available image update | `rpm-ostree upgrade --check --unchanged-exit-77` |
| Automatic upgrade policy | `/etc/rpm-ostreed.conf` |
| Automatic upgrade timer | `systemctl is-enabled rpm-ostreed-automatic.timer` |
| RPM inventory | `rpm -qa --qf ...` |
| Layered package names | rpm-ostree deployment fields |
| Flatpak applications | `flatpak list --app --columns=...` |
| Available Flatpak updates | `flatpak remote-ls --updates --system/--user ...` |
| AppImages | Desktop entries under `~/.local/share/applications`; metadata and `.upd_info` via `7z`/`readelf` |
| AppImage update checks | Embedded `gh-releases-zsync` through the GitHub API or `zsync\|URL` |
| Automatic Flatpak updates | `castor-flatpak-update*.timer` -> `flatpak update --noninteractive --assumeyes` |
| Automatic AppImage updates | `castor-appimage-update.timer` -> `castor-appimage-update.service` -> `castor appimage update --all` |
| Stage update | D-Bus `StageUpdate`, or `pkexec castor-helper stage-update` |
| Staged restart | GUI/CLI: session logind `Reboot`; helper-owned `reboot` remains for tooling |
| System Flatpak update | D-Bus `UpdateFlatpaks`, or `pkexec castor-helper flatpak-update` |
| Automatic policy | D-Bus `SetAutomaticPolicy`, or `pkexec castor-helper set-auto-policy` |
| Helper authorization | `pkcheck --action-id org.siriusos.Castor.manage-updates --system-bus-name ... --allow-user-interaction` |

## Run

Build dependencies on Fedora:

```bash
sudo dnf install gtk4-devel libadwaita-devel pkgconf-pkg-config rust cargo
```

Runtime tools:

- `rpm-ostree`
- `rpm`
- `flatpak`
- `7zip` (`7z`) for safe AppImage metadata extraction
- `binutils` (`readelf`) for reading embedded AppImage update information
- `desktop-file-utils` for refreshing the desktop database after integration
- `systemctl`
- `polkit` (`pkexec`, `pkcheck`) with a Polkit authentication agent for update
  actions

Build both binaries, then run:

```bash
cargo build --locked
./target/debug/castor
```

Checks:

```bash
cargo test --locked
cargo build --release --locked
```

## Packaging

Castor has two complementary package paths:

- **COPR source RPM** for normal Fedora/Sirius OS installs and BlueBuild. The
  COPR package is named `sirius-os-software`; the executable remains `castor`.
- **GitHub releases** for a direct prebuilt RPM for offline installs.

### RPM via COPR (recommended for system updates)

The canonical RPM spec is `packaging/sirius-os-software.spec`. It builds the
GUI and helper from source using a vendored Cargo tree, so COPR can build it
without network access. It installs the service, branded Polkit policy, D-Bus
policy and activation file, D-Bus-activated systemd unit, the Flatpak update
helpers and timers, the AppImage update helper and timer, autostart entries,
desktop entry, icons, and AppStream metadata.

Enable the repository and install:

```bash
sudo curl -Lo /etc/yum.repos.d/_copr_jonathonp3-sirius-os.repo \
  "https://copr.fedorainfracloud.org/coprs/jonathonp3/sirius-os/repo/fedora-$(rpm -E %fedora)/jonathonp3-sirius-os-fedora-$(rpm -E %fedora).repo"
sudo rpm-ostree install sirius-os-software
```

For a BlueBuild recipe, add the same COPR repository and package:

```yaml
- type: dnf
  repos:
    files:
      - https://copr.fedorainfracloud.org/coprs/jonathonp3/sirius-os/repo/fedora-%OS_VERSION%/jonathonp3-sirius-os-fedora-%OS_VERSION%.repo
  install:
    packages:
      - sirius-os-software
```

The source-RPM pipeline mirrors the working DeepSeek Harness COPR pipeline.
`.github/workflows/copr.yml` runs on `v*` tags and manual dispatch, builds an
SRPM with `scripts/build-srpm.sh`, verifies the tag matches `Cargo.toml`, and
submits it to the `jonathonp3/sirius-os` COPR project. A tag build also creates
a draft GitHub release and uploads the SRPM there. Packaging-only builds can be
triggered with:

```bash
gh workflow run copr.yml -R jonathonp3/sirius-os-software --ref main
```

Build the SRPM locally (requires `git`, `cargo`, `rpm-build`, and
`rpmdevtools`):

```bash
make srpm
```

After installation, invoking an update action starts
`castor-helper.service` on demand. The system Flatpak timer is enabled, and
the AppImage and user Flatpak timers are started from login autostart entries.
Useful checks:

```bash
systemctl status castor-helper.service
busctl --system introspect org.siriusos.Castor.Helper /org/siriusos/Castor/Helper
pkaction --action-id org.siriusos.Castor.manage-updates --verbose
systemctl list-timers castor-flatpak-update.timer
systemctl --user list-timers castor-appimage-update.timer castor-flatpak-update-user.timer
journalctl -u castor-flatpak-update.service
journalctl --user -u castor-appimage-update.service
journalctl --user -u castor-flatpak-update-user.service
```

### Direct RPM artifact (offline)

The latest GitHub release also carries a prebuilt `castor-*.rpm` built by
`cargo-generate-rpm` for offline installs and local testing. It is not the
COPR path.

The RPM installs the helper, branded Polkit policy, D-Bus policy and activation
file, the D-Bus-activated systemd unit, and the automatic Flatpak and AppImage
update wrappers, units, and autostart entries. On Fedora Silverblue / Sirius OS:

```bash
cargo install cargo-generate-rpm --locked   # once per development machine
cargo build --release --locked
cargo generate-rpm
sudo rpm-ostree install target/generate-rpm/castor-*.rpm
sudo systemctl reboot
```

After the reboot, invoking an update action starts `castor-helper.service` on
demand. Useful checks:

```bash
systemctl status castor-helper.service
busctl --system introspect org.siriusos.Castor.Helper /org/siriusos/Castor/Helper
pkaction --action-id org.siriusos.Castor.manage-updates --verbose
systemctl list-timers castor-flatpak-update.timer
systemctl --user list-timers castor-appimage-update.timer castor-flatpak-update-user.timer
```

### CI

- `.github/workflows/ci.yml` runs tests and a debug build.
- `.github/workflows/castor-release.yml` builds the direct RPM in a Fedora 45
  container, checksums it, and publishes it to the `latest` GitHub release.
- `.github/workflows/copr.yml` builds the source RPM, submits it to COPR, and
  attaches the SRPM to a draft release when a version tag is pushed.

## Live verification

Host read checks were run against the current BlueBuild rpm-ostree host. At
capture time the shell displayed:

- a custom BlueBuild image and two deployments
- an available image update reported by rpm-ostree
- 1,987 installed RPM packages
- 34 installed Flatpak applications
- 9 AppImages discovered from existing desktop integrations without Gear Lever
- 1 available image update, 4 AppImage updates, and 3 Flatpak updates

The native AppImage install, snapshot, update, restore, rollback, pause, and
removal paths were exercised in an isolated home directory using real AppImage
copies:

- ArtCraft installed with a generated launcher and icon; the native scanner
  found it with its desktop version and GitHub update source.
- Deneb checked, updated from 0.3.120 to 0.3.121, and retained the previous
  file as a snapshot.
- A pinned snapshot survived that update in its separate `saved` directory and
  restored the original SHA-1 after update.
- Rollback restored the exact original SHA-1 and set the per-app pause flag.
- A scheduled update skipped the paused app; a manual update resumed it and
  cleared the pause.
- Removal refused a running copy, moved the AppImage to Trash, removed its
  desktop entry and icon, and deleted snapshots/state; `--keep-snapshots` left
  the snapshot and state in place.
- Clean-home installs of ArtCraft, Deneb, Lyra, and Vega produced valid PNG
  launcher icons; ArtCraft’s `.DirIcon` pointer and dotted icon name are covered
  by regression tests.
- Flatpak update checks returned the host's three system updates; the
  user-scope update path ran as a verified no-op. The system Flatpak update
  path goes through the authenticated helper and was not triggered on this
  host.

The existing privileged helper path was validated in a disposable Fedora
Silverblue VM for `StageUpdate`, `Reboot`, and `SetAutomaticPolicy`: D-Bus
activation, Polkit authorization and denial, policy updates, a real staged
ostree deployment, and SELinux enforcement were exercised. The new
`UpdateFlatpaks` operation uses the same Polkit check and command wrapper but
has not yet been repeated through Polkit in that VM.

The test suite covers rpm-ostree deployment JSON, layered package
classification, Flatpak columns, update-check output, automatic-update policy
parsing, helper policy editing, staged-deployment detection, AppImage
update-info and zsync parsing, desktop `Exec` rewriting, AppImage state,
wildcard matching, safe naming, backward-compatible AppImage state loading,
icon-name and image-format handling, desktop field-code quoting, and AppImage
drop-path parsing: 25 tests total.

## Next steps

1. Add package layering and repository management.
2. Add Flatpak install/remove actions.
3. Add optional update-source management beyond embedded GitHub/zsync metadata.
4. Add an automated VM test that installs the RPM and exercises the existing
   and new D-Bus/Polkit helper actions in CI.

## Identity

- App ID: `org.siriusos.Castor`
- Binaries: `castor`, `castor-helper`
- COPR package: `sirius-os-software`
- Version: `0.6.5`
- License: MIT
