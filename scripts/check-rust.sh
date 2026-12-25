#!/bin/sh
# check-rust.sh: the Rust check. Both CIs
# (ci/lint.sh, .github/workflows/pull-request.yml) and contributors call it directly with --all.
#
#   sh scripts/check-rust.sh --all [--steps <step,...>] [--base <rev>]
#   sh scripts/check-rust.sh --files <list> [--dependents] [--steps <step,...>] [--base <rev>]
#   sh scripts/check-rust.sh --list
#
# Steps, in order: fmt repo-lint clippy deps doc shear test-build test; by name only (--steps): advisories licenses.
# Every step runs, also after one failed, and the summary names each failed step. Exit 0 passed or nothing to check,
# 1 a step failed, 2 usage or workspace error.
# --files: a file with one repository-relative path per line, deleted paths included. Scope: the workspace packages
# that own a listed path (the nearest package folder above it, from `cargo metadata`) plus every workspace package
# that reaches one through a normal, dev or build dependency, transitively; --dependents is accepted (the flow scripts
# pass it) and changes nothing. A listed root file (Cargo.toml, Cargo.lock, rust-toolchain.toml,
# clippy.toml, rustfmt.toml, deny.toml, .cargo/, .config/) checks everything. fmt checks the listed .rs files that
# still exist, with the edition of their package. The test build and the test run stay the whole workspace, so the
# dependencies keep the feature set of `--workspace` and a warm build stays valid (docs/release.md, Tests); the tests
# that run are the ones scripts/affected-tests.sh selects for the listed paths.
# --base: repo-lint's allowlist base (default: main when it resolves, else HEAD). With CI set, repo-lint takes its
# base from ci/repo-lint-base.sh, every cargo call adds --locked, and a missing tool fails its step; without CI a
# missing tool prints a SKIPPED line with its install command (`test` fails without cargo-nextest everywhere).
# The tools beyond the toolchain are the versions ci/install-build-deps.sh pins; a step puts the pinned one first on
# PATH. CARGO_BUILD_JOBS limits cargo's jobs; the script passes no -j. CHECK_BUILD_SECONDS=<file> receives the
# seconds the clippy step took (ci/target-stamp.sh). The --all path needs no jq, so a CI image without it works.
# POSIX sh; macOS, Linux and Windows (Git Bash).

set -u
nl='
'
usage() {
  [ -z "${1:-}" ] || printf 'check-rust: %s\n' "$1" >&2
  echo 'usage: sh scripts/check-rust.sh --all | --files <list> [--dependents] [--steps <step,...>] [--base <rev>] | --list' >&2
  exit 2
}

default_steps="fmt repo-lint clippy deps doc shear test-build test"
mode="" list="" base="" steps=""
while [ $# -gt 0 ]; do
  case $1 in
    --all) mode=all ;;
    --list) mode=list ;;
    --files) [ $# -ge 2 ] && [ -n "$2" ] || usage "--files needs a list file"; mode=files; list=$2; shift ;;
    --dependents) ;;
    --steps) [ $# -ge 2 ] || usage "--steps needs a list"; steps=$(printf '%s' "$2" | tr ',' ' '); shift ;;
    --base) [ $# -ge 2 ] || usage "--base needs a revision"; base=$2; shift ;;
    *) usage "unknown argument $1" ;;
  esac
  shift
done
[ -n "$mode" ] || usage
for s in $steps; do
  case " $default_steps advisories licenses " in *" $s "*) ;; *) usage "unknown step $s" ;; esac
done
steps=${steps:-$default_steps}

