#!/usr/bin/env bash
# Build release binaries and system packages (RPM + DEB) into dist/.
#
#   packaging/package.sh            build both packages
#   packaging/package.sh rpm        only the RPM
#   packaging/package.sh deb        only the DEB
#   packaging/package.sh clean      remove dist/ and staging directories
#
# Install / remove the result with the system package manager:
#   sudo dnf install ./dist/cosmic-oled-guard-<ver>-<rel>.fc44.x86_64.rpm
#   sudo rpm -e cosmic-oled-guard
#   sudo apt install ./dist/cosmic-oled-guard_<debver>_amd64.deb
#   sudo apt remove cosmic-oled-guard

set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$PWD

STAGE="$ROOT/target/pkgroot"
DIST="$ROOT/dist"

if [[ "${1:-}" == "clean" ]]; then
    rm -rf "$DIST" "$STAGE" "$ROOT/target/debroot" "$ROOT/target/rpmbuild"
    echo "cleaned dist/ and staging directories"
    exit 0
fi

WHAT="${1:-all}"
case "$WHAT" in
    all | rpm | deb) ;;
    *)
        echo "usage: $0 [all|rpm|deb|clean]" >&2
        exit 2
        ;;
esac

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [[ -z "$VERSION" ]]; then
    echo "cannot read package version from Cargo.toml" >&2
    exit 1
fi
echo "==> cosmic-oled-guard $VERSION"

# Prerelease versions (e.g. `0.2.3-beta.1`) need different spellings:
#   RPM: the version may not contain '-', so Version=0.2.3, Release=0.1.beta.1
#   DEB: '-' is the Debian revision separator; '~' sorts the prerelease before
#        the final release (0.2.3~beta.1 < 0.2.3)
rpm_version=${VERSION%%-*}
if [[ "$VERSION" == *-* ]]; then
    rpm_release="0.1.${VERSION#*-}"
    deb_version="${VERSION/-/\~}"
else
    rpm_release=1
    deb_version="$VERSION"
fi

echo "==> building release binaries"
cargo build --release

echo "==> staging files"
rm -rf "$STAGE"
install -Dm755 target/release/cosmic-oled-guard "$STAGE/usr/bin/cosmic-oled-guard"
install -Dm755 target/release/cosmic-oled-guard-applet "$STAGE/usr/bin/cosmic-oled-guard-applet"
install -Dm644 resources/cosmic-oled-guard-autostart.desktop \
    "$STAGE/etc/xdg/autostart/cosmic-oled-guard.desktop"
install -Dm644 resources/io.github.cosmic_oled_guard.desktop \
    "$STAGE/usr/share/applications/io.github.cosmic_oled_guard.desktop"
install -Dm644 resources/icons/io.github.cosmic_oled_guard.svg \
    "$STAGE/usr/share/icons/hicolor/scalable/apps/io.github.cosmic_oled_guard.svg"
install -Dm644 resources/icons/io.github.cosmic_oled_guard-symbolic.svg \
    "$STAGE/usr/share/icons/hicolor/scalable/apps/io.github.cosmic_oled_guard-symbolic.svg"
install -Dm644 README.md "$STAGE/usr/share/doc/cosmic-oled-guard/README.md"
install -Dm644 README_RU.md "$STAGE/usr/share/doc/cosmic-oled-guard/README_RU.md"
install -Dm644 LICENSE "$STAGE/usr/share/licenses/cosmic-oled-guard/LICENSE"

mkdir -p "$DIST"

build_rpm() {
    echo "==> building RPM"
    rm -rf "$ROOT/target/rpmbuild"
    rpmbuild -bb packaging/cosmic-oled-guard.spec \
        --define "version $rpm_version" \
        --define "release $rpm_release" \
        --define "pkgroot $STAGE" \
        --define "_topdir $ROOT/target/rpmbuild"
    cp "$ROOT"/target/rpmbuild/RPMS/*/cosmic-oled-guard-"$rpm_version"-*.rpm "$DIST"/
}

build_deb() {
    echo "==> building DEB"
    local debroot="$ROOT/target/debroot"
    local arch maintainer glibc depends size
    arch=$(dpkg --print-architecture)
    local git_name git_email
    git_name=$(git config user.name 2>/dev/null || true)
    git_email=$(git config user.email 2>/dev/null || true)
    maintainer="${DEB_MAINTAINER:-cosmic-oled-guard contributors <noreply@localhost>}"
    if [[ -n "$git_name" && -n "$git_email" ]]; then
        maintainer="${DEB_MAINTAINER:-$git_name <$git_email>}"
    fi

    # Minimal glibc version the binaries actually need (from the GLIBC_* symbols).
    glibc=$( { objdump -T target/release/cosmic-oled-guard target/release/cosmic-oled-guard-applet 2>/dev/null || true; } \
        | grep -o 'GLIBC_[0-9.]*' | sed 's/^GLIBC_//' | sort -uV | tail -1)
    glibc="${glibc:-2.34}"
    depends="libc6 (>= $glibc), libgcc-s1, libxkbcommon0"

    rm -rf "$debroot"
    mkdir -p "$debroot"
    cp -a "$STAGE/." "$debroot/"

    # Debian puts the license in /usr/share/doc/<pkg>/copyright.
    install -Dm644 LICENSE "$debroot/usr/share/doc/cosmic-oled-guard/copyright"
    mkdir -p "$debroot/DEBIAN"
    size=$(du -sk "$debroot/usr" | cut -f1)

    cat > "$debroot/DEBIAN/control" <<EOF
Package: cosmic-oled-guard
Version: $deb_version
Section: graphics
Priority: optional
Architecture: $arch
Depends: $depends
Installed-Size: $size
Maintainer: $maintainer
Description: per-display OLED burn-in screensaver for the COSMIC desktop
 cosmic-oled-guard turns off an idle display on COSMIC by mapping a fullscreen
 overlay on that output only: a black surface (all OLED pixels off), an
 animated procedural pixel-refresh pattern, or a calm, noise-free colour drift.
 It tracks pointer activity per output and keyboard focus per window, and
 dismisses the overlay on any input.
 .
 It starts automatically with the COSMIC session (XDG autostart) and is
 configured from the cosmic-oled-guard-applet panel applet. Settings are stored
 per user in cosmic-config.
EOF

    cat > "$debroot/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF
    cat > "$debroot/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF
    chmod 755 "$debroot/DEBIAN/postinst" "$debroot/DEBIAN/postrm"

    dpkg-deb --build --root-owner-group "$debroot" \
        "$DIST/cosmic-oled-guard_${deb_version}_${arch}.deb"
}

[[ "$WHAT" == "all" || "$WHAT" == "rpm" ]] && build_rpm
[[ "$WHAT" == "all" || "$WHAT" == "deb" ]] && build_deb

echo
echo "==> packages in $DIST:"
ls -lh "$DIST"
