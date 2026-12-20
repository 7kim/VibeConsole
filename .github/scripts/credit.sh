#!/usr/bin/env bash
# Credit guard: everything here is authored by 7kim alone (AGENTS.md, "Credit"). Fails on an AI
# named as co-author, a "generated with" AI footer or an AI's noreply address in:
#   credit.sh       every commit up to HEAD, and $PR_TITLE and $PR_BODY (the CI workflow)
#   credit.sh FILE  the commit being made, its message in FILE: scripts/git-hooks/commit-msg,
#                   switched on with `git config core.hooksPath scripts/git-hooks`
# The hook matters most: master takes no force push, so a commit there can't be reworded. CI
# reads the whole history, so a commit whose own run was cancelled is still found.
set -euo pipefail

# Commits on master that credit an AI and stay, by full hash: rewording one needs a force push.
# Only 7kim adds one; without it such a commit would fail every later push and release.
known=""

credits() { # the lines that credit an AI; fails when there are none
  grep -aiE -e 'co-authored-by:.*(claude|codex|anthropic|openai|chatgpt|copilot|gemini|cursor|devin|aider)' \
    -e 'generated (with|by) .{0,3}(claude|codex|chatgpt|copilot|gemini|cursor|aider)' \
    -e 'noreply@anthropic\.com'
}
commits() { git log --format='%an <%ae>%n%cn <%ce>%n%B' "$@"; }

if [ $# = 1 ]; then
  # Without git's comment lines and the diff `git commit -v` adds below its scissors line.
  if { git var GIT_AUTHOR_IDENT; git var GIT_COMMITTER_IDENT; sed '/^# -* >8 -*$/,$d; /^#/d' "$1"; } | credits; then
    echo "Commit refused: the lines above credit an AI (AGENTS.md, Credit)." >&2
    exit 1
  fi
  exit 0
fi

total=$(git rev-list --count HEAD) # stops here when git can't read the history
bad=0
if commits HEAD | credits; then
  for c in $(git rev-list HEAD); do
    if [[ $known != *$c* ]] && [ -n "$(commits -1 "$c" | credits)" ]; then
      echo "::error::Commit $(git log -1 --format='%H %s' "$c") credits an AI (AGENTS.md, Credit). Reword it; on master, which takes no force push, 7kim can let it stay under \"known\" in .github/scripts/credit.sh."
      bad=1
    fi
  done
fi
if printf '%s\n%s\n' "${PR_TITLE-}" "${PR_BODY-}" | credits; then
  echo "::error::The pull request's title or body credits an AI (lines above). Edit it: AGENTS.md, Credit."
  bad=1
fi
[ "$bad" = 1 ] || echo "No AI credit in $total commits${known:+, apart from the known ones}."
exit "$bad"
