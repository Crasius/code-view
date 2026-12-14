# Repo structure

Each folder has one job. Each fact has one home. There is no handover folder: open work lives in `docs/queue.md`, results in the commit bodies.

| Folder | Holds |
|---|---|
| Root | `README.md` for readers and users, `CHANGELOG.md`, the release notes for users (`docs/release.md`, Release notes), `CONTRIBUTING.md` for contributors, `LICENSE` (Functional Source License, Version 1.1, ALv2 Future License, FSL-1.1-ALv2), `CLA.md`, `SECURITY.md` |
| `crates/` | The workspace crates: domain crates, the `cv-*` UI crates in layers, the `review-app` bin (rule `rust`, Workspace) |
| `crates/review-grammars/grammars/` | Our syntax grammars and the license text of the one we took (`docs/release.md`, Third-party notices) |
| `tools/` | `repo-lint`, the repository rules clippy cannot check (`tools/repo-lint/README.md`) |
| `browser-extension/` | The Chrome and Edge extension that opens pull request links in the app; `CodeView.exe` embeds and unpacks it (`docs/browser-extension.md`) |
| `.agents/` | AI agent sources: `rules/`, `skills/`, `hooks/` (guards and checks), `budgets.txt` with `budgets.debt.txt` (size and folder budgets) and `toolkit.lock.yaml` |
| `.claude/` | Claude Code: settings with the shell hook, pointer stubs to `.agents/` rules and skills |
| `.codex/` | Codex: the shell hook |
| `.github/` | The two workflows, `pull-request.yml` (the pull request checks) and `release.yml` (a tag's GitHub release; `docs/release.md`), the pull request template with the CLA statement, the issue forms |
| `.config/` | The nextest profiles (`docs/release.md`, Tests) |
| `ci/` | The scripts of the CI jobs in `.gitlab-ci.yml` and of the GitHub workflows, the release's build, attestation and verification included (`docs/release.md`) |
| `docs/` | Platform notes: `windows.md`, `linux.md`, `macos.md`; the browser extension's design: `browser-extension.md`; `release.md` for CI and releases; `on-your-machine.md`, every connection, process and file of the app; `queue.md` (open work), `decisions.md` (owner rulings) and this map; `media/`, the README's screenshot and clips (animated WebP, because GitHub plays no video files from a repository), taken from the recordings of codeview.northbyte.sh |
| `scripts/` | `worktree.sh`, `check.sh`, `land.sh` with `flow.sh`, `flow.json` and `stacks/` (the change loop, rule `change-loop`); `check-rust.sh` (the Rust check, also the entry of both CIs), `affected-tests.sh` (the tests a change needs), `land-pr.sh` (a GitHub pull request into its worktree), `bundle-macos.sh` and `package-macos.sh` (the macOS app), `start-background.ps1` and `ship.ps1` (rule `rust`, Ship) |
| `marketing/` | Only in the owner's main checkout, not in the repository (excluded through `.git/info/exclude`): marketing material, not part of the build |
| `dist/` | The shipped `CodeView.exe`, git-ignored |
| `tmp/` | Scratch, git-ignored. Nothing durable lives only here |
| `runtime/` | Runtime data, git-ignored |
| `.build/` | Build tool caches, git-ignored |

Every top-level folder and every project folder that a `project` row of `.agents/budgets.txt` names has one line here. The check step `repo` fails for a folder without its line.
