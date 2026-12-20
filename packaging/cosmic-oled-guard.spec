# Binary RPM for cosmic-oled-guard, built by ./package.sh:
#
#   rpmbuild -bb packaging/cosmic-oled-guard.spec \
#       --define "version 0.2.2" \
#       --define "release 1" \
#       --define "pkgroot $PWD/target/pkgroot" \
#       --define "_topdir $PWD/target/rpmbuild"
#
# package.sh derives `version`/`release` from Cargo.toml: a final release stays
# as is (0.2.2 → Version 0.2.2, Release 1), while a Cargo prerelease
# `0.2.3-beta.1` becomes Version 0.2.3 + Release 0.1.beta.1 (RPM versions may
# not contain '-').
#
# Cargo builds the binaries; this spec only packages the staged file tree.

Name:           cosmic-oled-guard
Version:        %{version}
Release:        %{release}%{?dist}
Summary:        Per-display OLED burn-in screensaver for the COSMIC desktop

License:        MIT

%global debug_package %{nil}

%description
cosmic-oled-guard turns off an idle display on COSMIC by mapping a fullscreen
overlay on that output only: a black surface (all OLED pixels off), an
animated procedural pixel-refresh pattern, or a calm, noise-free colour drift.
It tracks pointer activity per output and keyboard focus per window, and
dismisses the overlay on any input.

It starts automatically with the COSMIC session (XDG autostart) and is
configured from the cosmic-oled-guard-applet panel applet. Settings are stored
per user in cosmic-config.

%install
rm -rf %{buildroot}
mkdir -p %{buildroot}
cp -a %{pkgroot}/. %{buildroot}/

%post
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q %{_datadir}/applications || :
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f %{_datadir}/icons/hicolor || :
fi

%postun
if [ $1 -eq 0 ]; then
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q %{_datadir}/applications || :
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t -f %{_datadir}/icons/hicolor || :
    fi
fi

%files
%license %{_datadir}/licenses/cosmic-oled-guard/LICENSE
%doc %{_datadir}/doc/cosmic-oled-guard/README.md
%doc %{_datadir}/doc/cosmic-oled-guard/README_RU.md
%{_bindir}/cosmic-oled-guard
%{_bindir}/cosmic-oled-guard-applet
%config(noreplace) %{_sysconfdir}/xdg/autostart/cosmic-oled-guard.desktop
%{_datadir}/applications/io.github.cosmic_oled_guard.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.github.cosmic_oled_guard.svg
%{_datadir}/icons/hicolor/scalable/apps/io.github.cosmic_oled_guard-symbolic.svg
