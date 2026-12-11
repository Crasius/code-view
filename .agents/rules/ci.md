---
paths:
  - ".gitlab-ci.yml"
  - "ci/**"
---

# CI jobs: a scoped gate, a trusting main

The merge-request pipeline is the full gate. Each check job runs when its inputs changed, on the changed paths and every project that depends on them. `main` runs only build, publish and deploy jobs.

## Shape

- Check jobs run in stage `check` and wait for no other job. Every job is `interruptible`, so a newer push cancels the running pipeline; production publish and deploy jobs stay `interruptible: false`.
- A check job follows one pattern: first `!reference [.verified-on-main]` (never on a push to `main`); then `!reference [.machinery-changed]` (`.gitlab-ci.yml`, `ci/`, `scripts/`); then, in a merge request, `changes:` on its inputs and lock file; then every other pipeline.
- A stack script takes its scope from `sh ci/scope.sh`: `--files tmp/changed.txt --dependents` in a merge request, `--all` elsewhere. A git error or a changed machinery path widens it to `--all`. Why: no project owns `ci/dotnet.yml`; scoped, its change built nothing and passed.
- A docs-only merge request runs only the secret scan. Why: "Pipelines must succeed" needs one job, and a docs change needs no build.
- A push to `main` runs no check job. Why: the semi-linear merge method merges only a branch that contains `main`'s tip, so `main` gets the verified tree.
- A build or deploy job that does not read a check job's output sets `needs:` to its own inputs only. Why: a review deploy that waits for every test doubles the time to the first live check.
- A job that publishes or deploys to production lists every check job in `needs:` with `optional: true`. On a tag the checks run in the same pipeline and gate it; on `main` they ran in the merge request.
- Run each check once per pipeline: a pack or deploy job never repeats a check job's tests.

## Local parity

- Every check job has a local step in `scripts/stacks/*.json` that runs the same command on the changed files.
- A finding class that only CI reports is a defect of the local check. Fix the local step in the same session. Why: each red pipeline round costs 10 to 20 min.

## Change detection

- A job that builds an image or a package runs only when its inputs changed. List its inputs in `rules: changes:`: its project's folder, the folders of every project it references, directly or transitively, and the shared build files (`Directory.*.props`, `Directory.*.targets`, `global.json`, lock files, its Dockerfile).
- Never list a whole source root as the input of one image. Why: every change then rebuilds every image and restarts unchanged services in the deploy.
- A changed project reference updates the `changes:` list of every image that reaches it, in the same change.
- A detection against the image list of the newest green `main` pipeline sees the old list until that pipeline ends; a request pushed meanwhile also builds the merged change's images. Push after it, or rerun the request's pipeline.

## Caches

- Key each dependency cache by its lock file (`cache:key:files`), prefixed with the block name. Every job that restores it writes it: `policy: pull-push`, `when: always`, so the first job of a new key fills it, red or green.
- Observed on gitlab.elyse.cc (runner 19.5, object storage): a key that has an archive is never written again ("Primary cache already exists remotely, skipping upload"). Why: the runner re-archives only when a cached file is newer than the archive, and package tools keep old file times. Only a new key refreshes it: a lock change or "Clear runner caches".
- Cache downloaded packages only (NuGet, npm `_cacache`, pnpm store, uv cache, Cargo `registry/index`, `registry/cache`, `git/db`). Never per-run files (logs, pruned uv cache) or build output (`obj/`, `target/`, `node_modules/`).
- Observed there: "Use separate caches for protected branches" gives a merge-request pipeline started by a Maintainer or Owner the `-protected` key of `main` and protected tags; a Developer's gets `-non_protected`. Keep it on and restore in locked mode, so a request's cache cannot change a protected build.

## Image builds

- Before you change an image build, measure its layer import, each step and the cache export from the job log.
- A runner that starts an empty Docker daemon per job has no local layer cache. A registry cache helps only an image whose expensive layers come before its source copy, such as an install from a lock file. Turn it off for every other image. Why: a .NET image that copies the source first never hit the cache, and its import and export cost about 140 s per build.
- A review image skips the steps that only make the output smaller or start faster: native relink, precompression, ahead-of-time compilation. Keep every step that changes behavior, for example trimming. Pass the profile as a build argument that the trust tier sets, never a job variable. Why: with the cache off and the review profile, a frontend publish went from 284 s to 88 s, push to live from about 10 to 4.5 min.

## Git in jobs

- Never hide a git error. No `2>/dev/null`, `|| true` or `-q` on a git call whose result a later step uses. Why: a hidden "dubious ownership" error made change detection report nothing, so every job ran.
- A runner that checks out as another user makes git refuse the checkout. Trust it per job, not globally: `GIT_CONFIG_COUNT: "1"`, `GIT_CONFIG_KEY_0: safe.directory`, `GIT_CONFIG_VALUE_0: $CI_PROJECT_DIR`. The toolkit's root `.gitlab-ci.yml` sets them for every job.
- Read the commit from `CI_COMMIT_SHA`, not from `git rev-parse`.

## Problems

- **Every image builds for a one-line change.** Mechanism: the image inputs list a shared root, or change detection fails silently and falls back to "changed". Fix: list the real inputs per image and print the git error.
- **One image takes minutes for a small change.** Mechanism: a layer cache that never hits, and size-only optimizations. Fix: turn off the cache for that image and add a review profile.
