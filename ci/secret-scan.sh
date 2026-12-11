#!/bin/sh
# The secret scan with gitleaks: the default rules plus the allowlist in .gitleaks.toml, which gitleaks reads from the
# repository root. Findings are redacted in the job log. A merge request scans its own commits, from its diff base to
# HEAD, and deepens the shallow clone only when it does not reach that base. Every other pipeline scans the whole
# history (GIT_DEPTH 0 in the secret-scan job of ci/checks.yml).
set -eu
base="${CI_MERGE_REQUEST_DIFF_BASE_SHA:-}"
if [ -z "$base" ]; then
    exec gitleaks git --redact --no-banner --verbose "$CI_PROJECT_DIR"
fi
if ! git merge-base --is-ancestor "$base" HEAD; then
    git fetch --quiet --unshallow
fi
exec gitleaks git --redact --no-banner --verbose --log-opts="$base..HEAD" "$CI_PROJECT_DIR"
