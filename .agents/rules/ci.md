---
paths:
  - ".gitlab-ci.yml"
  - "ci/**"
---

# Pipeline: the project's own, and only what the change needs

The repository builds and owns its pipeline. No toolkit template exists for it; nothing is included from another project.

## Goal
- The pipeline runs exactly what the change set needs and nothing else. It is split into small, independent jobs that start in parallel unless one reads another's output.
- The change set is measured against the last successful pipeline or deploy of the target branch, not against the previous commit. Why: after a red or cancelled run, the previous commit was never verified or deployed.
- A job runs when its inputs changed: the changed paths, every project that depends on them, and the shared build files it reads. A change to the pipeline or to the check scripts runs everything.
- What the last successful run built or verified is reused (artifacts, images, packages, dependency caches), never rebuilt. A deploy rolls out only the parts whose artifact changed.
- A check job runs the same command as its local step in `scripts/stacks/*.json`, so a finding that only the pipeline reports is a defect of the local check.
- `main` gets the tree its merge request verified; a push to `main` repeats no check.
- Here a merge request that changes a cargo input runs every test, not a selection. Why: `main` compiles nothing, so the merge request is the only test of that tree (`docs/decisions.md`, D-0004).
- Every job is cancellable by a newer push, except production publish and deploy.

## How to tell it is met
- A docs-only change runs one short job and nothing else. Why: `land` merges only on a successful pipeline, so the pipeline must exist and pass.
- A change in one module runs only that module's jobs and those of its dependents; the job list of the pipeline shows it.
- An unchanged artifact is neither rebuilt nor redeployed: its job is absent or reports a reuse.
- A pipeline finding reproduces with the local step of `scripts/stacks/*.json` on the same files.

## Facts no agent could derive
- A job never hides a git error (`2>/dev/null`, `|| true`, `-q` on a call whose result a later step reads). Why: a hidden "dubious ownership" error made change detection report nothing, so every job ran. A runner that checks out as another user needs `safe.directory` for `$CI_PROJECT_DIR`, set per job.
- GitLab runner with object storage: a cache key that already has an archive is never uploaded again. Key each dependency cache by its lock file, so a new lock writes a new cache. Cache downloaded packages only, never build output.
- GitLab "separate caches for protected branches" gives a merge request of a Maintainer the protected cache key. Here merge requests write the caches on purpose; no release build reads them (`docs/release.md`, Build cache).
- A runner that starts an empty Docker daemon per job has no layer cache; a registry cache pays only for layers before the source copy.
