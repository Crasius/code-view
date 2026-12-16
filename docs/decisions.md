# Decisions

Only an owner ruling or a choice the owner may veto gets an entry; at most one per task. Everything else lives in the commit body.

- Heading `## D-0001 <title>`, then the lines Decision, Why and Status.
- A new decision goes at the bottom with the next free id. Never renumber and never reuse an id.
- Decision: one or two sentences. Why: the reason and its evidence.
- Status: open to veto, owner-approved or vetoed.
- A changed decision is rewritten in place under its id. The commit body names the old statement. Why: one entry per topic shows the rule in force; a chain of superseded entries makes the reader resolve it.
- A dropped decision leaves the file in the commit that drops it.

## D-0001 Pushing, landing and releasing need no go
Decision: An agent pushes, lands (`scripts/land.sh`) and cuts a release (`docs/release.md`) without asking; the order stands until the owner revokes it. Writes from the app or a test to the owner's real accounts still need the owner's yes per pull request and action (AGENTS.md, Live hosts).
Why: Owner decisions of 2026-12-01 (stop asking whether to push) and 2026-12-11 (merges and releases are not permission questions); many owner turns before that only said "push", "release" or "tag".
Status: owner-approved

## D-0002 The project keeps its own GitLab pipeline
Decision: `.gitlab-ci.yml` and `ci/checks.yml` stay the project's own: lint runs `ci/lint.sh` over the whole workspace, test runs every test of the workspace (D-0004), and the `secret-scan` job runs `ci/secret-scan.sh`. The toolkit's `ci/scope.sh` and `ci/gitleaks.yml` are not taken (lock `skip`).
Why: the scoped mode of `scripts/check-rust.sh` needs jq, which the digest-pinned Rust image lacks and the runner, which drops every capability, cannot install system-wide (`ci/install-build-deps.sh`); the pipeline also serves the GitHub mirror and the release builds (`docs/release.md`, Pipelines), which the toolkit frame does not cover.
Status: open to veto

## D-0003 Code View is licensed under MIT
Decision: From 2026-12-15 on, the code is licensed under the MIT License (`LICENSE`, `license = "MIT"`); public text names it. Releases up to 0.1.16 keep the FSL-1.1-ALv2 they shipped with. The contributor license agreement (`CLA.md`) stays. The copyright holder is Timon Holzhäuser, and `LICENSE`, `README.md` and `CLA.md` name Northbyte as the sole proprietorship of Timon Holzhäuser.
Why: Owner decision of 2026-12-15: a typical, fully open source license instead of the Functional Source License. All commits so far are the owner's; `CLA.md` section 2.3 would cover outside contributions. Readers twice took Northbyte for a company that does not belong to the owner (owner, same day); the spelling follows the website's imprint.
Status: owner-approved

## D-0004 Every input is compiled once
Decision: A change is compiled by the merge request pipeline, the one gate, and by the builder's own work; a push to `main` compiles nothing, and a release is built once, on GitHub, whose attested archives GitLab verifies and publishes (`docs/release.md`, Pipelines and Cut a release).
Why: the owner's order of 2026-12-17: "no more than two builds per change; reuse what was built from the same input". Before, one change compiled about ten times per platform. Release bytes depend only on the tree, the toolchain and the pinned environment, and the semi-linear merge method gives `main` the tree its merge request tested. Given up: GitLab's second release build, which compared bytes across forges; it stays a manual reproducibility audit (`docs/release.md`, Cross-forge test).

| Compile | Before | After |
|---|---|---|
| Debug and test | local check before land, merge request, push to `main`, run by hand before the tag, tag | merge request, plus the builder's incremental work |
| Release, per platform | merge request (Linux x64), run by hand, tag on GitLab, GitHub, local `dist/` | local `dist/` between releases; GitHub once per release, which `dist/` then downloads |

Status: owner-approved
