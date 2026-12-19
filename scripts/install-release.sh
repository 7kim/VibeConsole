#!/bin/sh
# Install or upgrade VibeConsole from a GitHub release. Each release attaches this file as install.sh:
#
#   curl -fsSL https://github.com/7kim/VibeConsole/releases/latest/download/install.sh | sh
#   sh install.sh [--version 0.7.1] [--dry-run]     (after downloading and reading it)
#
# Debian and Ubuntu get the .deb (apt), Fedora and its relatives the .rpm (dnf), anything else
# the AppImage in ~/.local/bin. Every download is checked against the release's SHA256SUMS, and
# against its GitHub attestation when the gh CLI is signed in. It asks before sudo or replacing a
# file, refuses to run as root, and never touches your VibeConsole config. Run it again to upgrade.
# --dry-run downloads and checks, then stops before installing anything.
# VIBECONSOLE_DOWNLOAD=<url> fetches the files from that folder instead (a mirror or a test copy).
#
# Everything is inside main, called on the last line: a cut-off download runs nothing.

main() {
    set -eu
    repo=7kim/VibeConsole
    version='' dry=0
    while [ $# -gt 0 ]; do
        case $1 in
            --version) [ $# -ge 2 ] || die "--version needs a number, e.g. 0.7.1"; version=${2#v}; shift ;;
            --version=*) version=${1#--version=}; version=${version#v} ;;
            --dry-run) dry=1 ;;
            -h | --help) sed -n '2,13p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//'; return 0 ;;
            *) die "unknown option $1 (try --help)" ;;
        esac
        shift
    done
    [ "$(id -u)" != 0 ] || die "run this as your own user, not root; it asks before using sudo"
    [ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ] || die "releases are for x86-64 Linux only"
    for t in curl sha256sum; do command -v $t >/dev/null || die "$t is needed"; done

    # The tag: the one asked for, else the one /releases/latest redirects to.
    if [ -n "$version" ]; then
        tag=v$version
    else
        url=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$repo/releases/latest") \
            || die "couldn't reach GitHub"
        tag=${url##*/}
        case $tag in v[0-9]*) ;; *) die "no published release found" ;; esac
    fi
    base=${VIBECONSOLE_DOWNLOAD:-https://github.com/$repo/releases/download/$tag}

    # Which package fits this system.
    ids=
    # shellcheck disable=SC1091
    [ -r /etc/os-release ] && ids=$(. /etc/os-release && echo " ${ID:-} ${ID_LIKE:-} ")
    case $ids in
        *" debian "* | *" ubuntu "*) command -v apt-get >/dev/null && kind=deb || kind=appimage ;;
        *" fedora "* | *" rhel "*) command -v dnf >/dev/null && kind=rpm || kind=appimage ;;
        *) kind=appimage ;;
    esac

    tmp=$(mktemp -d)
    chmod 755 "$tmp" # apt fetches as _apt; the files are public release assets
    trap 'rm -rf "$tmp"' EXIT
    say "VibeConsole $tag, $kind"
    fetch SHA256SUMS
    case $kind in
        deb) pattern='vibeconsole_*_amd64.deb' ;;
        rpm) pattern='vibeconsole-*.x86_64.rpm' ;;
        appimage) pattern='VibeConsole-*-x86_64.AppImage' ;;
    esac
    file=$(awk '{ sub(/^\*/, "", $2); print $2 }' "$tmp/SHA256SUMS" | while read -r f; do
        # shellcheck disable=SC2254 # $pattern is a glob on purpose
        case $f in $pattern) echo "$f" ;; esac
    done | head -1)
    [ -n "$file" ] || die "the $tag release has no $pattern"
    fetch "$file"
    (cd "$tmp" && awk -v f="$file" '$2 == f || $2 == "*" f' SHA256SUMS | sha256sum -c --quiet -) \
        || die "$file doesn't match SHA256SUMS; nothing was installed"
    say "checksum ok"
    if command -v gh >/dev/null && gh auth status >/dev/null 2>&1; then
        gh attestation verify "$tmp/$file" -R "$repo" >/dev/null || die "$file has no valid attestation from $repo; nothing was installed"
        say "attestation ok (built by $repo's release workflow)"
    else
        say "attestation not checked: needs the gh CLI, signed in"
    fi

    if [ "$dry" = 1 ]; then
        say "dry run: would install $file; stopping here"
        return 0
    fi
    # sudo's own prompt uses the terminal; the redirect only keeps apt and dnf off the piped script.
    # shellcheck disable=SC2024
    case $kind in
        deb) ask "Install $file with sudo apt-get?" && sudo apt-get install -y "$tmp/$file" </dev/tty ;;
        rpm) ask "Install $file with sudo dnf?" && sudo dnf install -y "$tmp/$file" </dev/tty ;;
        appimage)
            dest=$HOME/.local/bin/vibeconsole
            if [ -e "$dest" ]; then ask "Replace $dest with $file?"; fi
            mkdir -p "${dest%/*}"
            install -m 755 "$tmp/$file" "$dest.new" && mv -f "$dest.new" "$dest"
            say "installed $dest; if it can't mount, run it with APPIMAGE_EXTRACT_AND_RUN=1"
            case :$PATH: in *:"${dest%/*}":*) ;; *) say "add ${dest%/*} to your PATH" ;; esac
            ;;
    esac
    say "done. Next: vibeconsole doctor, then vibeconsole --paused"
}

say() { printf 'install.sh: %s\n' "$*"; }
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }
fetch() { curl -fsSL --proto '=https,file' -o "$tmp/$1" "$base/$1" || die "couldn't download $base/$1"; }
# Asks on the terminal, since stdin may be the piped script. No terminal or no "y" stops it.
ask() {
    (: </dev/tty) 2>/dev/null || die "no terminal to ask on; download install.sh and run sh install.sh"
    printf 'install.sh: %s [y/N] ' "$1" >/dev/tty
    read -r reply </dev/tty || reply=
    case $reply in y | Y | yes | YES) return 0 ;; *) die "stopped; nothing was installed" ;; esac
}

main "$@"
