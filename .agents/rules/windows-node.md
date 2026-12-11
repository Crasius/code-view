---
paths:
  - "**/package.json"
  - "**/.node-version"
  - "**/vite.config.ts"
  - "**/vitest.config.ts"
  - "**/vitest.workspace.ts"
  - "start.sh"
---

# Node on a Windows host

## Firewall prompts for node.exe
- Mechanism: Windows Firewall asks once per program path that listens on a network interface. A Node runtime pinned per checkout (pnpm `devEngines.runtime`, a Node downloaded into `node_modules`) gives every worktree its own node.exe, so each new slot asks again.
- Goal: the host Node runs, required by `engines.node` and a `.node-version` file; never `devEngines.runtime`. Every dev, preview and test server binds to `127.0.0.1`, never to `0.0.0.0` or `host: true`; the build-contract source test fails on both.
- Recovery: without the per-checkout runtime and after a fresh install of `node_modules`, the stale inbound rules remain; the owner deletes them in an admin shell, one call per stale node.exe path: `netsh advfirewall firewall delete rule name=all program=<path to node.exe>`. It changes the machine outside the repo, so it happens only after asking the owner.

## Worker counts under a CPU guard
- Mechanism: a CPU guard on this host can narrow node.exe's processor affinity a few hundred ms after start. Vitest resolves the default `maxWorkers` of each project lazily from `os.availableParallelism()`, so projects resolved before and after the narrowing get different counts, and Vitest aborts with "Projects X and Y have different 'maxWorkers' but same 'sequence.groupOrder'".
- Goal: with Vitest `projects`, the count is computed once in the root config (`Math.max(1, os.availableParallelism() - 1)`, Vitest's default) and set as `maxWorkers` in the root `test`, which `extends: true` projects inherit, and directly in each project that extends its own Vite config. Never split `sequence.groupOrder` to hide it: that serializes the projects.
- A worker-pool script defaults its count to `os.availableParallelism()` (it reflects the guard's grant), never to a fixed number.
