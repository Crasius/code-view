#!/bin/sh
# Prints the cargo-nextest filterset of the tests a change needs: the packages that own a changed
# file, the packages whose Rust sources name a changed file (include_bytes! across crates, paths
# read at run time), and every package that depends on one of them through any kind of dependency,
# dev-dependencies included. Its callers: GitHub's pull request plan (ci/github-plan.sh), which
# builds `--workspace` and filters only the run, so dependencies keep the feature set of
# `--workspace` and a warm build cache stays valid (docs/release.md, Tests); and the step `test` of
# scripts/check-rust.sh, which hands the filterset unchanged to ci/run-tests.sh (rule testing,
# Running). GitLab's test job runs every test and does not call it.
# It prints `all()` when a shared input changed (the lockfile, the root manifest, the toolchain,
# cargo, git or CI configuration, cv-testkit, a build script) or the base is unknown, and `none()`
# when only files no test reads changed (docs, agent rules, marketing). Otherwise the filterset is
# `package(=a) | package(=b) ...`, one term per package, so a caller can intersect it with a list of
# packages (ci/github-plan.sh).
# Usage: affected-tests.sh <base commit> [<head commit, default HEAD> | --work-tree]
#        affected-tests.sh --files <list>
# (run in the repository's root). --work-tree: the change is what differs from the base in the work
# tree or the index, with the untracked files git does not ignore, so that uncommitted work counts.
# --files: the change is the paths in <list>, one per line (scripts/check-rust.sh), read like
# --work-tree. With CI set, cargo metadata runs with --locked.
set -eu
base="${1:-}"
head="${2:-HEAD}"
if [ "$base" = --files ]; then
    [ -f "$head" ] || { echo "affected-tests: no list file $head" >&2; exit 2; }
    list="$head"
    head=--work-tree
fi
locked=""
[ -z "${CI:-}" ] || locked=--locked

all() {
    echo "affected-tests: all tests: $1" >&2
    echo "all()"
    exit 0
}

if [ -z "${list:-}" ]; then
    case "$base" in
        '' | 0000000000000000000000000000000000000000) all "no base commit" ;;
    esac
    git cat-file -e "$base^{commit}" 2> /dev/null || all "the base $base is not in the clone"
fi
# Paths as they are (no octal quoting); lists split at line ends only, and no glob expands a path
# that holds *, ? or [.
if [ -n "${list:-}" ]; then
    changed="$(tr -d '\r' < "$list")"
elif [ "$head" = --work-tree ]; then
    changed="$(git -c core.quotePath=false diff --name-only --no-renames "$base" &&
        git -c core.quotePath=false ls-files --others --exclude-standard --full-name -- ':/')"
else
    changed="$(git -c core.quotePath=false diff --name-only --no-renames "$base" "$head")"
fi
[ "$(printf '%s\n' "$changed" | grep -c .)" -le 300 ] || all "more than 300 changed files"

# The Rust sources that name <path>, with or without its leading crates/: read from the head
# commit (each hit as `<head>:<path>`), or with --work-tree from the files on disk.
naming() {
    if [ "$head" = --work-tree ]; then
        git -c core.quotePath=false grep -l -F --untracked -e "$1" -e "${1#crates/}" -- 'crates/*.rs' 'tools/*.rs' || true
    else
        git -c core.quotePath=false grep -l -F -e "$1" -e "${1#crates/}" "$head" -- 'crates/*.rs' 'tools/*.rs' || true
    fi
}
nl='
'
IFS="$nl"
set -f

# cargo metadata of the workspace members, one token per line: a package's name, the path
# dependencies it lists (any kind), its manifest.
root="$(git rev-parse --show-toplevel)"
tokens="$(cargo metadata --no-deps --format-version 1 $locked |
    grep -o '"name":"[^"]*","version"\|"name":"[^"]*","source":null\|"manifest_path":"[^"]*"' |
    sed -e 's/\\\\/\//g')"
# "<dir relative to the root> <package>" per member.
members="$(printf '%s\n' "$tokens" | awk -v root="$root/" '
    /","version"$/ { split($0, a, "\""); name = a[4]; next }
    /^"manifest_path"/ { split($0, a, "\""); dir = a[4]; sub(/\/Cargo\.toml$/, "", dir)
      if (index(dir, root) == 1) dir = substr(dir, length(root) + 1)
      print dir, name }')"
[ -n "$members" ] || all "cargo metadata listed no workspace member"
# "<dependency> <dependant>" per path dependency.
edges="$(printf '%s\n' "$tokens" | awk '
    /","version"$/ { split($0, a, "\""); name = a[4]; next }
    /","source":null$/ { split($0, a, "\""); print a[4], name }')"

# The package that owns <path>: the member with the longest directory that contains it.
owner() {
    printf '%s\n' "$members" | awk -v f="$1" '
        index(f, $1 "/") == 1 && length($1) > best { best = length($1); name = $2 }
        END { if (name != "") print name }'
}

packages=""
for f in $changed; do
    case "$f" in
        Cargo.lock | Cargo.toml | rust-toolchain.toml | .cargo/* | .config/* | .gitattributes | \
            .gitlab-ci.yml | ci/* | .github/workflows/* | scripts/affected-tests.sh | crates/cv-testkit/* | \
            */build.rs)
            all "$f is a shared input"
            ;;
        docs/* | marketing/* | .agents/rules/* | .agents/templates/* | .claude/* | .github/ISSUE_TEMPLATE/* | \
            .github/PULL_REQUEST_TEMPLATE.md | AGENTS.md | CLAUDE.md | README.md | CONTRIBUTING.md | \
            CLA.md | SECURITY.md | LICENSE | .gitignore | .gitleaksignore | .gitleaks.toml | rustfmt.toml | \
            clippy.toml | deny.toml | .agents/* | .codex/* | scripts/check.sh | scripts/check-rust.sh | \
            scripts/flow.sh | scripts/flow.json | scripts/land.sh | scripts/worktree.sh | scripts/stacks/* | \
            scripts/land-pr.sh | scripts/start-background.ps1 | scripts/ship.ps1 | scripts/package-macos.sh | \
            scripts/bundle-macos.sh | browser-extension/README.md)
            # Read by no test; the lint job checks format, lints and repository rules.
            continue
            ;;
    esac
    found="$(owner "$f")"
    for hit in $(naming "$f"); do
        found="$found$nl$(owner "${hit#"$head":}")"
    done
    [ -n "$(printf '%s' "$found" | tr -d '\n')" ] || all "$f belongs to no package and no source names it"
    packages="$packages$nl$found"
done

packages="$(printf '%s\n' "$packages" | sort -u | grep . || true)"
if [ -z "$packages" ]; then
    echo "affected-tests: no test reads the changed files" >&2
    echo "none()"
    exit 0
fi
echo "affected-tests: the tests of $(printf '%s' "$packages" | tr '\n' ' ') and their dependants" >&2
# The packages and everything that depends on them, to the fixed point.
{
    printf '%s\n' "$packages" | sed 's/^/+ /'
    printf '%s\n' "$edges"
} | awk '
    $1 == "+" { hit[$2] = 1; next }
    { dep[NR] = $1; user[NR] = $2 }
    END {
        # `in` tests membership without creating the element, as hit[x] would.
        do {
            grew = 0
            for (i in dep) if ((dep[i] in hit) && !(user[i] in hit)) { hit[user[i]] = 1; grew = 1 }
        } while (grew)
        for (p in hit) print p
    }' | sort | awk '{ printf "%spackage(=%s)", (NR > 1 ? " | " : ""), $1 } END { print "" }'
