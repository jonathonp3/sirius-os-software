%global debug_package %{nil}

# Replaced by scripts/build-srpm.sh. The source tarball keeps the raw Cargo
# version (which may contain a pre-release hyphen); RPM Version must not.
%global _castor_source_version @CASTOR_VERSION@
%global _castor_rpm_version %(echo %{_castor_source_version} | tr '-' '.')

Name:           sirius-os-software
Version:        %{_castor_rpm_version}
Release:        1%{?dist}
Summary:        Software Management for Sirius OS
License:        MIT
URL:            https://github.com/jonathonp3/sirius-os-software
BuildArch:      x86_64

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  gtk4-devel
BuildRequires:  libadwaita-devel
BuildRequires:  systemd-rpm-macros

Requires:       rpm-ostree
Requires:       flatpak
Requires:       polkit
Requires:       dbus
Requires:       systemd
Requires:       7zip
Requires:       binutils
Requires:       desktop-file-utils

Source0:        sirius-os-software-%{_castor_source_version}.tar.gz
Source1:        sirius-os-software-%{_castor_source_version}-vendor.tar.xz

%description
Castor is the native Software Management application for Sirius OS. It reads
the current rpm-ostree image and package state, lists installed RPM packages
and Flatpaks, manages AppImages directly, and manages system updates and
automatic-upgrade policies through a root D-Bus helper protected by Polkit.
AppImage updates can be checked and applied manually or by the packaged user
timer, with snapshots, rollback, and per-app pause state; system and user
timers update Flatpak applications and runtimes.

The package includes the Castor application, the castor-helper service, the
branded Polkit action, D-Bus system policy and activation files, the
systemd unit, desktop entry, icons, AppStream metadata, and the automatic
AppImage and Flatpak update helpers, services, timers, and login start entries.

%prep
%setup -q -n sirius-os-software-%{_castor_source_version}
tar -xJf %{SOURCE1}
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF

%build
export CARGO_NET_OFFLINE=true
cargo build --release --locked --offline

%install
install -Dpm0755 target/release/castor %{buildroot}%{_bindir}/castor
install -Dpm0755 target/release/castor-helper %{buildroot}%{_libexecdir}/castor-helper
install -Dpm0755 packaging/castor-appimage-update \
  %{buildroot}%{_libexecdir}/castor-appimage-update
install -Dpm0755 packaging/castor-flatpak-update \
  %{buildroot}%{_libexecdir}/castor-flatpak-update

install -Dpm0644 packaging/org.siriusos.Castor.desktop \
  %{buildroot}%{_datadir}/applications/org.siriusos.Castor.desktop
install -Dpm0644 packaging/org.siriusos.Castor.svg \
  %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/org.siriusos.Castor.svg
install -Dpm0644 packaging/org.siriusos.Castor.png \
  %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/org.siriusos.Castor.png
install -Dpm0644 packaging/org.siriusos.Castor.metainfo.xml \
  %{buildroot}%{_datadir}/metainfo/org.siriusos.Castor.metainfo.xml
install -Dpm0644 packaging/org.siriusos.Castor.policy \
  %{buildroot}%{_datadir}/polkit-1/actions/org.siriusos.Castor.policy
install -Dpm0644 packaging/org.siriusos.Castor.Helper.conf \
  %{buildroot}%{_datadir}/dbus-1/system.d/org.siriusos.Castor.Helper.conf
install -Dpm0644 packaging/org.siriusos.Castor.Helper.service \
  %{buildroot}%{_datadir}/dbus-1/system-services/org.siriusos.Castor.Helper.service
install -Dpm0644 packaging/castor-helper.service \
  %{buildroot}%{_unitdir}/castor-helper.service
install -Dpm0644 packaging/castor-appimage-update.service \
  %{buildroot}/usr/lib/systemd/user/castor-appimage-update.service
install -Dpm0644 packaging/castor-appimage-update.timer \
  %{buildroot}/usr/lib/systemd/user/castor-appimage-update.timer
install -Dpm0644 packaging/castor-appimage-update.desktop \
  %{buildroot}/etc/xdg/autostart/castor-appimage-update.desktop
install -Dpm0644 packaging/castor-flatpak-update.service \
  %{buildroot}%{_unitdir}/castor-flatpak-update.service
install -Dpm0644 packaging/castor-flatpak-update.timer \
  %{buildroot}%{_unitdir}/castor-flatpak-update.timer
install -Dpm0644 packaging/90-castor.preset \
  %{buildroot}/usr/lib/systemd/system-preset/90-castor.preset
install -Dpm0644 packaging/castor-flatpak-update-user.service \
  %{buildroot}/usr/lib/systemd/user/castor-flatpak-update-user.service
install -Dpm0644 packaging/castor-flatpak-update-user.timer \
  %{buildroot}/usr/lib/systemd/user/castor-flatpak-update-user.timer
install -Dpm0644 packaging/castor-flatpak-update-user.desktop \
  %{buildroot}/etc/xdg/autostart/castor-flatpak-update-user.desktop

%post
%systemd_post castor-helper.service castor-flatpak-update.service castor-flatpak-update.timer
update-desktop-database -q %{_datadir}/applications 2>/dev/null || :
gtk-update-icon-cache -q %{_datadir}/icons/hicolor 2>/dev/null || :
appstreamcli refresh-cache --force 2>/dev/null || :

