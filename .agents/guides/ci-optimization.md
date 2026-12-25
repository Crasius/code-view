# How do we keep CI fast without losing rigor?

A pipeline achieves maximum feedback speed without weakening safety when it does no duplicate work, narrows execution to affected code, uses the fastest native build/assembly primitives available in the ecosystem, and ships minimal artifacts. Every optimization fails closed: whenever a reuse proof or selection map is unsure, run the full check.

## Nothing Twice across pushes and rebases

- **Prove once, reuse on identical inputs.** Hash the exact inputs of each job or test group (source files, lock files, build scripts and base commit where relevant). Before executing, check whether an earlier green pipeline for the same merge request already proved that exact hash; reuse the verdict instead of rerunning.
- **Content-addressed image trust.** Pass the computed input hash and resulting immutable image `@sha256:` digest through job artifacts to downstream deploy jobs. Never resolve a reused image through a mutable tag alone; fail closed on any mismatch.

## Minimal-scope test selection with a safety net

- **Select at the finest reliable unit.** For large suites, narrow MR runs via static call/import graphs plus route, view and static-asset maps instead of running every unrelated test in a changed project.
- **Audit the selector periodically.** Run the full suite on a regular schedule (such as nightly) and compare failures against what the selector would have chosen. Any missed failure is a selector bug to fix, never an excuse to abandon targeted runs.

## Single-pass static analysis

- **Analyze changed scope once.** Scope external inspectors and compiler analyzers to changed files or changed modules and all affected dependents.
- **Eliminate duplicate passes.** Avoid running analyzers twice across build and test jobs or pre-building generated views redundantly. Decouple slow analysis jobs from the test critical path and bind the analyzed tree to the tested build via a content or binary hash.

## Daemonless, split-layer image assembly

- **Skip container daemons when direct assembly works.** Evaluate and pick the fastest OCI/registry layer-assembly tool available rather than booting Docker-in-Docker just to package already-compiled outputs.
- **Separate stable layers and deployable surfaces.** Split independently deployable parts (such as frontend and backend) into separate images, place stable runtime/framework dependencies in lower layers compressed with the fastest high-ratio codec supported by registry and runner, and keep app binaries in the top layer. Verify assembled layer digests fail-closed.
- **Rebuild build images only on toolchain changes.** Never trigger custom CI build-image updates on docs-only or application-only pushes.

## Duration-balanced sharding and runner economics

- **Balance by measured duration, not count.** Track per-class or per-package historical run times and bin-pack shards by duration. Keep shard count conservative: splitting only pays when wall-clock reduction exceeds extra runner startup and queue wait.
- **Schedule by capability and critical path.** Tag jobs by runner capability (`build`, `docker`, `deploy`), start the longest parallel target first, and generate workspace documentation concurrently into isolated per-package output directories.
- **Keep artifacts minimal and prove caches pay.** Pass only files downstream jobs actually read as artifacts. Drop any cache whose restore plus save duration exceeds rebuilding from scratch.
- **Steer operations through runtime variables.** Control rollout modes (canary, full, smoke-only) via CI runtime variables so operational switches never require pipeline commits.
