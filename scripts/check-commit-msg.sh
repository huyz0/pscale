#!/usr/bin/env bash
# Validates one commit message file.
#
#   check-commit-msg.sh FILE          every rule below; the commit-msg hook
#   check-commit-msg.sh --ci FILE     only the attribution rule; CI runs it on
#                                     each non-merge commit of a pull request
#   check-commit-msg.sh --title FILE  subject and Spec: rules on a PR title
#                                     (line 1) and body; CI, because the squash
#                                     commit is built from them
#
#   - Subject: `type(scope): lowercase description`, at most 72 characters.
#   - feat, fix and perf carry a `Spec:` line naming an existing
#     docs/milestones/M<n>/SPEC.md, or `Spec: none (<reason>)`.
#   - No AI attribution: no Co-Authored-By naming Claude or Anthropic, no
#     Claude-Session trailer, no "Generated with Claude" footer (the owner's
#     rule in every one of his repositories).
#
# Portable: Linux, macOS (bash 3.2) and Windows Git Bash.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
mode=all
case "${1:-}" in --ci) mode=ci; shift ;; --title) mode=title; shift ;; esac
msg_file="$1"
subject="$(head -n1 "$msg_file")"

if [ "$mode" != title ] && grep -qiE '^Co-Authored-By:.*(claude|anthropic)|^Claude-Session:|Generated (with|by) \[?Claude' "$msg_file"; then
  echo "commit-msg: no AI attribution (Co-Authored-By: Claude, Claude-Session, 'Generated with Claude')" >&2
  exit 1
fi

if [ "$mode" = ci ] || printf '%s' "$subject" | grep -qE '^(Merge|Revert) '; then
  exit 0
fi

pattern='^(feat|fix|docs|test|chore|refactor|perf|build|ci)(\([a-z0-9-]+\))?: [a-z0-9].*'
if ! printf '%s' "$subject" | grep -qE "$pattern"; then
  echo "commit-msg: subject must be 'type(scope): lowercase description'" >&2
  echo "  type is one of feat|fix|docs|test|chore|refactor|perf|build|ci" >&2
  echo "  got: $subject" >&2
  exit 1
fi
if [ "${#subject}" -gt 72 ]; then
  echo "commit-msg: subject is ${#subject} characters, over 72" >&2
  exit 1
fi

if printf '%s' "$subject" | grep -qE '^(feat|fix|perf)'; then
  spec="$(grep -E '^Spec: ' "$msg_file" | head -n1 | sed 's/^Spec: //' | tr -d '\r' || true)"
  if [ -z "$spec" ]; then
    echo "commit-msg: feat, fix and perf need 'Spec: docs/milestones/M<n>/SPEC.md' or 'Spec: none (<reason>)'" >&2
    exit 1
  fi
  if ! printf '%s' "$spec" | grep -qE '^none \(.+\)$' && [ ! -f "$spec" ]; then
    echo "commit-msg: Spec: '$spec' is not an existing file or 'none (<reason>)'" >&2
    exit 1
  fi
fi
