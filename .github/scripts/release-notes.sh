#!/usr/bin/env bash
# Draft release notes for a VibeConsole tag, in the layout of the v0.6.0 release: what it is,
# the install table, then every commit since the previous v* tag (or, with none, since the last
# "Bump version to" commit), grouped by spec ticket.
# Used by .github/workflows/release.yml; runs locally too (it only reads git).
#
# Usage: .github/scripts/release-notes.sh TAG VERSION DEB RPM APPIMAGE TARBALL GLIBC [REPO]
#   TAG       the tag being released, e.g. v0.7.0 (must exist)
#   VERSION   Cargo.toml version, e.g. 0.7.0
#   DEB RPM APPIMAGE TARBALL  the asset file names
#   GLIBC     oldest glibc the AppImage needs, e.g. 2.35
#   REPO      owner/name for links (default: $GITHUB_REPOSITORY, else 7kim/VibeConsole)
set -euo pipefail

[ $# -ge 7 ] || { echo "release-notes (arguments): need TAG VERSION DEB RPM APPIMAGE TARBALL GLIBC [REPO]" >&2; exit 2; }
tag=$1 version=$2 deb=$3 rpm=$4 img=$5 tarball=$6 glibc=$7
repo=${8:-${GITHUB_REPOSITORY:-7kim/VibeConsole}}

git rev-parse -q --verify "refs/tags/$tag" >/dev/null || { echo "release-notes (git): tag $tag not found" >&2; exit 1; }
commit=$(git rev-parse --short "$tag^{commit}")
# The nearest earlier v* tag reachable from this one; with none, the last version bump before
# it (shown by its version); with neither, every commit.
prev=$(git describe --tags --abbrev=0 --match 'v*' "$tag^" 2>/dev/null || true)
since=$prev
if [ -z "$prev" ]; then
    prev=$(git log -1 --format=%h --grep '^Bump version to ' "$tag^" || true)
    [ -n "$prev" ] && since=$(git log -1 --format=%s "$prev" | sed 's/^Bump version to /v/')
fi
range=$tag
[ -n "$prev" ] && range=$prev..$tag
download=https://github.com/$repo/releases/download/$tag

cat <<EOF
VibeConsole $version is available for x86-64 Linux. The packages were built from commit \`$commit\`.

<!-- Draft written by the release workflow. Add two or three highlights here, then publish. -->

### Install

The quickest way picks the package for your system, checks it against \`SHA256SUMS\` and asks before using sudo:

\`\`\`sh
curl -fsSL https://github.com/$repo/releases/latest/download/install.sh | sh
\`\`\`

To read it first, download [install.sh]($download/install.sh) and run \`sh install.sh\`. Or install a file yourself, from your download directory:

| Platform | Download | Install |
| --- | --- | --- |
| Debian and Ubuntu | [$deb]($download/$deb) | \`sudo apt install ./$deb\` |
| Fedora | [$rpm]($download/$rpm) | \`sudo dnf install ./$rpm\` |
| Arch, Omarchy, and other compatible Linux distributions | [$img]($download/$img) | Make executable and run as shown below. |
| Any x86-64 Linux, plain binary | [$tarball]($download/$tarball) | \`tar -xzf $tarball\`, then run \`vibeconsole\` inside. |

After installing the Debian or RPM package, run \`vibeconsole --paused\` to start with controller output paused. Run \`vibeconsole doctor\` to check your setup. If an earlier per-user install takes precedence in your PATH, use \`/usr/bin/vibeconsole\` to launch this package.

\`\`\`sh
chmod +x $img
./$img --paused
\`\`\`

If the AppImage cannot mount, use \`APPIMAGE_EXTRACT_AND_RUN=1 ./$img --paused\`. The AppImage uses the host's ALSA and udev libraries (\`alsa-lib\` and \`systemd-libs\` on Arch), and requires glibc $glibc or newer. Controller and keyboard output need the relevant device permissions. GNOME window integration requires GNOME Shell.

To verify a download, place \`SHA256SUMS\` beside it and run \`sha256sum -c --ignore-missing SHA256SUMS\`. Every file also has a build attestation: \`gh attestation verify FILE -R $repo\`. The SBOM (\`.spdx.json\`) lists the crates inside.

EOF

# Commits, oldest first. "v7.9 ticket 314: Fix X" becomes "Fix X (v7.9 ticket 314)" under its
# spec version; anything else goes under "Other changes".
mapfile -t subjects < <(git log --reverse --no-merges --format=%s "$range")
count=${#subjects[@]}
if [ -n "$prev" ]; then echo "### Changes since $since"; else echo "### Changes"; fi
echo
if [ "$count" = 0 ]; then
    echo "No commits since $since."
else
    declare -A groups=()
    order=()
    other=()
    re='^(v[0-9]+(\.[0-9]+)*) (tickets? [0-9][0-9, and]*): (.+)$'
    for s in "${subjects[@]}"; do
        if [[ $s =~ $re ]]; then
            spec=${BASH_REMATCH[1]} ticket=${BASH_REMATCH[3]} text=${BASH_REMATCH[4]}
            ticket=${ticket%"${ticket##*[0-9]}"}   # drop trailing spaces or commas
            [ -n "${groups[$spec]+x}" ] || order+=("$spec")
            groups[$spec]+="- $text ($spec $ticket)"$'\n'
        else
            other+=("- $s")
        fi
    done
    # A long list folds away, so the install table stays the first thing people see.
    fold=0
    [ "$count" -gt 25 ] && fold=1
    if [ "$fold" = 1 ]; then echo "<details><summary>All $count commits</summary>"; echo; fi
    for spec in "${order[@]}"; do
        echo "#### Spec $spec"
        echo
        printf '%s' "${groups[$spec]}"
        echo
    done
    if [ "${#other[@]}" -gt 0 ]; then
        echo "#### Other changes"
        echo
        printf '%s\n' "${other[@]}"
        echo
    fi
    if [ "$fold" = 1 ]; then echo "</details>"; echo; fi
fi
if [ -n "$prev" ]; then
    echo "[Browse changes since $since](https://github.com/$repo/compare/$prev...$tag)."
fi
