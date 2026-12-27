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

Source0:        sirius-os-software-%{_castor_source_version}.tar.gz
Source1:        sirius-os-software-%{_castor_source_version}-vendor.tar.xz

%description
Castor is the native Software Management application for Sirius OS. It reads
the current rpm-ostree image and package state, lists installed RPM packages
and Flatpaks, integrates AppImages through Gear Lever, and manages system
updates and automatic-upgrade policies through a root D-Bus helper protected
by Polkit.

The package includes the Castor application, the castor-helper service, the
branded Polkit action, D-Bus system policy and activation files, the
systemd unit, desktop entry, icons, and AppStream metadata.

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

%post
%systemd_post castor-helper.service
update-desktop-database -q %{_datadir}/applications 2>/dev/null || :
gtk-update-icon-cache -q %{_datadir}/icons/hicolor 2>/dev/null || :
appstreamcli refresh-cache --force 2>/dev/null || :

%preun
%systemd_preun castor-helper.service

%postun
%systemd_postun castor-helper.service
update-desktop-database -q %{_datadir}/applications 2>/dev/null || :
gtk-update-icon-cache -q %{_datadir}/icons/hicolor 2>/dev/null || :
appstreamcli refresh-cache --force 2>/dev/null || :

%files
%{_bindir}/castor
%{_libexecdir}/castor-helper
%{_unitdir}/castor-helper.service
%{_datadir}/applications/org.siriusos.Castor.desktop
%{_datadir}/icons/hicolor/scalable/apps/org.siriusos.Castor.svg
%{_datadir}/icons/hicolor/256x256/apps/org.siriusos.Castor.png
%{_datadir}/metainfo/org.siriusos.Castor.metainfo.xml
%{_datadir}/polkit-1/actions/org.siriusos.Castor.policy
%{_datadir}/dbus-1/system.d/org.siriusos.Castor.Helper.conf
%{_datadir}/dbus-1/system-services/org.siriusos.Castor.Helper.service
%license LICENSE
%doc README.md

%changelog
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
