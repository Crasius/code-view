#!/bin/sh
# The script of the lint job of both CIs (ci/checks.yml lint, .github/workflows/pull-request.yml
# lint): the repository hygiene check (.agents/hooks/repo-check.sh) and the static steps of
# scripts/check-rust.sh (`--list` names them), shear among them, the same commands a developer's
# check runs. The job installs cargo-deny and cargo-shear first; LINT_BASE names repo-lint's base
# (ci/repo-lint-base.sh).
# On GitLab, uploading the job's cache took about 35 s (pipelines 4901 to 4906, 2026-11-26); a
# shorter clippy run leaves GitLab's cache as it is (rustdoc runs in every job: target/doc is not
# cached; drop-if-cheap in ci/checks.yml's after_script, ci/target-stamp.sh). GitHub's manual run
# saves the cache every time.
set -eu
sh .agents/hooks/repo-check.sh
seconds="$(mktemp)"
CHECK_BUILD_SECONDS="$seconds" sh scripts/check-rust.sh --all --steps fmt,repo-lint,clippy,deps,doc,shear
sh ci/target-stamp.sh save "$(cat "$seconds")" 35
rm -f "$seconds"
