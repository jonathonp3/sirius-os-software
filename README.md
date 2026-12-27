# Castor — Software Management prototype

**Castor** is a GNOME prototype for the future Sirius OS Software Management
app. It is a Rust GTK4/libadwaita application that reads the real host state
from rpm-ostree, RPM, Flatpak, and Gear Lever.

Phase 2 makes the **Updates** page actionable. It can download and stage the
available image update, restart into a staged update, and change the
rpm-ostreed automatic-upgrade policy through a separate privileged helper.
Package, repository, Flatpak, AppImage, and agent actions remain future work.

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
- Staged-update banner with **Restart & Update**
- Automatic-upgrade policy selector: Off, Check only, Download and stage, or
  Download, stage, and reboot
- Automatic-reboot policy requires an explicit destructive-action confirmation
- Current `rpm-ostreed-automatic.timer` state

### Update actions

The GUI never runs as root. A separate non-GTK `castor-helper` binary performs
only these operations:

- `stage-update` — runs `rpm-ostree upgrade` and requires a staged deployment
  to exist afterward
- `reboot` — refuses unless a staged deployment is present, then runs
  `systemctl reboot`
- `set-auto-policy <none|check|stage|apply>` — updates
  `/etc/rpm-ostreed.conf`, reloads rpm-ostreed, and enables or disables
  `rpm-ostreed-automatic.timer`

The helper refuses to run unless it is root. The GUI invokes it through
`pkexec`, which provides the Polkit authentication prompt. A branded Polkit
action/D-Bus helper service is still to be packaged.

### Installed

- Complete RPM inventory from the host
- Search by package name, version, or summary
- Layered-package count and `Layered` badges when local RPM layers exist
- Architecture and summary shown in each row
- Read-only display; no install, remove, or override actions

### Flatpaks

- Installed Flatpak application inventory
- Application ID, version, origin, branch, and system/user installation
- Read-only display; no install or remove actions

### AppImages

- AppImage inventory read through Gear Lever's `--list-installed --json` CLI
- Current version, update source, available update, and running state when
  Gear Lever reports them
- Gear Lever JSON schema version shown in the group description
- Read-only display; Gear Lever remains the AppImage manager

### Image

- Current BlueBuild/rpm-ostree image reference, version, digest, and state
- Booted and previous deployments
- Locally layered packages and base package removals
- Automatic-upgrade policy and timer state

### Shell

- `AdwNavigationSplitView` sidebar and page headers
- Native `AdwHeaderBar`, menu, About window, `AdwPreferencesPage` groups,
  `AdwActionRow` rows, search entry, and list states
- Refresh all data with the header action, main menu, or F5 / Ctrl+R
- Quit with Ctrl+Q
- About window from the main menu

## Scope and limitations

Not implemented in this prototype:

- Installing or removing RPM packages and layered packages
- Searching remote Fedora/RPM Fusion repositories
- Installing or removing Flatpaks
- Installing, removing, or updating AppImages
- Repository management
- Headless agent mode
- AppImage packaging, RPM packaging, helper packaging, and release automation
- A branded Polkit action/D-Bus helper service
- A dedicated Castor application icon

The only write path currently implemented is the update helper described above.
Package, repository, Flatpak, and AppImage state remains read-only.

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
| Stage update | `castor-helper stage-update` via `pkexec` |
| Staged restart | `castor-helper reboot` via `pkexec` |
| Automatic policy | `castor-helper set-auto-policy` via `pkexec` |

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
- `pkexec` and a Polkit authentication agent for update actions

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

## Live verification

The screenshots and live checks were run against the current BlueBuild
rpm-ostree host. At capture time the shell displayed:

- a custom BlueBuild image and two deployments
- an available image update reported by rpm-ostree
- 1,968 installed RPM packages with zero local layers
- 34 installed Flatpak applications
- 19 AppImages registered with Gear Lever (JSON schema 1)

The Update action UI was tested with a fake `pkexec` that recorded helper
arguments without changing the host. That verified the confirmation dialogs,
the Download & Stage busy/refresh flow, automatic-policy selection, and the
automatic-reboot cancellation path. The helper's real root-only path was not
executed against this host.

The test suite covers rpm-ostree deployment JSON, layered package
classification, Flatpak columns, Gear Lever JSON, update-check output,
automatic-update policy parsing, helper policy editing, and staged-deployment
detection: 10 tests total.

## Next steps

1. Package the helper and add a branded Polkit/D-Bus service; exercise staged
   updates and automatic policies on a disposable VM.
2. Add package layering and repository management.
3. Add Flatpak install/remove and update actions.
4. Keep Gear Lever as the AppImage backend and add update automation on top of
   its CLI.
5. Add the headless agent interface and packaging for the BlueBuild image.

## Identity

- App ID: `org.siriusos.Castor`
- Binaries: `castor`, `castor-helper`
- Version: `0.2.0`
- License: MIT
