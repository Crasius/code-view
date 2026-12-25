# Release builds and CI

The source of truth is the project on a self-managed GitLab instance, the remote `origin`; GitHub carries its public mirror, the remote `github` (rule `git-flow`). The GitLab pipeline (`.gitlab-ci.yml`, `ci/checks.yml`, scripts in `ci/`) checks every merge request, and a push to `main` only confirms that it carries a tested tree (Pipelines). Every input is compiled once (`docs/decisions.md`, D-0004): a release is built only on GitHub. The mirror carries the tag there, and `.github/workflows/release.yml` builds every platform, records a build provenance attestation of the files and publishes a GitHub release (GitHub release workflow). GitLab then downloads GitHub's archives, verifies them against that attestation and publishes them to Creative Downloads, in one release with a depot per platform (Cut a release). GitHub's other workflow, `.github/workflows/pull-request.yml`, checks pull requests, and a maintainer's manual run also writes its build caches and packages the app (`docs/macos.md`). No push and no schedule starts it, so a pull request often builds cold; that pipeline may take longer, the fast one is GitLab's.

This page is the maintainer's runbook. Building on your own machine is on the platform pages: `docs/windows.md`, `docs/macos.md`, `docs/linux.md`.

## Cut a release

1. In a worktree, set `version` in `[workspace.package]` of the root `Cargo.toml`, run `cargo update --workspace` so that `Cargo.lock` follows, write the version's section in `CHANGELOG.md` (Release notes), and merge through GitLab (rule `change-loop`). Its merge request runs `release-notes`, which fails when the version has no section (Pipelines).
2. When that merge commit's pipeline on `main` is green (`main-gate`, Pipelines), tag it and push the tag: `git tag vX.Y.Z <commit>`, `git push origin vX.Y.Z`. No run by hand comes before the tag: the merge request pipeline tested the tree `main` carries (Pipelines). A pushed tag is a public release on two services, GitHub Releases and Creative Downloads.
3. The push mirror carries the tag to GitHub within minutes (Public mirror). The tag starts `.github/workflows/release.yml` (by GitHub's documentation a push with a deploy key starts workflows; check the workflow's page, and see When a release stops if no run appeared). It builds the five platforms, each through `ci/release-job.sh`, attests the archives and every file inside them and publishes the GitHub release with the archives, `SHA256SUMS`, `CodeView-<version>.files.sha256` and the attestation bundle `CodeView-<version>.sigstore.json` (GitHub release workflow).
4. The tag's GitLab pipeline runs one job, `creative-downloads`. It installs the pinned GitHub CLI (`sh ci/install-build-deps.sh gh`) and runs `ci/verify-release.sh`: it checks that the tagged commit is on `main`'s history, waits for the GitHub release, downloads the five archives and verifies each against the attestation (Verify against GitHub, below). It writes `dist/publish/<platform>/` with the one archive to publish and `provenance.json`.
5. The same job writes the notes with `ci/release-notes.sh` (Release notes), and `ci/publish-creative-downloads.sh` publishes the five single-file depots after it checked each file against `provenance.json`. The artifacts `publish.json`, `release-notes.md` and `provenance.json` show what went out; they are kept when the job fails too.

The tag must equal the version in `Cargo.toml`: GitHub's build jobs stop otherwise (`ci/build-release.sh`), before anything is published. Only a protected tag publishes on GitLab; `v*` tags are protected, so only Maintainers can create one.

### Release notes

Both services show the same notes: the version's section of `CHANGELOG.md` without its heading, followed by one line that links to Verify a download (`ci/release-notes.sh`). The changelog is written for the people who use the app. An entry says what they can do now or what works better, in their words and in full sentences, under `### New`, `### Improved` or `### Fixed`. Internal work (tests, CI, refactoring, documentation, the release chain) gets no entry; a release without a change in the app says "This release has no changes in the app." Job `release-notes` of a merge request that changes `Cargo.toml` or `CHANGELOG.md` runs `ci/release-notes.sh` for the workspace version, so a version without its section fails before the tag. Every build job runs it again through `ci/build-release.sh`.

To correct the notes of a published release, change `CHANGELOG.md` on `main`, print the notes with `sh ci/release-notes.sh vX.Y.Z > notes.md` and replace them on both services: `gh release edit vX.Y.Z --repo Crasius/code-view --notes-file notes.md` and `cdl package notes --file notes.md <package>`, with the package ID from `cdl package list <creation>`. Both calls change only the text; the files of a release stay as they are.

### Verify against GitHub

GitLab builds nothing for a release; it verifies GitHub's attestation of every archive it publishes. `ci/verify-release.sh` downloads each platform's archive from the GitHub release, and `gh attestation verify` checks it against the bundle with the repository, the release workflow, the tag, the tagged commit and `--deny-self-hosted-runners`. gh finds a subject by its SHA-256 alone, so the script also requires the subject's signed name to be the platform's archive name. Every platform, macOS included, publishes GitHub's attested bytes, the same bytes as the GitHub release.

