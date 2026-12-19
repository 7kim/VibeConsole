#!/usr/bin/env bash
# PR conflict radar: test-merge each open pull request with master and with every other open
# pull request (git merge-tree, nothing is checked out or pushed), and print a Markdown table of
# the conflicting files. Used by .github/workflows/prs.yml; runs locally too.
# Usage: .github/scripts/pr-radar.sh [PR-number...]   (default: every open PR, through gh)
set -euo pipefail

prs=("$@")
[ ${#prs[@]} -gt 0 ] || mapfile -t prs < <(gh pr list --state open --limit 100 --json number --jq '.[].number')
if [ ${#prs[@]} = 0 ]; then
    echo "No open pull requests."
    exit 0
fi
git fetch -q origin +refs/heads/master:refs/remotes/origin/master
for n in "${prs[@]}"; do git fetch -q origin "+refs/pull/$n/head:refs/radar/$n"; done

# Conflicting files when $1 and $2 are merged, comma separated; empty when they merge cleanly.
clash() {
    local out
    if out=$(git merge-tree --write-tree --name-only --no-messages "$1" "$2"); then return 0; fi
    tail -n +2 <<<"$out" | sort -u | paste -sd, - | sed 's/,/, /g'
}

conflicts=0
echo "| PR | With master | With other open PRs |"
echo "| --- | --- | --- |"
for n in "${prs[@]}"; do
    m=$(clash origin/master "refs/radar/$n")
    others=()
    for o in "${prs[@]}"; do
        [ "$o" = "$n" ] && continue
        c=$(clash "refs/radar/$n" "refs/radar/$o")
        [ -n "$c" ] && others+=("#$o: $c")
    done
    [ -n "$m" ] || [ ${#others[@]} -gt 0 ] && conflicts=$((conflicts + 1))
    behind=$(git rev-list --count "refs/radar/$n..origin/master")
    with_master=${m:-clean}
    [ "$behind" = 0 ] || with_master="$with_master ($behind behind)"
    if [ ${#others[@]} -gt 0 ]; then
        echo "| #$n | $with_master | $(IFS=';'; echo "${others[*]}") |"
    else
        echo "| #$n | $with_master | clean |"
    fi
done
echo
echo "$conflicts of ${#prs[@]} open pull request(s) conflict."
