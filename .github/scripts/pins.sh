#!/usr/bin/env bash
# Verifies every GitHub Actions workflow pins all actions to full 40-char commit SHAs,
# drops checkout credentials (`persist-credentials: false`), declares top-level `permissions`,
# and grants write permissions only in `release.yml`'s `publish` job.
set -euo pipefail

cd "$(dirname "$0")/../.."
failed=0

for workflow in .github/workflows/*.yml; do
  while IFS= read -r line; do
    echo "$workflow: not pinned to a commit SHA: $line" >&2
    failed=1
  done < <(grep -E '^\s*-?\s*uses:' "$workflow" | grep -Ev 'uses: ([^@ ]+@[0-9a-f]{40} # v[0-9]|\./\.github/actions/[a-z-]+$)' || true)

  checkouts="$(grep -c 'uses: actions/checkout@' "$workflow" || true)"
  dropped="$(grep -c 'persist-credentials: false' "$workflow" || true)"
  if [ "$checkouts" != "$dropped" ]; then
    echo "$workflow: $checkouts checkouts, but only $dropped set persist-credentials: false" >&2
    failed=1
  fi

  if ! grep -Eq '^permissions:' "$workflow"; then
    echo "$workflow: missing top-level permissions block" >&2
    failed=1
  fi

  writes="$(grep -E '^\s+[a-z-]+: write\s*$' "$workflow" || true)"
  if [ "$workflow" = .github/workflows/release.yml ]; then
    under_publish="$(awk '/^  [a-z_-]+:$/ { job = $1 } /^ +[a-z-]+: write *$/ { print job " " $1 " " $2 }' "$workflow" | sort)"
    if [ -n "$writes" ] && [ "$under_publish" != "publish: contents: write" ]; then
      echo "$workflow: only publish may ask for contents: write (got: $under_publish)" >&2
      failed=1
    fi
  elif [ -n "$writes" ]; then
    echo "$workflow: asks for write permission: $writes" >&2
    failed=1
  fi

  if grep -Eq '^\s*permissions:\s*write-all' "$workflow"; then
    echo "$workflow: uses permissions: write-all" >&2
    failed=1
  fi
done

if [ "$failed" -eq 0 ]; then
  echo "pins: all workflow actions are commit-pinned with least-privilege permissions"
fi
exit "$failed"