%preun
%systemd_preun castor-helper.service castor-flatpak-update.service castor-flatpak-update.timer

%postun
%systemd_postun castor-helper.service castor-flatpak-update.service castor-flatpak-update.timer
update-desktop-database -q %{_datadir}/applications 2>/dev/null || :
gtk-update-icon-cache -q %{_datadir}/icons/hicolor 2>/dev/null || :
appstreamcli refresh-cache --force 2>/dev/null || :

%files
%{_bindir}/castor
%{_libexecdir}/castor-helper
%{_libexecdir}/castor-appimage-update
%{_libexecdir}/castor-flatpak-update
%{_unitdir}/castor-helper.service
/usr/lib/systemd/system/castor-flatpak-update.service
/usr/lib/systemd/system/castor-flatpak-update.timer
/usr/lib/systemd/system-preset/90-castor.preset
/usr/lib/systemd/user/castor-appimage-update.service
/usr/lib/systemd/user/castor-appimage-update.timer
/usr/lib/systemd/user/castor-flatpak-update-user.service
/usr/lib/systemd/user/castor-flatpak-update-user.timer
/etc/xdg/autostart/castor-appimage-update.desktop
/etc/xdg/autostart/castor-flatpak-update-user.desktop
%{_datadir}/applications/org.siriusos.Castor.desktop
%{_datadir}/icons/hicolor/scalable/apps/org.siriusos.Castor.svg
%{_datadir}/icons/hicolor/256x256/apps/org.siriusos.Castor.png
%{_datadir}/metainfo/org.siriusos.Castor.metainfo.xml
%{_datadir}/polkit-1/actions/org.siriusos.Castor.policy
%{_datadir}/dbus-1/system.d/org.siriusos.Castor.Helper.conf
%{_datadir}/dbus-1/system-services/org.siriusos.Castor.Helper.service
%license LICENSE
%doc README.md AGENTS.md

%changelog
* Thu Jan 01 2027 Jonathon P <jonathon@sirius-os> - 0.6.5-1
- Check AppImage update sources automatically at startup and on Refresh/F5.
- Keep manual AppImage checks interactive for error reporting.

* Thu Jan 01 2027 Jonathon P <jonathon@sirius-os> - 0.6.4-1
- Keep AppImage desktop field codes unquoted so GNOME launches with no files
  do not pass an empty argument; repair existing launchers at startup.

* Thu Jan 01 2027 Jonathon P <jonathon@sirius-os> - 0.6.3-1
- Fix AppImage icon extraction for dotted icon names and symlinked .DirIcon
  entries; validate image bytes before installing a launcher icon.

* Thu Jan 01 2027 Jonathon P <jonathon@sirius-os> - 0.6.2-1
- Add Remove Selected AppImages, moving files to Trash and cleaning desktop
  entries, icons, state, and optional snapshots.
- Add drag-and-drop AppImage installation on the Castor window.

* Thu Jan 01 2027 Jonathon P <jonathon@sirius-os> - 0.6.1-1
- Add pinned saved AppImage snapshots, separate from automatic previous-version
  rollback snapshots.
- Add AppImage menu actions and agent CLI commands to save and restore pinned
  snapshots.

* Thu Jan 01 2027 Jonathon P <jonathon@sirius-os> - 0.6.0-1
- Replace Gear Lever with a native AppImage manager, including install,
  desktop integration, update checks, manual and scheduled updates,
  snapshots, rollback, and per-app pause policy.
- Add Flatpak update checks and manual updates, including an authenticated
  system update helper operation.
- Add the headless agent CLI with JSON output and AGENTS.md guidance.

* Wed Dec 30 2026 Jonathon P <jonathon@sirius-os> - 0.5.2-1
- Apply bundled Sweet and Space-dark libadwaita overlays automatically and
  track GNOME theme and light/dark scheme changes.

* Wed Dec 30 2026 Jonathon P <jonathon@sirius-os> - 0.5.1-1
- Enable the system Flatpak update timer through the package preset so
  Fedora's default-disable preset policy does not turn it off.

* Wed Dec 30 2026 Jonathon P <jonathon@sirius-os> - 0.5.0-1
- Add automatic daily AppImage updates through Gear Lever's non-interactive
  CLI, using a user systemd timer started at login.
- Add automatic daily Flatpak updates for system and user installations,
  using system and user systemd timers.

* Mon Dec 28 2026 Jonathon P <jonathon@sirius-os> - 0.4.1-1
- Use the active session's logind reboot for Restart & Update, avoiding
  a second administrator authentication prompt.
- Keep staging and automatic-policy changes on the admin-authorized helper.

* Mon Dec 28 2026 Jonathon P <jonathon@sirius-os> - 0.4.0-1
- Add Update in progress and Update ready dialogs for system updates.
- Make Update ready's Restart & Update perform the definitive restart.
- Clarify that staged updates apply on the next start, including after a
  normal shutdown.

* Sun Dec 27 2026 Jonathon P <jonathon@sirius-os> - 0.3.0-1
- Initial COPR package. Builds Castor from source with vendored Cargo
  dependencies for Fedora 44 and 45.
- Includes the update helper, branded Polkit policy, D-Bus activation,
  systemd unit, desktop entry, icons, and AppStream metadata.
