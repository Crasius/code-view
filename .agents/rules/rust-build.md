---
paths:
  - "**/Cargo.toml"
  - "Cargo.lock"
  - "clippy.toml"
  - "rustfmt.toml"
  - "rust-toolchain.toml"
  - "scripts/**"
  - "ci/**"
---

# Rust build contract

The project owns its workspace, lint, toolchain, check and pipeline files and the versions in them. Keep every
outcome below true when you change one of them.

## Workspace
- One Cargo workspace at the root. Its members are a glob over one packages folder, so a new package is a member
  at once and no package escapes the checks.
- Members inherit version, edition and `rust-version` from the workspace, set `publish = false` and
  `lints.workspace = true`. `rust-version` is the pinned toolchain's version.
- `Cargo.lock` is committed; a pipeline cargo call runs with `--locked`. Why: CI then builds what ran locally.
- Build output stays in the one git-ignored `target/` at the root; never a target dir set elsewhere. Why: a parked
  worktree slot keeps only the seed folders of the stack file, so output elsewhere starts cold in every task.
- `[profile.dev]` sets `debug = "line-tables-only"`, `[profile.dev.package."*"]` `debug = false`. Why: full debug
  info is most of `target/`; backtraces keep file and line, and nobody steps through dependencies.

## Toolchain and format
- `rust-toolchain.toml` pins one exact stable release with `clippy` and `rustfmt` and the minimal profile. It is the
  one place that names the Rust version. Bump it in a change of its own that also fixes the new clippy findings.
  Why: each release adds and moves lints, so an unpinned toolchain breaks `-D warnings`.
- `rustfmt.toml` formats with the workspace edition's style and keeps short calls, struct literals and chains on
  one line up to the full width.

## Lint contract
- Lints live in `[workspace.lints]` of the root manifest and in one root `clippy.toml`. Never a package-local
  `clippy.toml`: clippy reads only the nearest one, so it replaces the root file.
- Every level is `warn`; the check passes `-D warnings`. Never `deny` in a manifest: a new release then breaks the build.
- Clippy's default groups plus `pedantic` as a group below single entries. Allowed, since nothing outside the
  workspace calls these packages: `must_use_candidate`, `missing_errors_doc`, `missing_panics_doc`.
- Single restriction lints, never a whole group: `allow_attributes`, `allow_attributes_without_reason`,
  `dbg_macro`, `print_stdout`, `print_stderr`, `todo`, `unimplemented`, `get_unwrap`, `panic`, `unwrap_used`,
  `unwrap_in_result`, `let_underscore_must_use`, `mem_forget`, `redundant_clone`, `multiple_inherent_impl`,
  `multiple_unsafe_ops_per_block`, `undocumented_unsafe_blocks`; from rustc `unsafe_code`.
- `clippy.toml`: at most 80 lines per function, nesting 6 (impl, body and each closure count, so four levels of
  control flow remain), 7 arguments; tests may unwrap, panic, print, `dbg!` and index; the API-shape lints also
  check `pub` items. `disallowed-methods` bans `std::thread::sleep`, `Command::output` and `Command::status`,
  each with a reason that names the way out.

## The check
- `scripts/stacks/rust.json` gives `scripts/check.sh` the Rust step: its paths, the root files that check
  everything, a scoped and an `--all` command, and `target` as seed path. Its `all` list also holds the check
  script and the stack file itself. Why: a change to the check then runs the whole check, not nothing.
- The seed entry's `trim` runs `cargo sweep --time "$FLOW_IDLE_DAYS"` and `cargo sweep --installed` when `cargo-sweep`
  is on PATH, else deletes `target/*/incremental/*` folders untouched that long. Why: cargo never deletes stale
  artifacts, incremental sessions or an old toolchain's output; land trims right after its check, so the build stays warm.
- Steps: format check, clippy on all targets with `-D warnings`, the test build, the tests. A warning, a format
  difference or a failing test fails. Every step runs after one failed, and the summary names each failed step.
  The script prints the packages it checks. Exit 0 passed or nothing to check, 1 a step failed, 2 usage error.
- Clippy runs with `--keep-going`. The tests compile first with `cargo build --tests --keep-going`, then run with
  `cargo test --no-fail-fast`. `cargo test` rejects `--keep-going` and stops at the first package that does not
  compile, so one round would hide the rest.
- Scoped run: the packages that own a changed file (the nearest package folder above it, read from
  `cargo metadata`) plus every workspace package that reaches one through a normal, dev or build dependency,
  transitively. A changed root manifest, lock, toolchain, clippy or rustfmt file checks everything. Format checks
  the listed `.rs` files that still exist. The list holds deleted paths and never goes onto one command line.
- Format takes the edition of each file's package from `cargo metadata`, which inherits it from the workspace
  manifest; never a second copy in the script. Why: a copy keeps the old edition after a bump, and editions parse
  differently (`gen` is a keyword from 2024).
- The script takes what `ci/scope.sh` prints (`--files <list> --dependents` or `--all`) and the arguments of the
  stack file. With `CI=true` every cargo call adds `--locked`.

## Pipeline (when the project has its own `.gitlab-ci.yml`)
- One job in `ci/`, shaped per rule `ci`, runs the check script with `$(sh ci/scope.sh)`: the same check as the
  local one, never a copy of its steps. Its rules take `!reference [.machinery-changed]`, then `changes:` on the
  Rust inputs.
- The image is the official Rust image pinned by digest; the job installs the pinned toolchain when the image lacks it.
- `CARGO_HOME` lies in the project folder, so the cache reaches it; `CARGO_INCREMENTAL=0`, since a CI build starts clean.
- The cache holds only `registry/index`, `registry/cache` and `git/db` of that Cargo home, keyed by `Cargo.lock`.
  Never `target/`: it changes in every run, so its archive would upload every time.
