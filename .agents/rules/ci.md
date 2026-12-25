---
paths:
  - ".gitlab-ci.yml"
  - "ci/**"
---

# Pipeline: the project's own, and only what the change needs

The repository builds and owns its pipeline. No toolkit template exists for it; nothing is included from another project. Proven speed and reuse patterns: [CI optimization](../guides/ci-optimization.md).

## Goal
- The pipeline runs exactly what the change set needs and nothing else. Split it into small, independent jobs that start in parallel unless one reads another's output, and never split so fine that runner queue wait beats wall-clock savings.
- The change set is measured against the last successful pipeline or deploy of the target branch, not against the previous commit. Why: after a red or cancelled run, the previous commit was never verified or deployed.
- A job runs when its inputs changed: the changed paths, every project that depends on them, and the shared build files it reads. A change to the pipeline or to the check scripts runs everything.
- **Nothing Twice:** never repeat work proven green on identical inputs across MR pushes, rebases or deploys; bind reused artifacts and images to content hashes plus immutable `@sha256:` digests, failing closed.
- **Minimal-scope selection:** run tests at the finest reliable granularity for changed inputs, backed by a periodic full-suite audit that exposes missed failures.
- **Single-pass analysis:** run static analysis once per changed scope without duplicating compiler passes or blocking the test critical path.
- **Lean, daemonless images:** split independently deployable surfaces and stable layers with fast daemonless assembly, skipping build-image rebuilds when toolchain inputs did not change.
- **Runner economics:** balance shards by duration only when speedup beats queue wait, tag by capability (`build`, `docker`, `deploy`), keep artifacts minimal and steer rollouts via runtime CI variables. Mechanisms live in [CI optimization](../guides/ci-optimization.md).
- Make each finding reproducible locally with the same inputs and project tools.
- `main` gets the tree its merge request verified; a push to `main` repeats no check.
- Here a merge request that changes a cargo input runs every test, not a selection. Why: `main` compiles nothing, so the merge request is the only test of that tree (`docs/decisions.md`, D-0004).
- Every job is cancellable by a newer push, except production publish and deploy.

## How to tell it is met
- A docs-only change runs repository checks and the secret scan and skips build-image updates, so required CI passes without an unrelated build.
- A change to a cargo input selects the workspace test job.
- An unchanged artifact is neither rebuilt nor redeployed: its job is absent or reports a content-hash reuse.
- A pipeline finding reproduces locally on the same files.

## Facts no agent could derive
- A job never hides a git error (`2>/dev/null`, `|| true`, `-q` on a call whose result a later step reads). Why: a hidden "dubious ownership" error made change detection report nothing, so every job ran. A runner that checks out as another user needs `safe.directory` for `$CI_PROJECT_DIR`, set per job.
- GitLab runner with object storage: a cache key that already has an archive is never uploaded again. Key each dependency cache by its lock file, so a new lock writes a new cache. Keep downloads separate from the per-job Rust build caches.
- Point each stack's package download cache explicitly inside `$CI_PROJECT_DIR` (here `CARGO_HOME`, `ci/checks.yml`) in the pipeline config. Why: runner defaults can point outside the checkout directory and cache nothing silently.
- GitLab "separate caches for protected branches" gives a merge request of a Maintainer the protected cache key. Here merge requests write the caches on purpose; no release build reads them (`docs/release.md`, Build cache). Restore in locked mode so a request cannot change a protected build.
- A runner that starts an empty Docker daemon per job has no layer cache; a registry cache pays only for layers before the source copy.
