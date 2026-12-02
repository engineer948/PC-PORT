#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Waits for the REQUIRED CI checks of one commit and exits as soon as the
# answer is known (docs/AUTOMATION.md §2). Packaging jobs (flatpak, msi, ...)
# are NOT waited for: they are not required and can hang on network issues.
#
# Usage: scripts/ci-wait.sh [SHA] [MAX_MINUTES]   (default: HEAD, 30)
# Exit:  0 all required checks succeeded
#        1 a required check failed            -> read its log, fix it
#        2 a required check was cancelled      -> re-run failed jobs ONCE:
#          (usually: no runner was assigned)      gh api -X POST repos/engineer948/pc-port/actions/runs/<run_id>/rerun-failed-jobs
#        3 timeout (still pending after MAX_MINUTES)
#        4 no check run appeared within NO_CI_MINUTES (default 5): CI did not start,
#          usually a docs-only commit (paths-ignore) — merge anyway (AUTOMATION §2)
# Every GitHub call has its own time limit, so a stalled connection cannot hang the script.
set -u
REPO="engineer948/pc-port"
SHA="${1:-$(git rev-parse HEAD)}"
MAX="${2:-30}"
NO_CI="${NO_CI_MINUTES:-5}"
# A stalled `gh api` must not block the loop forever (no time limit before 2026-12-02).
if command -v timeout >/dev/null 2>&1; then T=(timeout 60); else T=(); fi
REQUIRED=("lint" "test (ubuntu-latest)" "test (windows-latest)" "test (macos-latest)" "test (fedora)")
for ((i = 1; i <= MAX; i++)); do
  # Latest run of each check name (a re-run creates a new check run).
  STATE=$("${T[@]}" gh api "repos/$REPO/commits/$SHA/check-runs?per_page=100" \
    --jq '[.check_runs[]] | group_by(.name) | map(max_by(.started_at // "")) | .[] | "\(.name)\t\(.status)\t\(.conclusion)\t\(.html_url)"' 2>/dev/null) || STATE=""
  done_ok=0; pending=(); verdict=""
  for name in "${REQUIRED[@]}"; do
    line=$(printf '%s\n' "$STATE" | awk -F'\t' -v n="$name" '$1 == n')
    status=$(printf '%s' "$line" | cut -f2); concl=$(printf '%s' "$line" | cut -f3)
    if [ -z "$line" ] || [ "$status" != "completed" ]; then pending+=("$name"); continue; fi
    case "$concl" in
      success) done_ok=$((done_ok + 1)) ;;
      cancelled|timed_out) verdict=${verdict:-2}; echo "CANCELLED: $name  $(printf '%s' "$line" | cut -f4)" ;;
      *) verdict=1; echo "FAILED: $name ($concl)  $(printf '%s' "$line" | cut -f4)" ;;
    esac
  done
  if [ -n "$verdict" ]; then exit "$verdict"; fi
  if [ -z "$STATE" ] && [ "$i" -ge "$NO_CI" ]; then
    echo "NO CI: no check runs for $SHA after $i min (docs-only commit or CI not triggered)"; exit 4
  fi
  if [ "$done_ok" -eq "${#REQUIRED[@]}" ]; then echo "OK: all ${#REQUIRED[@]} required checks succeeded ($SHA)"; exit 0; fi
  echo "[$i/$MAX min] waiting for: ${pending[*]}"
  sleep 60
done
echo "TIMEOUT after $MAX min; still pending: ${pending[*]}"
exit 3