### When a release stops

- **The wait times out.** The job asks for the bundle once a minute for `wait_minutes` (ours, at the top of `ci/verify-release.sh`) and then fails with the address of the workflow's page. Look there and at the mirror's last run (Public mirror). When the tag started no run, start it on the tag, `gh workflow run release.yml --ref vX.Y.Z`; a run on a tag is a release run. Retry `creative-downloads` once the GitHub release is published.
- **The GitHub run fails.** Re-run its failed jobs on GitHub. The release job reuses the draft of an earlier attempt and replaces its assets; it stops when a published release exists. Then retry `creative-downloads`.
- **GitHub's archive could not be read.** The download of a platform's asset failed. Retry the job.
- **A check fails**: GitHub's archive is no subject or is attested under another platform's name, or the bundle names another repository, workflow, ref or commit. Retry the job once first: an unreachable Sigstore trust root or a cut-off download fails the same way. When it fails again, nothing overrides it. Find the cause and fix it forward with a new version.
- **`cdl publish` fails.** Retry the job; the checks repeat, which costs little.
- **The files of a published GitHub release are never replaced.** A fix ships as a new version, and `ci/release-guard.sh` refuses a tag that already has a published release. Only the notes may be corrected (Release notes).

## Pipelines

The instance has one shared runner, so a pipeline runs only what verifies something not yet verified, and every input is compiled once (`docs/decisions.md`, D-0004). The merge request pipeline is the one gate; `main` gets the tree it tested, and a tag builds nothing on GitLab.

| Pipeline | Jobs |
|---|---|
| Merge request that changes a cargo input | `lint`, `test` (every test), `measurements` and `secret-scan` side by side, `supply-chain` when the dependency set changed, `release-notes` when `Cargo.toml` or `CHANGELOG.md` changed; `lint` and `test` write the build caches |
| Merge request that changes no cargo input (docs, `.agents/rules`, `AGENTS.md`) | `repo-check` and `secret-scan` |
| Push to `main` | `main-gate` (`ci/main-gate.sh`), which compiles nothing, then `main-checks`, the child pipeline it writes: one job that names the merge request pipeline, or the full checks when no green merge request pipeline tested the push |
| Protected tag `vX.Y.Z` | `creative-downloads` alone: it downloads GitHub's attested archives, verifies them and publishes them (Cut a release) |
| Run by hand (web, API) | The reproducibility audit: the five release builds, each for a manual start; they publish nothing (Cross-forge test) |
| Schedule | `supply-chain` alone; writes no cache |

