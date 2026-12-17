#!/bin/sh
# The tests of a CI run (ci/checks.yml test; .github/workflows/pull-request.yml test and macos):
# builds every test of the workspace and runs them with ci/run-tests.sh, the run the step `test` of
# `sh scripts/check-rust.sh` makes on a development machine too. GitLab runs every test: its merge
# request pipeline is the one gate, and main repeats no check (docs/release.md, Tests). TEST_FILTER
# narrows the run to a nextest filterset; GitHub's pull request workflow sets it. The build stays
# the whole workspace, so a warm cache rebuilds only the changed crates and their dependants
# (ci/target-stamp.sh).
# Uploading test's two cache archives on GitLab took 120 to 137 s
# (seen 2026-11-26, pipelines 4905, 4906): a shorter build leaves the cache as it is.
set -eu
sh ci/run-tests.sh --profile ci --stamp 130 "${TEST_FILTER:-all()}"
