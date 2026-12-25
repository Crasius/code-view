---
paths:
  - "**/*.rs"
---

# Rust tests

## What gets a test
- Must-test: domain logic with branches, parsers of outside data, state machines, persistence formats (one fixture
  per schema version that must still load), and every fixed bug (one regression test at the lowest level that
  reproduces it, named after the behaviour).
- Skip: getters, newtypes, derives, constants, glue and wiring, layout code, and tombstone tests asserting a removed feature is still gone. Decisions of UI code live in
  plain functions, and those get the tests. Keep thin wiring or schema-fixture tests only when their expected value justifies them (`references/tests.md`).
- Assert observable behaviour through the public functions, never private helpers, call order or internal fields.
- Near-duplicates become one table test: a list of `(input, expected)` cases in one loop, each assertion naming its case.

## Determinism and signals
- **Outcome depends solely on code, never on timing or load.** Zero wall-clock waits in tests: no sleeps, no polling loops, no elapsed-time assertions and no per-test timeouts. Block on a real state transition the flow produces (channel, condvar, join, completion signal); only the test runner carries one central hang timeout.
- **Make production observable.** Where production code offers no event to wait on, improve production code to emit a state or completion signal rather than adding a sleep, fixed frame count or poll loop. A longer wait is no repair.
- **Inject time and enforce mechanically.** Time logic runs on an injectable manual clock stepped by the test. Enforce the ban on ambient wall-clock and sleep APIs mechanically in the workspace lint contract without per-test waivers for clock or sleep calls (blocking process-call exemptions in test drivers per `rust.md` stay allowed).
- Prove complexity or performance bounds with operation counts, never elapsed wall time.
- Delete any test that asserts a constant, asserts nothing that could fail, silently returns early instead of failing or explicitly ignoring, repeats another test, or depends on timing luck.

## Own processes and folders only
- Tests use their own temp folders, their own child processes and loopback sockets on port 0. They stop only what
  they started, by process id.
- A port that must refuse connections stays bound and not listening for the test's length; a freed port can be taken
  by the test's own connect.
- Ids, lock names and file names a test creates are unique per process and call: other test processes run beside it.
- **Constant-cost (`O(1)`) setup and hermetic state.** Prepare shared fixtures, schemas or helper binaries once per suite so setup overhead stays constant as the test count grows; prefer synthetic in-process fixtures over spawning heavy subprocesses per test. Never touch the owner's real data, OS credential store, audio device, screen, windows or focus. Missing mandatory test infrastructure must fail; only an optional local test on real data uses `#[ignore = "local: <reason>"]` (never a silent early `return;`).
- Test files are found with `std::env::var_os("CARGO_MANIFEST_DIR")` at run time, never `env!("CARGO_MANIFEST_DIR")`.
  Why: `env!` compiles the building checkout's path into the test binary, so a binary run from another checkout
  reads that checkout's files.

## Placement
- Unit tests live next to the code in `#[cfg(test)] mod tests`, or in a sibling `<module>_tests.rs` when large.
- Fixtures live in `crates/<crate>/tests/fixtures/`, small and synthetic, named after what they hold.
- A helper other crates' tests need sits under `#[cfg(any(test, feature = "test-support"))]`; only
  `[dev-dependencies]` turn the feature on.
- A test name is a snake_case sentence of the behaviour: `retry_stops_after_the_third_failure`.
- No coverage targets and no image snapshots; a text snapshot only for large structured output, its diff read.
