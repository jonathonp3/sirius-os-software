# Castor — Software Management prototype

**Castor** is a read-only GNOME prototype for the future Sirius OS Software
Management app. It is a Rust GTK4/libadwaita application that reads the real
host state from rpm-ostree, RPM, Flatpak, and Gear Lever.

The prototype is intentionally read-only. It provides the full navigation and
data shell so the next phase can add upgrades, package layering, repository
management, Flatpak actions, AppImage management, and the headless agent mode
on top of the same backend.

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
- Current automatic-upgrade policy and `rpm-ostreed-automatic.timer` state
- Read-only display; no upgrade, download, reboot, or policy changes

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

- Performing system upgrades, staging updates, or changing automatic-upgrade
  policy
- Installing or removing RPM packages and layered packages
- Searching remote Fedora/RPM Fusion repositories
- Installing or removing Flatpaks
- Installing, removing, or updating AppImages
- Repository management and privileged helper/polkit authorization
- Headless agent mode
- AppImage packaging, RPM packaging, and release automation
- A dedicated Castor application icon

The current app has no write path. Its only side effects are reading host
metadata, running `rpm-ostree upgrade --check` (network access, no deployment),
and spawning the Gear Lever CLI in its read-only list mode.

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

Run from source:

```bash
cargo run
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

The parser tests cover rpm-ostree deployment JSON, layered package
classification, Flatpak columns, Gear Lever JSON, update-check output, and
automatic-update policy parsing.

## Next steps

1. Add privileged, polkit-authorized actions for system upgrades and automatic
   upgrade policy.
2. Add package layering and repository management.
3. Add Flatpak install/remove and update actions.
4. Keep Gear Lever as the AppImage backend and add update automation on top of
   its CLI.
5. Add the headless agent interface and packaging for the BlueBuild image.

## Identity

- App ID: `org.siriusos.Castor`
- Binary: `castor`
- Version: `0.1.0`
- License: MIT