- **Merge method.** The project merges with "Merge commit with semi-linear history" (`merge_method` `rebase_merge`), squash off by default, and a merge only on a successful pipeline. GitLab then merges only a branch that contains the head of `main`, so the merge commit's tree equals the tree the merge request pipeline tested. Merge the latest `main` into the topic whenever the target advances. This preserves both histories (rule `git-flow`, no squash and no rebase).
- **`main-gate`** compiles nothing; it runs in the zigbuild image for its git, curl and python3. It matches the push when GitLab merged a merge request as this commit, the commit's tree equals the tree of its second parent (the merge request head), and that head's pipeline succeeded, a docs-only one included; the child pipeline then holds one job that names it. A merge whose tree differs fails loudly. A push it cannot match (a direct push, a merge of no merge request, a head pipeline that did not succeed, an API that refused the job token) gets `lint`, `test`, `measurements`, `supply-chain` and `secret-scan` in the child pipeline as the fallback. A dynamic child pipeline, because only a job can ask the API; rules are decided before any job runs.
- `lint` runs `ci/lint.sh`, the same script as GitHub's `lint`: `.agents/hooks/repo-check.sh` and the static steps of `scripts/check-rust.sh --all` (format, repo-lint, the three clippy passes, the dependency bans and sources with cargo-deny, rustdoc with `-D warnings` for broken links in doc comments, unused dependencies with cargo-shear), the steps a developer's check runs; `test` runs the tests (Tests). Each has its own build cache (Build cache). The rustdoc step writes each crate into a folder of its own (`tools/repo-lint/src/bin/rustdoc_folders.rs`): in the shared `target/doc` the crates wait for one lock, 14.7 s for the workspace against 3.9 s on the development machine (2026-12-25), 31 s of a warm runner's 142 s `lint` before (pipeline 6549).
- `repo-check` runs `.agents/hooks/repo-check.sh` in the zigbuild image in a merge request that does not start `lint`, which runs it first otherwise. `release-notes` reads the workspace version from `Cargo.toml` and runs `sh ci/release-notes.sh v<version>` (Release notes).
- `supply-chain` runs `sh scripts/check-rust.sh --all --steps advisories,licenses` and compiles nothing: the RustSec advisories of the locked crates (`deny.toml`), and the licences of the crates that link on each of the six shipped targets (`ci/notices.sh`, the release build's cargo-about call), so a licence outside `ci/about.toml` fails in the merge request that brings it, before a release tag. It runs when `Cargo.lock`, a manifest, `deny.toml`, `ci/about.*`, the scripts it runs or the pipeline files that define it (`ci/checks.yml`, `.gitlab-ci.yml`) changed. Advisories appear without a commit, so a pipeline schedule on `main` (CI/CD, Pipeline schedules; the owner sets it up) runs it alone. cargo-deny, cargo-shear, cargo-about, cargo-nextest and the GitHub CLI `gh` are pinned by version and by the checksum of each host's archive in `ci/install-build-deps.sh`, which installs them on a runner and on a development machine alike, so the local gate runs the versions CI runs (`CONTRIBUTING.md`, Set up).
- `measurements` runs `review-app`'s heap measurements, which compile only with the feature `measurements` (rule `testing`, Running), from `test`'s cache, which it reads and never writes. GitHub does not run it.
- A merge request builds no release archive: the licence check of the shipped targets runs in `supply-chain`, and GitHub's dry run (GitHub release workflow) builds the five platforms when a change to the release build needs it before a tag.
- Every cargo job has a timeout of 1 h (`.rust` in `ci/checks.yml`). The slowest, a cold `test`, took 13 minutes (below).
- The cargo inputs are `.rust-inputs` in `ci/checks.yml`. `.gitlab-ci.yml` and `ci/` are on the list, so a CI change runs the jobs it defines.
- repo-lint's base: only RL002 (the length allowlist only shrinks) reads one. A merge request compares with its diff base; main's fallback child pipeline compares the allowlist with each of its versions on the first-parent line of `main` (`ci/repo-lint-base.sh`). `lint` clones the full history for it.
- A new push to a merge request or to `main` cancels its running pipeline (`auto_cancel`), all jobs but `creative-downloads` are interruptible.
- `creative-downloads` has a timeout of 60 minutes (ours): the wait for GitHub, at most `wait_minutes` (30, ours, in `ci/verify-release.sh`), plus the download, the checks and the upload. While it waits it holds the one runner.
- A run by hand keeps each build's `dist/release/` (the archive and its checksum fragment) as an artifact: GitLab's half of the cross-forge test.

Measured on 2026-11-26 in merge request !7, when a merge request ran only the tests its change selected. Before, one job `check` ran everything in 802 s (pipeline 4896). Since then `lint` and `test` run side by side, so a pipeline takes as long as `test`:

| Run | `lint` | `test` | Pipeline |
|---|---|---|---|
| Cold, no build cache (4905) | 314 s (4900) | 761 s: build 474, tests 145, cache upload 121 | 761 s |
| One crate changed, warm (4906) | 83 s | 382 s: restore 74, build 8, tests 150, upload 137 | 381 s |
| No crate changed, warm (4907) | 41 s | 236 s: restore 76, build 2, tests 145, no upload | 236 s |
| Docs only (4607) | skipped | skipped | 12 s, `secret-scan` alone |
| Every test, a merge request restoring caches without build ids (4909, job 25100) | 282 s, cold: the key now hashes `clippy.toml` | 230 s: restore 55, build 62 (every test executable linked again, Build cache), tests 97, no upload | 230 s; `measurements` 202 s beside it |

A merge request that runs every test and writes the caches is not measured yet; the last row is the nearest measurement.

The floor of `test` is the cache restore and `review-app`'s tests (about 110 s in one process); a change to a crate below `review-app` adds the rebuild of `review-app` (about 65 s cold).

## Platforms

Every platform is built on Linux amd64, on GitHub's hosted runners for a release and on the GitLab instance's only runner for an audit, so everything but Linux x64 is a cross-build. `ci/build-release.sh` builds one platform into `dist/<platform>/`, and `ci/package-release.sh` packs that folder into the archive `dist/release/CodeView-<version>-<label>.zip` with the same bytes for the same files. Each depot holds that one archive: Creative Downloads serves a depot of one file as it was uploaded, but builds an archive of its own for a folder of several, and no attestation could cover that one.

| Depot | Target | Tool (image) | Runs on |
|---|---|---|---|
| `windows:x64` | `x86_64-pc-windows-msvc` | `cargo xwin` (`cargo-xwin`) | Windows 10 or newer |
| `windows:arm64` | `aarch64-pc-windows-msvc` | `cargo xwin` (`cargo-xwin`) | Windows 10 or newer on Arm |
| `linux:x64` | `x86_64-unknown-linux-gnu.2.31` | `cargo zigbuild` (`cargo-zigbuild`) | glibc 2.31 or newer, with the libraries of `docs/linux.md` |
| `linux:arm64` | `aarch64-unknown-linux-gnu.2.31` | `cargo zigbuild` (`cargo-zigbuild`) | glibc 2.31 or newer, with the libraries of `docs/linux.md` |
| `mac` | `universal2-apple-darwin` | `cargo zigbuild` (`cargo-zigbuild`) | macOS 12 or newer, Apple silicon and Intel |

All images are pinned by digest in `ci/checks.yml`. `ci/install-build-deps.sh` unpacks `cargo-about` on top of a build job's image.

Every system needs `git` at run time; the app runs it for its mirrors and diffs.

### Windows
- `+crt-static`: a fresh Windows need not have the Visual C++ redistributable.
- `/IGNORE:4099`: the CRT libraries name debug files that only Microsoft has, and the release profile strips debug info anyway. `lld-link` warns about each one otherwise.
- The icon and the version info come from `crates/review-app/build.rs` through `winresource`, which calls `llvm-rc` on a Linux host. That is why the build dependency has no Windows-only cfg: a build dependency's cfg reads the host.

### Linux
- `.2.31` in the target makes zig link against glibc 2.31, the version of Debian 11 and Ubuntu 20.04, so one binary runs on every newer distribution. The programs need only libc, libm, libdl, libpthread and the loader at link time (seen 2026-11-05); X11, Wayland and GL load at run time (`docs/linux.md`).
- zig's C compiler builds `aws-lc-sys`, the crypto of rustls on Linux. Nothing else in the build needs C or an assembler.

### macOS
- Creative Downloads takes one macOS depot without an architecture, so one universal binary serves both architectures.
- The archive holds `Code View.app`; `scripts/bundle-macos.sh` writes it and is the one place of its `Info.plist` values and of `MACOSX_DEPLOYMENT_TARGET`. `ci/build-release.sh` and `scripts/package-macos.sh` both call it, so the bundle built on a Mac carries the released `Info.plist`; `scripts/package-macos.sh` stays the way to build on a Mac, with a disk image and a full ad-hoc signature of the bundle.
- The minimum system is `MACOSX_DEPLOYMENT_TARGET`, the SDK comes with the image.
- The arm64 slice carries the linker's ad-hoc signature, without which Apple silicon refuses to run a binary. The x86_64 slice is unsigned (seen in the load commands, 2026-11-05). The login Keychain ties saved tokens to a signature, so a new build may ask once per token (`docs/macos.md`).

## Runner

The jobs run on the GitLab instance's shared runner, as pods of the Kubernetes executor. The instance's administrators set it up; its limits, from their runner documentation, shape the jobs (documented):

- Every capability is dropped: a job's root cannot switch users, change owners or write to another user's files. So `ci/install-build-deps.sh` unpacks a tool into `.build-deps` instead of installing it. `docker run --cap-drop=ALL --security-opt no-new-privileges` behaves the same way on a local machine.
- A job has 4 CPUs and 8 GiB of memory.
- A cache archive passes through the helper's `/cache` of 2 GiB, and the runner uploads none above 1 GiB: a larger one stays on the pod and is lost (seen 2026-11-26, pipeline 4900: "Cache archive size (1158212488) is too big (Limit is set to 1073741824)"). The audit's release builds restore the downloads `lint` and `test` cache, and its Windows builds cache xwin's download; `lint` and `test` each cache their `target`, `test` in two archives (Build cache).
- A build container may use 8 GiB of disk and the helper 4 GiB, and the job's folder counts towards them. So jobs build without incremental data and without debug info, and each prints what its folders take at its end.
- Jobs of one pipeline run in pods of their own, side by side (seen 2026-11-26: `lint` and `test` of pipeline 4900 started together).

`lint` and `test` run in the official Rust image, the one `docs/linux.md` names: its git and its DejaVu fonts are all the tests need.

## Build cache

`lint` and `test` share no compiled unit (clippy writes check metadata, the tests need code), so each job kind has a cache of its own `target`, keyed by `Cargo.lock` and `rust-toolchain.toml` (`lint`: `Cargo.lock` and the root's `*.toml`, so that a change to `clippy.toml` starts it cold); the downloads are a third cache both share.

- **Merge requests write.** `lint` and `test` write their caches (`pull-push`) wherever they run, in a merge request and in main's fallback child pipeline; `measurements` only reads `test`'s (`ci/checks.yml`). A push to `main` and a tag compile nothing (Pipelines), so the merge requests keep the caches warm for the next ones. No release build reads them: GitHub builds a release clean. The audit's Windows builds keep their own cache of xwin's download.
- **Bound (ours):** a key holds one archive, replaced in place, so a job kind keeps one archive per lockfile and toolchain in use; the archives of an old lockfile stay until the caches are cleared.
- **Which keys a pipeline gets:** the project separates the caches of protected and unprotected refs, yet a merge request pipeline the owner starts gets the `-protected` keys too (seen 2026-11-26, job 25060 of !7: "Creating cache target-test-…-protected"). GitLab's documentation says why (source: CI/CD caching, since GitLab 18.4.5): "Cache keys receive the `-protected` suffix if the pipeline: Runs for a protected branch or tag. [...] Was started by a user with the Maintainer or Owner role." The role of whoever starts a pipeline decides, not only its ref; the owner's merge requests and main's fallback share the `-protected` set, and a Developer's merge request reads and writes the `non_protected` set.
- Each job writes its cache back only when the build took longer than the upload would (`ci/lint.sh`, `ci/test.sh`): uploading `test`'s two archives takes about 2 minutes, and a job that rebuilt one crate in 8 s would only make the next job's rebuild 8 s shorter. So the cache drifts behind the newest tree until a build costs more than an upload, and then catches up.
- A fresh clone dates every file to the clone's time, so cargo would take every workspace crate for changed. `ci/target-stamp.sh` fixes that by content: `save` records the tree the cache was built from (`git ls-files -s`), `restore` dates every tracked file and folder back to 2001 and touches only the paths whose blob differs. cargo then rebuilds the crates whose inputs changed and what depends on them, whichever commit wrote the cache: content decides, not the commit's age.
- `test`'s cache is two archives (the runner's upload limit), uploaded one after the other. A job cancelled between the two uploads, or two pipelines whose jobs write one key at once, would leave the record and fingerprints of one build beside the test executables of another, and cargo would run old tests as fresh. So `save` writes one build id into both archives, and `restore` deletes every test executable when the two differ; cargo then links them again and the rest of the cache stays warm. That job writes its cache back however short its build was: kept, the mixed pair would cost every later job the same linking (seen 2026-11-26, pipeline 4912, job 25120: 73 s of linking, below the upload's 130 s, and the cache stayed).
- Registry crates are fresh by version, not by time; a lockfile or toolchain change starts a new key, and that job kind builds cold once. A merge request that changes `Cargo.lock` builds cold, since no pipeline wrote its key yet. Falling back to the cache of the previous lockfile was rejected: GitLab's fallback keys are fixed names, not "the newest key with this prefix", and a `target` kept across dependency sets collects the artifacts of every old version until its archive passes the upload limit and the runner drops it.
- Every job that shares a cache uses the same `CARGO_*` profile settings (`.rust` in `ci/checks.yml`), or the units' hashes differ.
- To start cold, clear the runner caches on the project's CI/CD pipelines page.

## Tests

`test` builds and runs every test of the workspace with cargo-nextest (pinned in `ci/install-build-deps.sh`, profile `ci` in `.config/nextest.toml`) through `ci/run-tests.sh`. The step `test` of `scripts/check-rust.sh` runs the same script on a development machine (profile `default`), there with the tests the change needs, so a local result is the one CI reports: `scripts/affected-tests.sh` maps the changed files to the packages that own them or whose sources name them, and selects those packages and everything that depends on them through any dependency, dev-dependencies included. A change to a shared input (the lockfile, the root manifest, the toolchain, `.cargo/`, `.config/`, `.gitattributes`, the CI files, `cv-testkit`, a build script) selects every test; docs and agent rules select none.

- The build stays `--workspace`: `cargo test -p` resolves features for the selected packages only and rebuilt 124 dependencies for `-p review-app` (seen 2026-11-26, local), which a warm cache would lose. Only the run is filtered.
- Only the local check runs a selection, compared with its base. A merge request runs every test: a push to `main` tests nothing again, so the merge request is the only test of the tree `main` gets, and on a warm cache every test took 232 s, about as long as a selection (pipeline 4908) (seen 2026-11-26).
- nextest runs each test in a process of its own. It is no faster here (`review-app`'s walkthroughs pay their start-up per test), but it filters the run without changing the build. So nextest runs every test binary but `review-app`'s: that one runs as `cargo test` runs it, all its tests in one process with one thread per CPU, when the selection holds any of them (`ci/run-tests.sh`), because under nextest four walkthroughs at once timed out twice in three runs. Each of the two groups runs also when another failed, and the job fails at the end.
- No test bounds its own waits: a wait blocks until the work it needs signals (rule `testing`, enforced by repo-lint's RL017). A hang ends in one place per runner and names the test: nextest's `slow-timeout` stops it after 3 minutes (`.config/nextest.toml`), and `cv-testkit`'s watchdog stops `review-app`'s process after 5 minutes with the wait, the frame and the background work the test was in.

## Secret scan

Job `secret-scan` runs `ci/secret-scan.sh`: gitleaks reads a merge request's own commits and, in main's fallback child pipeline, the full history. `.gitleaksignore` names the findings that are no secrets, each by commit, file, rule and line, so a new finding still fails the job. A finding stays in the history, and a commit that adds the line of a token-shaped test value again, moved within its file or to another, makes a new one; so test tokens stay shorter than a real token.

## Public mirror

The public repository is <https://github.com/Crasius/code-view>. It is written only by the GitLab project's push mirror; nobody pushes or merges there (rule `git-flow`).

- **GitLab side:** Settings, Repository, Mirroring repositories: one push mirror to `ssh://git@github.com/Crasius/code-view.git`, SSH public key authentication, "Mirror only protected branches". So `main` is mirrored and no other branch is, but tags are mirrored too: `v0.1.3` was on `github` at the commit of `origin` minutes after `git push origin v0.1.3`, and nobody had pushed it there (seen 2026-11-27). The option names branches alone ("If `true`, only protected branches are mirrored.", remote mirrors API) and says nothing about tags, while the mirroring page says "Branches, tags, and commits are synced automatically." (source: <https://docs.gitlab.com/api/remote_mirrors/> and <https://docs.gitlab.com/user/project/repository/mirror/>). So treat every tag pushed to `origin` as public. A tag that reaches GitHub starts the release workflow there (GitHub release workflow) (source: a push with a deploy key starts workflows; not yet observed for a tag the mirror pushed). The page shows the last run and its error.
- **GitHub side:** the mirror's public key is a deploy key with write access (Settings, Deploy keys). The ruleset "main comes only from the GitLab mirror" restricts updates, deletions and force pushes of `main`, and "v* tags come only from the GitLab mirror" restricts creating, changing and deleting `v*` tags; only deploy keys bypass them, no account does. The release workflow is not affected: it publishes on a tag that exists and writes none. Merging is limited to merge commits, GitHub Actions need approval for every outside contributor's pull request, and private vulnerability reporting and secret scanning with push protection are on.
- **A mirror run that fails:** read the error on the GitLab page first. A rejected key means the deploy key was removed or lost its write access: read the key again (`GET /projects/:id/remote_mirrors/:mirror_id/public_key`) and add it as a deploy key.
- **The history before the public root** (2026-11-26) is in the private GitLab project `northbyte/code-view/app-archive`, with the release tags up to `v0.1.2`. Pipelines are off there. Nothing from it may reach this project or GitHub (rule `git-flow`, A branch from before the public root).

## GitHub release workflow

`.github/workflows/release.yml` builds, attests and publishes a release on GitHub. A tag `vX.Y.Z` that the mirror pushes starts it (Public mirror says what is observed of that), and that run is the release; a run on `main` by hand is a dry run. Its logic is in `ci/`, and its build is `ci/release-job.sh`, the same entry point as GitLab's audit builds (Cross-forge test).

- `guard` (`ci/release-guard.sh start`): the tag has the form `vX.Y.Z`, the run is in `Crasius/code-view`, the tagged commit is on `main`'s history and no published release exists for the tag.
- `build`, one job per platform (`ci/github-build.sh`): `docker run` of the image `ci/checks.yml` pins for the platform, with the checkout mounted at the path GitLab builds in (`RELEASE_ROOT` in `ci/release-env.sh`), so that the paths embedded in the binaries are the same on both forges. No cache: a release builds clean. Each job prints its wall time and its disk use.
- `attest`: `ci/release-manifest.sh` joins the five checksum fragments into `SHA256SUMS` (the archives), `CodeView-<version>.files.sha256` (the files inside them) and `subjects.sha256` (both), and stops unless they name 5 archives and 12 files. `actions/attest` records one build provenance attestation of these 17 subjects; its bundle becomes `CodeView-<version>.sigstore.json`.
- `release`, on a tag only: `ci/release-guard.sh publish-check` checks the archives against `SHA256SUMS` and against the attestation and checks that the tag has not moved; the notes come from `ci/release-notes.sh` (Release notes); `upload` creates a draft release, or reuses the one draft of an earlier attempt, and uploads the assets; `publish` compares the SHA-256 GitHub reports for each asset with the local file, checks the tag again and publishes the draft. That last call is the only one that cannot be undone.

**Dry run.** `gh workflow run release.yml --ref main` builds and packages the five platforms and keeps the archives and the checksum lists as artifacts of the run (`release-build-<platform>` and `release-manifest`); it creates no release. It runs on `main` only, and `guard` stops a run on any other branch. `-f attest=true` attests the dry run's files too, with the ref `refs/heads/main` in the attestation, and its bundle joins the artifact `release-manifest`. Every attestation of this public repository is a permanent entry in the public transparency log, so attest a dry run only when a test needs the bundle. A dry run's attestation never passes a check that asks for a tag ref. No other pipeline builds the release archives before a tag, so a dry run is the way to build a change to the release build (a dependency, the toolchain, a build or release script) ahead of it.

## Verify a download

Every archive of a release, on GitHub Releases and on Creative Downloads, is a file that GitHub's release workflow built and recorded in its build provenance attestation; the files inside the archives are subjects of the same attestation. The tags of the GitHub repository come from the GitLab project through the push mirror, so the attestation proves which commit GitHub built, not that it is the commit the maintainers meant to release.

The checks need the GitHub CLI and the bundle from the GitHub release; with `--bundle` they need no GitHub sign-in:

```sh
curl -LO https://github.com/Crasius/code-view/releases/download/vX.Y.Z/CodeView-X.Y.Z.sigstore.json
gh attestation verify <file> --repo Crasius/code-view --bundle CodeView-X.Y.Z.sigstore.json \
    --signer-workflow Crasius/code-view/.github/workflows/release.yml \
    --source-ref refs/tags/vX.Y.Z --source-digest <commit>
```

| Check | What it proves |
|---|---|
| `gh attestation verify <file> --repo Crasius/code-view --bundle <bundle>` | The file's SHA-256 is a subject of a build provenance attestation that Sigstore's certificate authority issued to a GitHub Actions run of `Crasius/code-view` (source: GitHub, artifact attestations). Without `--bundle`, gh asks for a sign-in. |
| Add `--signer-workflow`, `--source-ref` and `--source-digest`, as above | The run was the release workflow, on that tag and that commit. The tag's commit is on the release's page on GitHub. |
| Add `--format json` | Prints the repository, commit, ref, workflow and run from the attestation's certificate. Only `signature.certificate` and `verifiedTimestamps` are outside the workflow's control (source: `gh attestation verify --help`). |
| Compare the file's SHA-256 by value with `SHA256SUMS` on the GitHub release | The file is the one the release page lists; nothing about where it was built. |

- gh finds a file's attestation by its SHA-256, so the file's name plays no part (seen with a renamed copy of a `cli/cli` release asset, gh 2.87.3). A download from Creative Downloads has the same bytes as the GitHub asset under another name, so the same command applies to it. `sha256sum -c SHA256SUMS` looks the file up by name and fails on that name; compare the value instead.
- The SHA-256 that the Creative Downloads page shows comes from the same server as the file, so comparing with it shows only that the download arrived complete. The command and `SHA256SUMS` on GitHub are independent of that server.
- An attestation does not prove that the source is benign or reviewed, or that the file is safe. `--signer-workflow` checks the workflow file's path, not its content, and a tag runs the workflow file of the tagged commit. The pinned images, the toolchain and the crates are pinned, not audited. The attestation reaches SLSA v1.0 Build Level 2; Level 3 would need a reusable workflow (source: GitHub, artifact attestations).

## Cross-forge test

The reproducibility audit, never part of a release: GitLab builds a commit a second time and compares its bytes with GitHub's. Both forges build in the same images, at the same path, through the same `ci/release-job.sh`. Whether a platform gets the same bytes on both is measured, not assumed; a release publishes GitHub's attested bytes either way (Verify against GitHub). Run it when a change to the release build may break reproducibility:

1. On a commit of `main` (changes reach it only through a green merge request), run GitLab's pipeline by hand (`glab ci run -b main`) and download the five build jobs' `dist/release/` into one folder.
2. Run the GitHub dry run on the same commit with `gh workflow run release.yml --ref main` and download its artifact `release-manifest` into another folder.
3. Compare the lists: GitHub's `SHA256SUMS` and `CodeView-<version>.files.sha256` against the first and the other lines of GitLab's `<platform>.sha256`. A platform whose lines all agree reproduces; for one that differs, the file lines say which files inside the archive differ.

Measured on 2026-11-30, on one commit of `main`:

- `linux-x64`, `linux-arm64`, `windows-x64` and `windows-arm64`: the archive and every file inside it had the same SHA-256 on both forges, and `ci/verify-release.sh` passed for GitLab's archives against the dry run's bundle, in the job's image and without a sign-in. A wrong commit, a wrong ref and an archive with one more byte each failed.
- `macos`: the program differed, the three other files of the bundle agreed. Two GitLab builds of one commit differ in the same file (the linker's `LC_UUID` of both slices and the signature page that covers it); the input that varies is not identified.
- The GitHub dry run took 10 minutes from its start to the attestation; a clean build took 7 to 9 minutes on a hosted runner and 3 to 4 GiB of its disk.

## Third-party notices

Every archive holds `THIRD-PARTY-NOTICES.txt` next to the program (macOS: in the bundle's `Contents/Resources`), as the licenses of the shipped crates ask. `ci/build-release.sh` writes it with `cargo-about` (`ci/notices.sh`), pinned by version and checksum in `ci/install-build-deps.sh`; the config and the template are `ci/about.toml` and `ci/about.hbs`.

- It lists only what links on that target, and a crate under a license outside `accepted` stops the build. MPL-2.0 asks to say where the source is: each entry names its repository.
- The build appends the license of the Phosphor icon fonts and those of the syntax grammars. `crates/review-grammars/build.rs` bakes bat's grammars into the program through a build dependency, which the crate list leaves out, so `crates/review-grammars/examples/grammar_notices.rs` prints them.
- The C# grammar comes from Sublime Text's packages under MIT; its license text is `crates/review-grammars/grammars/csharp-license.txt`, which the build appends too. The PowerShell grammar beside it is the project's own and falls under `LICENSE`.
- The Rust standard library and Zig's compiler runtime are named by hand in `ci/about.hbs`, since no crate brings them. egui's fonts come through `epaint_default_fonts`.
- The app's own crates stay out of the list: `ci/about.toml` skips workspace crates that are not published (`publish = false`).

## CI variables

All three are protected, so only `main` and protected tags can read them. Set them in the project's CI/CD settings or with `glab variable set`.

| Variable | Holds |
|---|---|
| `CDL_TOKEN` | Creative Downloads token with the scopes `creations:read` and `packages:publish`. Also masked. |
| `CDL_CREATION` | The creation "Code View" |
| `CDL_VARIANT` | Its variant |

No secret reaches GitHub: every read from GitHub, the release assets and the Sigstore trust root that gh fetches, is anonymous.

Creative Downloads' CI template (`northbyte/creative-downloads/cli`, `templates/cdl.gitlab-ci.yml`) installs `cdl` in the job. That project's job token allowlist must name this project, or the install fails.

## Renew the token

The token expires 180 days after it was made, the current one on 2027-05-04; job `creative-downloads` cannot publish after that. After the owner has logged in with `cdl auth login` and `glab auth login` (to the GitLab instance), pipe the new secret straight into the variable, so that it reaches neither a file nor a log. Run it in the main checkout: `glab` takes the instance and the project from the remote `origin` (source: glab reads the repository from its git remotes).

```sh
cdl token create --name "code-view release job" --expires-in 180 \
    --scope creations:read --scope packages:publish \
  | glab variable set CDL_TOKEN --masked --protected
```

## Community

The community "Code View" (`code-view`) on Creative Downloads shows the creation, an about page, a gallery and the posts that introduce the app. Its posts and page live there, not in this repository: `cdl post show <id> --body` prints a post's Markdown, `cdl post update <id> --file <file>` replaces it. Markdown tables stay plain text there, so the posts use lists.

The app links to the public post "Getting started with Code View" for the setup of the Linux secret store (`LINUX_HELP_URL` in `review-store`). Keep that post's title: its address comes from the title.

The owner asked for the screenshots in the posts, which is the one exception to rule `ui`. They come from the Linux release build on a virtual screen in a container, with anonymous connections to public repositories, so no window reaches the desktop, no token is in reach and no private pull request shows. What they show is public data of those projects.

The pages crop the images with `object-fit: cover`, centred, so each image is drawn for its crop (seen 2026-11-05). Check a new image on the live pages before calling it done.

- **Creation header:** the background of the whole download page, scaled to 1920x1080 by the server. A card of 900x456 covers its middle (358x389 on a phone), and a wide window cuts its top and bottom. So it holds no text and no logo.
- **Creation cover:** 260x390 in that card (96x144 on a phone), and a centred square of 40 to 64 px in the community's download lists. So the icon and the name sit inside the middle square of the image.
- **Community cover:** 6:1 on the community page (1072x179), 3.5:1 on a phone (390x111), and 291x160 on the publisher page. So all text and the logo sit in the middle 60 % of the width and the middle half of the height.
- **Community thumbnail:** a circle of 64 to 72 px, with the icon alone.
- **Creation thumbnail:** no public page showed it.

## Limits

- Each release now has checksums and a build provenance attestation (Verify a download), but the builds are still not signed by Apple or Microsoft and not notarized. Windows SmartScreen and macOS Gatekeeper warn on a file that came through a browser.
- An attestation shows where and from which commit a file was built, not that the file is safe. It rests on the GitLab project and the mirror's key, which decide what GitHub builds (Verify a download). Whoever controls them can tag a commit with its own `release.yml`, and the ancestry check and the publish checks live in the repository, where such a commit can remove them: they guard against mistakes and a moved tag, not against that actor.
- A Creative Downloads release now depends on GitHub and on the Sigstore trust root: when either is unreachable, `creative-downloads` fails and is retried later.
- GitLab's `--source-digest` check protects what Creative Downloads publishes, not GitHub Releases: a wrong GitHub release stays public.
- Creative Downloads' page shows the SHA-256 of a single-file download once its server has read the file (seen in the server's code; no release has shown it yet), but nothing about its attestation; the check is the visitor's own command.
- Nobody reviewed the legal side of the public release: the name, the terms of the Microsoft C runtime that `cargo xwin` links statically, the license (`LICENSE`) and the contributor license agreement (`CLA.md`).
- Windows code is compiled in the release builds, not tested; the macOS crates' tests run only in GitHub's pull request workflow.
- Nothing starts the macOS or the Windows arm64 build before it ships; no runner has those systems.
- The site shows the server's package number and the size of the largest build. The tag appears only in the release notes, and `cdl publish` has no option to set that number (seen 2026-11-05 on the YT Music release, `cdl` 0.3.0).
- A release's download page lists every build under the name `CodeView`, with the system on a second line (seen 2026-11-05 on the YT Music release, which names its depots the same way). The cause is on the platform's side, so the depot names stay as they are until the platform labels builds by their system.
- Merge request pipelines write the build caches, and a Maintainer's merge request writes the `-protected` keys (Build cache) (documented). So a branch's content reaches the caches that later merge requests restore, before review. No release build reads them: GitHub builds a release clean. Look at this again before adding a Maintainer to the project.
- The tag's GitHub run is the first release build of the merges since the last release, unless a dry run built them (GitHub release workflow). A merge that breaks a platform's build stops the release after the tag is pushed (seen 2026-11-27, pipeline 4933: both Windows builds stopped on a variable name that a merge had brought in, then caught by a run by hand before the tag).
- GitLab no longer builds a release, so nothing compares GitHub's bytes with a second build unless the audit runs (Cross-forge test).