case ${CHECK_BUILD_SECONDS:-} in
  '' | /* | [A-Za-z]:[/\\]*) ;;
  *) CHECK_BUILD_SECONDS=$PWD/$CHECK_BUILD_SECONDS ;;
esac
if [ -n "$list" ]; then
  [ -f "$list" ] || usage "no list file $list"
  list=$(cd "$(dirname "$list")" && pwd)/$(basename "$list")
fi
root=$(git rev-parse --show-toplevel 2>/dev/null) || usage "not inside a git work tree"
cd "$root" || exit 2
work=tmp/check-rust
mkdir -p "$work" || exit 2
locked=""
[ -z "${CI:-}" ] || locked=--locked

# The tool a step needs beyond the toolchain; empty for none.
step_tool() {
  case $1 in
    deps | advisories) echo cargo-deny ;;
    licenses) echo cargo-about ;;
    shear) echo cargo-shear ;;
    test) echo cargo-nextest ;;
  esac
}

if [ "$mode" = list ]; then
  cat <<EOF
Steps (in order): $default_steps; by name only: advisories licenses
  fmt         cargo fmt --all --check (--files: rustfmt --check --edition <package edition> on the listed .rs files)
  repo-lint   cargo run -q -p repo-lint -- --base <rev> (with CI set: sh ci/repo-lint-base.sh)
  clippy      cargo clippy --keep-going <scope> --all-targets -- -D warnings; the same without --all-targets (the
              shipped variant, the only one that sees cfg(not(any(test, feature = "test-support")))); and, when
              review-app is in scope, --all-targets --features review-app/measurements
  deps        cargo deny check --hide-inclusion-graph bans sources (--files: when a manifest, the lock or deny.toml is listed)
  doc         RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items <scope>, each crate into
              a folder of its own (RUSTDOC=rustdoc_folders, built from tools/repo-lint)
  shear       cargo shear
  test-build  cargo build --keep-going --workspace --tests
  test        sh ci/run-tests.sh <filterset: all() with --all, else sh scripts/affected-tests.sh --files <list>>
  advisories  cargo deny check --hide-inclusion-graph advisories
  licenses    sh ci/notices.sh target/check-notices.txt with the six shipped targets
<scope> is --workspace with --all, else -p for each package in scope. Pinned tools: sh ci/install-build-deps.sh --path <tool>.
EOF
  exit 0
fi

# Packages in scope as "-p <name>" words (or --workspace), the listed .rs files with their edition in $work/fmt.txt.
packages=--workspace
names=""
if [ "$mode" = files ]; then
  command -v jq >/dev/null 2>&1 || { echo "check-rust: --files needs jq (https://jqlang.org/download/)" >&2; exit 2; }
  tr -d '\r' <"$list" | sed '/^$/d' >"$work/files.txt"
  if grep -Eq '^(Cargo\.toml|Cargo\.lock|rust-toolchain\.toml|clippy\.toml|rustfmt\.toml|deny\.toml|\.cargo/.*|\.config/.*)$' "$work/files.txt"; then
    mode=all
    echo "check-rust: a file every package builds with is listed; checking the whole workspace"
  else
    # shellcheck disable=SC2086 # $locked is one flag or empty
    cargo metadata $locked --no-deps --format-version 1 >"$work/metadata.json" || { echo "check-rust: cargo metadata failed" >&2; exit 2; }
    # One jq call: the owning packages of the listed paths, then their dependents to the fixed point. Prints
    # "P<TAB><name>" per package in scope and "F<TAB><edition><TAB><path>" per listed .rs file outside vendor/.
    jq -r --rawfile files "$work/files.txt" '
      def norm: gsub("\\\\"; "/");
      (.workspace_root | norm) as $root
      | [.packages[] | {name, edition, dir: ((.manifest_path | norm | sub("/Cargo\\.toml$"; "")) as $d
          | if $d == $root then "" else ($d | ltrimstr($root + "/")) + "/" end),
          uses: [.dependencies[] | select(.path != null) | .name]}] as $pk
      | [$files | split("\n")[] | select(length > 0)] as $paths
      | [$paths[] as $p | [$pk[] | .dir as $d | select($d == "" or ($p | startswith($d)))] | max_by(.dir | length) // empty
          | {path: $p, name, edition}] as $owned
      | {set: ([$owned[].name] | unique)}
      | until(.done; ([.set[] as $s | $pk[] | select(any(.uses[]; . == $s)) | .name] + .set | unique) as $n
          | {set: $n, done: ($n == .set)}) as $scope
      | ($scope.set[] | "P\t\(.)"),
        ($owned[] | select(.path | endswith(".rs")) | select(.path | test("(^|/)vendor/") | not) | "F\t\(.edition)\t\(.path)")
    ' "$work/metadata.json" >"$work/scope.txt" || { echo "check-rust: reading the workspace from cargo metadata failed" >&2; exit 2; }
    names=$(sed -n 's/^P\t//p' "$work/scope.txt")
    while IFS="$(printf '\t')" read -r kind edition path; do
      [ "$kind" = F ] && [ -f "$path" ] && printf '%s\t%s\n' "$edition" "$path"
    done <"$work/scope.txt" >"$work/fmt.txt"
    packages=$(printf '%s\n' "$names" | sed '/^$/d; s/^/-p /' | tr '\n' ' ')
    echo "check-rust: $(wc -l <"$work/files.txt" | tr -d ' ') listed file(s); packages: $(printf '%s' "$names" | tr '\n' ' ')"
    if [ -z "$names" ]; then
      echo "check-rust: no package owns a listed file; nothing to check"
      exit 0
    fi
  fi
fi
[ "$mode" = all ] && { packages=--workspace; echo "check-rust: the whole workspace"; }

# repo-lint's base: --base, else main when it resolves, else HEAD.
lint_base() {
  if [ -n "$base" ]; then echo "$base"
  elif git rev-parse --verify --quiet 'main^{commit}' >/dev/null; then echo main
  else echo HEAD; fi
}

# The commands of a step, one per line; empty when the step has nothing to check in this scope.
step_commands() {
  case $1 in
    fmt)
      if [ "$mode" = all ]; then echo 'cargo fmt --all --check'
      else
        cut -f1 "$work/fmt.txt" | sort -u | while IFS= read -r ed; do
          echo "awk -F '\\t' '\$1 == \"$ed\" { print \$2 }' $work/fmt.txt | tr '\\n' '\\0' | xargs -0 rustfmt --check --edition $ed"
        done
      fi ;;
    repo-lint)
      if [ -n "${CI:-}" ]; then echo 'sh ci/repo-lint-base.sh'
      else echo "cargo run -q $locked -p repo-lint -- --base $(lint_base)"; fi ;;
    clippy)
      echo "cargo clippy $locked --keep-going $packages --all-targets -- -D warnings"
      echo "cargo clippy $locked --keep-going $packages -- -D warnings"
      case " $packages $nl$names$nl" in
        *" --workspace "* | *"${nl}review-app$nl"*)
          echo "cargo clippy $locked --keep-going $packages --all-targets --features review-app/measurements -- -D warnings" ;;
      esac ;;
    deps)
      if [ "$mode" = all ] || grep -Eq '(^|/)Cargo\.toml$' "$work/files.txt"; then
        echo "cargo deny $locked check --hide-inclusion-graph bans sources"
      fi ;;
    doc)
      echo "cargo build -q $locked -p repo-lint --bin rustdoc_folders"
      echo "RUSTDOC=\"\${CARGO_TARGET_DIR:-\$PWD/target}/debug/rustdoc_folders\" RUSTDOCFLAGS='-D warnings' cargo doc $locked --no-deps --document-private-items $packages" ;;
    shear) echo 'cargo shear' ;;
    test-build) echo "cargo build $locked --keep-going --workspace --tests" ;;
    test)
      if [ "$mode" = all ]; then filter='all()'
      else filter=$(sh scripts/affected-tests.sh --files "$work/files.txt") || return 1; fi
      [ "$filter" = 'none()' ] || echo "sh ci/run-tests.sh '$filter'" ;;
    advisories) echo "cargo deny $locked check --hide-inclusion-graph advisories" ;;
    licenses) echo 'sh ci/notices.sh target/check-notices.txt --target x86_64-pc-windows-msvc --target aarch64-pc-windows-msvc --target x86_64-unknown-linux-gnu --target aarch64-unknown-linux-gnu --target aarch64-apple-darwin --target x86_64-apple-darwin' ;;
  esac
}

# cargo puts ${CARGO_HOME:-~/.cargo}/bin first when PATH lacks it; listed last, another version there cannot shadow
# the pinned one.
cargo_bin=${CARGO_HOME:-$HOME/.cargo}/bin
command -v cygpath >/dev/null 2>&1 && cargo_bin=$(cygpath -u "$cargo_bin")
case :$PATH: in *:"$cargo_bin":*) ;; *) PATH=$PATH:$cargo_bin ;; esac
base_path=$PATH

failed="" results="" build_seconds="" began_all=$(date +%s)
for step in $steps; do
  printf '\n== check-rust: %s\n' "$step"
  PATH=$base_path
  tool=$(step_tool "$step")
  if [ -n "$tool" ]; then
    if found=$(sh ci/install-build-deps.sh --path "$tool"); then
      PATH=${found%/*}:$base_path
    elif [ -n "${CI:-}" ] || [ "$step" = test ]; then
      echo "check-rust: $found; install it with sh ci/install-build-deps.sh $tool" >&2
      failed="$failed $step"; results="$results$step: failed, $tool missing$nl"; continue
    else
      echo "SKIPPED $step: $found; install it with sh ci/install-build-deps.sh $tool"
      results="$results$step: skipped, $tool missing$nl"; continue
    fi
  fi
  cmds=$(step_commands "$step") || { failed="$failed $step"; results="$results$step: failed$nl"; continue; }
  if [ -z "$cmds" ]; then
    echo "nothing to check in this scope"
    results="$results$step: nothing to check$nl"; continue
  fi
  started=$(date +%s) status=passed
  set -f
  old_ifs=$IFS IFS=$nl
  for cmd in $cmds; do
    IFS=$old_ifs
    printf '$ %s\n' "$cmd"
    eval "$cmd" </dev/null || { status=failed; break; }
  done
  IFS=$old_ifs
  set +f
  took=$(($(date +%s) - started))
  [ "$step" != clippy ] || build_seconds=$took
  [ "$status" = passed ] || failed="$failed $step"
  results="$results$step: $status in $took s$nl"
done
if [ -n "$build_seconds" ] && [ -n "${CHECK_BUILD_SECONDS:-}" ]; then echo "$build_seconds" >"$CHECK_BUILD_SECONDS"; fi
printf '\n== check-rust: summary\n%s' "$results"
if [ -n "$failed" ]; then
  echo "check-rust: failed:$failed (after $(($(date +%s) - began_all)) s)"
  exit 1
fi
echo "check-rust: all steps passed in $(($(date +%s) - began_all)) s"
