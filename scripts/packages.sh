#!/usr/bin/env bash
# Build the x86-64 .deb and .rpm of the committed HEAD into target/packages/, the way the v0.6.0
# GitHub release was built. Usage: scripts/packages.sh [revision] [--no-check]   (revision: 1)
# Only `git archive HEAD` is built, so uncommitted edits never ship. The binary is built in a
# Debian 12 container from vendored crates, so it runs on Debian 12, Ubuntu 24.04 and Fedora.
# After the build, disposable Ubuntu 24.04 and Fedora 44 containers install each package and run
# its --version (no controller, keys or desktop): skipped with --no-check. Publishing is separate.
set -euo pipefail
cd "$(dirname "$0")/.."

revision=1 check=1
for a in "$@"; do
    case "$a" in
        --no-check) check=0 ;;
        -*) echo "packages (arguments): unknown option $a" >&2; exit 2 ;;
        *) revision=$a ;;
    esac
done
# The revision lands in file names and package metadata: keep it a plain number.
[[ $revision =~ ^[0-9]{1,4}$ ]] || { echo "packages (arguments): revision must be a number (got '$revision')" >&2; exit 2; }
command -v podman >/dev/null || { echo "packages (tools): podman is needed for the Debian build" >&2; exit 1; }
command -v rpmbuild >/dev/null || { echo "packages (tools): rpmbuild is needed for the .rpm" >&2; exit 1; }

