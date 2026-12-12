%global debug_package %{nil}
%global _build_id_links none

Name:           drift
Version:        %{drift_version}
Release:        1%{?dist}
Summary:        Desktop download manager
License:        0BSD
URL:            https://github.com/hassanraza-ai/drift-download-manager
Requires:       ca-certificates
Requires:       libglvnd-egl
Requires:       libglvnd-glx
Requires:       libxkbcommon
Requires:       libxkbcommon-x11
Requires:       wayland-libs
Requires:       xdg-utils

%description
Drift queues downloads and supports parallel transfers, resumable ranges,
schedules, site mirroring, and browser integration.

%prep

%build

%install
mkdir -p "%{buildroot}"
cp -a "%{drift_payload}/." "%{buildroot}/"
install -Dm644 "%{drift_payload}/usr/share/doc/drift/copyright" "%{buildroot}%{_licensedir}/drift/LICENSE"
rm -- "%{buildroot}/usr/share/doc/drift/copyright"

%files
%license %{_licensedir}/drift/LICENSE
%doc %{_docdir}/drift/third-party-licenses.gz
%{_bindir}/drift
%dir /usr/lib/drift
/usr/lib/drift/native-host
%config /etc/opt/chrome/native-messaging-hosts/io.github.hassanraza_ai.drift.json
%config /etc/chromium/native-messaging-hosts/io.github.hassanraza_ai.drift.json
/usr/lib/mozilla/native-messaging-hosts/io.github.hassanraza_ai.drift.json
%{_datadir}/applications/io.github.hassanraza_ai.Drift.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.github.hassanraza_ai.Drift.svg
