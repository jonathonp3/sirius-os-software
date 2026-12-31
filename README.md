# Castor — Software Management prototype

**Castor** is a GNOME prototype for the future Sirius OS Software Management
app. It is a Rust GTK4/libadwaita application that reads the real host state
from rpm-ostree, RPM, Flatpak, and Gear Lever.

The current milestone makes the **Updates** page actionable through a branded
Polkit/D-Bus helper service, adds desktop and RPM packaging, and automates
Flatpak and AppImage updates. Installing or removing packages and Flatpaks,
repository actions, and the agent remain future work.

## Screenshots

![Castor Updates page](screenshots/updates.png)

![Castor Installed packages page](screenshots/installed.png)

More live host captures are in `screenshots/`: `flatpaks.png`,
`appimages.png`, and `image.png`.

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

The helper refuses to run unless it is root. Castor invokes it for staging and
automatic-policy changes:

- **RPM install:** the GUI calls the D-Bus methods
  `org.siriusos.Castor.Helper1.{StageUpdate,SetAutomaticPolicy}` on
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
- Automatic daily updates for system and user Flatpak installations
- Read-only display; no install or remove actions

### AppImages

- AppImage inventory read through Gear Lever's `--list-installed --json` CLI
- Current version, update source, available update, and running state when
  Gear Lever reports them
- Gear Lever JSON schema version shown in the group description
- Automatic daily AppImage updates through Gear Lever's non-interactive CLI,
  delivered by a user systemd timer started at login
- Read-only display; Gear Lever remains the AppImage manager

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
  `flatpak run --command=gearlever it.mijorus.gearlever --update --all --yes --force`
- `/usr/lib/systemd/user/castor-appimage-update.service`
- `/usr/lib/systemd/user/castor-appimage-update.timer`, a daily timer with
  `Persistent=true` and a randomized 30-minute delay
- `/etc/xdg/autostart/castor-appimage-update.desktop`, which starts the timer
  at login

The timer updates every Gear Lever-managed AppImage without prompting and
includes currently running apps because the wrapper passes `--force`. Gear
Lever remains the AppImage manager and owns the AppImage files.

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

Not implemented in this prototype:

- Installing or removing RPM packages and layered packages
- Searching remote Fedora/RPM Fusion repositories
- Installing or removing Flatpaks
- Installing or removing AppImages
- Repository management
- Headless agent mode
- A dedicated systemd service for automatic background staging outside the
  existing rpm-ostreed timer
- An automated VM integration job in CI

The in-app write paths are the update-helper actions and the session reboot.
The package also installs the automatic Flatpak and AppImage update timers
described above. Installing or removing packages, Flatpaks, and AppImages
remains read-only in the GUI.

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
| AppImages | `flatpak run --command=gearlever it.mijorus.gearlever --list-installed --json` |
| Automatic Flatpak updates | `castor-flatpak-update*.timer` -> `flatpak update --noninteractive --assumeyes` |
| Automatic AppImage updates | `castor-appimage-update.timer` -> `castor-appimage-update.service` -> Gear Lever `--update --all --yes --force` |
| Stage update | D-Bus `StageUpdate`, or `pkexec castor-helper stage-update` |
| Staged restart | GUI: session logind `Reboot`; CLI: `pkexec castor-helper reboot` |
| Automatic policy | D-Bus `SetAutomaticPolicy`, or `pkexec castor-helper set-auto-policy` |
| Helper authorization | `pkcheck --action-id org.siriusos.Castor.manage-updates --system-bus-name ... --allow-user-interaction` |

## Run

Build dependencies on Fedora:

```bash
sudo dnf install gtk4-devel libadwaita-devel pkgconf-pkg-config rust cargo
```

Runtime tools used by the prototype:

- `rpm-ostree`
- `rpm`
- `flatpak`
- Gear Lever Flatpak (`it.mijorus.gearlever`)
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

The screenshots and host read checks were run against the current BlueBuild
rpm-ostree host. At capture time the shell displayed:

- a custom BlueBuild image and two deployments
- an available image update reported by rpm-ostree
- 1,968 installed RPM packages with zero local layers
- 34 installed Flatpak applications
- 19 AppImages registered with Gear Lever (JSON schema 1)

Update actions were validated against the real D-Bus/Polkit path in a disposable
Fedora Silverblue VM, not on this host. The test VM was a clean Silverblue
44.20261003.0 copy; the local F45 RPM was replaced for the VM run by a
compatible RPM built from the same source in a Fedora 44 container. The RPM was
layered with rpm-ostree and the VM was booted into the new deployment. Verified:

- D-Bus activation started `castor-helper.service` as root and
  `busctl introspect` showed `StageUpdate`, `Reboot`, and `SetAutomaticPolicy`
- `pkaction` showed the branded action with the expected message, icon, vendor,
  and `auth_admin_keep` setting
- a non-root D-Bus method call was rejected with access denied by Polkit
- a temporary VM-only Polkit rule allowing that user made the same non-root call
  succeed; the rule was removed afterward
- a root D-Bus call to `SetAutomaticPolicy("stage")` updated
  `/etc/rpm-ostreed.conf` and enabled `rpm-ostreed-automatic.timer`
- the helper's `StageUpdate` D-Bus method triggered a real ostree update and the
  VM reached a staged 44.20261227.0 deployment (448 upgraded, 6 removed, 2
  added); the `busctl` test client timed out before the upgrade finished, while
  the upgrade continued and completed in the helper
- switching the VM to SELinux enforcing and triggering a fresh D-Bus
  activation still allowed `SetAutomaticPolicy` to complete; the service ran in
  `unconfined_service_t` and no new AVC denials were recorded

The host's `/etc/rpm-ostreed.conf`, deployments, and automatic-update settings
were not modified by this validation. The disposable VM is separate from the
host.

The widget/update-action UI was also tested with a fake `pkexec` that recorded
helper arguments. That verified the confirmation dialogs, the Download & Stage
busy/refresh flow, automatic-policy selection, and the automatic-reboot
cancellation path.

The test suite covers rpm-ostree deployment JSON, layered package
classification, Flatpak columns, Gear Lever JSON, update-check output,
automatic-update policy parsing, helper policy editing, and staged-deployment
detection: 10 tests total.

## Next steps

1. Add package layering and repository management.
2. Add Flatpak install/remove actions.
3. Add the headless agent interface and packaging for the BlueBuild image.
4. Add an automated VM test that installs the RPM and exercises the D-Bus/Polkit
   actions in CI.

## Identity

- App ID: `org.siriusos.Castor`
- Binaries: `castor`, `castor-helper`
- COPR package: `sirius-os-software`
- Version: `0.5.2`
- License: MIT