out=target/packages
work=$PWD/$out
commit=$(git rev-parse --short HEAD)
version=$(sed -nE 's/^version = "([^"]+)"/\1/p' Cargo.toml | head -1)
git diff --quiet HEAD || echo "packages: uncommitted edits are left out; building commit $commit"
rm -rf "$out/src" "$out/vendor" "$out/cargo" "$out/deb" "$out/rpmbuild" "$out"/*.deb "$out"/*.rpm
mkdir -p "$out/src" "$out/cargo"
git archive HEAD | tar -x -C "$out/src"

# Crates vendored on the host, so the container builds offline.
cargo vendor --locked --manifest-path "$out/src/Cargo.toml" "$work/vendor" >/dev/null \
    || { echo "packages (vendor): cargo vendor failed" >&2; exit 1; }
printf '[source.crates-io]\nreplace-with = "vendored-sources"\n\n[source.vendored-sources]\ndirectory = "/work/vendor"\n' \
    > "$out/cargo/config.toml"

echo "packages (build): commit $commit, $version-$revision"
toolchain=$(dirname "$(dirname "$(rustup which rustc)")")
podman run --rm --security-opt label=disable -v "$work:/work" -v "$toolchain:/opt/rust:ro" \
    -e "VIBECONSOLE_BUILD=commit $commit" -w /work/src docker.io/library/debian:bookworm-slim sh -ec '
        apt-get update -qq
        DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
            build-essential pkg-config libasound2-dev libudev-dev >/dev/null
        export PATH=/opt/rust/bin:$PATH CARGO_HOME=/work/cargo CARGO_TARGET_DIR=/work/build
        cargo build --release --locked --offline -p vibeconsole
        strip --strip-debug /work/build/release/vibeconsole' \
    || { echo "packages (build): the Debian container build failed" >&2; exit 1; }
bin=$out/build/release/vibeconsole
glibc=$(readelf --version-info "$bin" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1)
glibc=${glibc#GLIBC_}

# One payload for both packages; the uinput rule, module and scripts are Debian-only (packaging/debian).
p=$out/deb
src=$out/src
install -Dm755 "$bin" "$p/usr/bin/vibeconsole"
install -Dm644 "$src/packaging/appimage/vibeconsole.desktop" "$p/usr/share/applications/vibeconsole.desktop"
install -Dm644 "$src/packaging/appimage/vibeconsole.png" "$p/usr/share/icons/hicolor/256x256/apps/vibeconsole.png"
install -Dm644 "$src/LICENSE" "$p/usr/share/licenses/vibeconsole/LICENSE"
install -Dm644 "$src/LICENSE" "$p/usr/share/doc/vibeconsole/copyright"
install -Dm644 "$src/packaging/debian/70-vibeconsole-uinput.rules" "$p/usr/lib/udev/rules.d/70-vibeconsole-uinput.rules"
install -Dm644 "$src/packaging/debian/vibeconsole-uinput.conf" "$p/usr/lib/modules-load.d/vibeconsole-uinput.conf"
install -Dm755 "$src/packaging/debian/postinst" "$p/DEBIAN/postinst"
install -Dm755 "$src/packaging/debian/postrm" "$p/DEBIAN/postrm"
cat > "$p/DEBIAN/control" <<EOF
Package: vibeconsole
Version: $version-$revision
Architecture: amd64
Section: utils
Priority: optional
Maintainer: VibeConsole contributors <7kim@users.noreply.github.com>
Installed-Size: $(du -sk "$p/usr" | cut -f1)
Depends: libc6 (>= $glibc), libgcc-s1, libasound2t64 (>= 1.2.8) | libasound2 (>= 1.2.8), libudev1, udev, kmod
Recommends: alsa-utils, usbutils, acl, tmux, wl-clipboard
Homepage: https://github.com/7kim/VibeConsole
Description: Controller shortcuts and coding-agent status
 Map Akai and Xbox controls to shortcuts, prompts, and app launchers, and
 see coding-agent status in a Linux terminal.
EOF
deb=vibeconsole_$version-${revision}_amd64.deb
podman run --rm --network none --security-opt label=disable -v "$work:/work" docker.io/library/debian:bookworm-slim \
    dpkg-deb --root-owner-group --build /work/deb "/work/$deb" >/dev/null \
    || { echo "packages (deb): dpkg-deb failed" >&2; exit 1; }

cat > "$out/vibeconsole.spec" <<EOF
Name:           vibeconsole
Version:        $version
Release:        $revision
Summary:        Controller shortcuts and coding-agent status
License:        MIT
URL:            https://github.com/7kim/VibeConsole
BuildArch:      x86_64
Recommends:     alsa-utils, usbutils, acl, tmux, wl-clipboard

%description
Map Akai and Xbox controls to shortcuts, prompts, and app launchers, and
see coding-agent status in a Linux terminal.

%install
install -Dm755 "%{payload}/usr/bin/vibeconsole" "%{buildroot}%{_bindir}/vibeconsole"
install -Dm644 "%{payload}/usr/share/applications/vibeconsole.desktop" "%{buildroot}%{_datadir}/applications/vibeconsole.desktop"
install -Dm644 "%{payload}/usr/share/icons/hicolor/256x256/apps/vibeconsole.png" "%{buildroot}%{_datadir}/icons/hicolor/256x256/apps/vibeconsole.png"
install -Dm644 "%{payload}/usr/share/licenses/vibeconsole/LICENSE" "%{buildroot}%{_licensedir}/vibeconsole/LICENSE"

%files
%{_bindir}/vibeconsole
%{_datadir}/applications/vibeconsole.desktop
%{_datadir}/icons/hicolor/256x256/apps/vibeconsole.png
%license %{_licensedir}/vibeconsole/LICENSE
EOF
rpm=vibeconsole-$version-$revision.x86_64.rpm
rpmbuild -bb --quiet --define "_topdir $work/rpmbuild" --define "payload $work/deb" "$out/vibeconsole.spec" \
    || { echo "packages (rpm): rpmbuild failed" >&2; exit 1; }
install -m644 "$out/rpmbuild/RPMS/x86_64/$rpm" "$out/$rpm"
(cd "$out" && sha256sum "$deb" "$rpm" > SHA256SUMS.part && mv SHA256SUMS.part SHA256SUMS)
echo "packages: $out/$deb, $out/$rpm (need glibc $glibc or later)"

# Install checks.
if [ "$check" = 0 ]; then echo "packages (check): skipped (--no-check)"; exit 0; fi
podman run --rm --security-opt label=disable -v "$work:/release:ro" -e "DEB=$deb" docker.io/library/ubuntu:24.04 bash -ec '
        cd /release && sha256sum -c --ignore-missing SHA256SUMS
        apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "./$DEB" >/dev/null
        vibeconsole --version
        DEBIAN_FRONTEND=noninteractive apt-get remove -y -qq vibeconsole >/dev/null && echo "ubuntu: removed"' \
    || { echo "packages (check): the .deb failed in the Ubuntu 24.04 container (see above)" >&2; exit 1; }
podman run --rm --security-opt label=disable -v "$work:/release:ro" -e "RPM=$rpm" registry.fedoraproject.org/fedora:44 bash -ec '
        cd /release && sha256sum -c --ignore-missing SHA256SUMS
        dnf install -y -q "./$RPM" >/dev/null
        vibeconsole --version
        dnf remove -y -q vibeconsole >/dev/null && echo "fedora: removed"' \
    || { echo "packages (check): the .rpm failed in the Fedora 44 container (see above)" >&2; exit 1; }
echo "packages (check): passed"
