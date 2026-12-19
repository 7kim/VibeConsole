#!/usr/bin/env bash
# Fill packaging/aur/PKGBUILD for a published release, then check it the way an Arch user would
# get it: build, namcap, install, run --version, remove. Runs as root in a throwaway Arch Linux
# container (makepkg itself runs as a throwaway user). Used by .github/workflows/aur.yml.
#
# Usage: packaging/aur/build.sh VERSION OUT    e.g. 0.7.1 /tmp/aur
#   OUT gets the files the AUR repo holds: PKGBUILD, vibeconsole.install, .SRCINFO.
# pkgrel is always 1 (a new release); a PKGBUILD-only fix would bump it by hand.
set -euo pipefail
die() { echo "aur: $*" >&2; exit 1; }

[ $# = 2 ] || die "usage: build.sh VERSION OUT"
version=$1 out=$2
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "VERSION must look like 0.7.1 (got '$version')"
here=$(cd "$(dirname "$0")" && pwd)
tarball=vibeconsole-$version-x86_64-linux.tar.gz

pacman -Syu --noconfirm --needed base-devel namcap >/dev/null
sha=$(curl -fsSL "https://github.com/7kim/VibeConsole/releases/download/v$version/SHA256SUMS" \
    | awk -v f="$tarball" '$2 == f { print $1 }')
[ -n "$sha" ] || die "the v$version release has no $tarball in its SHA256SUMS"

work=$(mktemp -d)
cp "$here/PKGBUILD" "$here/vibeconsole.install" "$work/"
sed -i -e "s/^pkgver=.*/pkgver=$version/" -e "s/^pkgrel=.*/pkgrel=1/" \
    -e "s/^sha256sums=.*/sha256sums=('$sha')/" "$work/PKGBUILD"
id builder >/dev/null 2>&1 || useradd -m builder
chown -R builder "$work"
su builder -c "cd '$work' && makepkg --printsrcinfo >.SRCINFO"
# The PKGBUILD's own depends, so makepkg's check (and the install below) sees them.
mapfile -t deps < <(sed -n 's/^\tdepends = //p' "$work/.SRCINFO")
pacman -S --noconfirm --needed "${deps[@]}" >/dev/null
su builder -c "cd '$work' && makepkg -f --noconfirm"
namcap "$work/PKGBUILD" "$work"/vibeconsole-bin-*.pkg.tar.zst
pacman -U --noconfirm "$work"/vibeconsole-bin-*.pkg.tar.zst
vibeconsole --version | grep -F "vibeconsole $version" || die "the installed vibeconsole isn't $version"
pacman -R --noconfirm vibeconsole-bin >/dev/null

mkdir -p "$out"
cp "$work/PKGBUILD" "$work/vibeconsole.install" "$work/.SRCINFO" "$out/"
echo "aur: vibeconsole-bin $version-1 is ready in $out"
