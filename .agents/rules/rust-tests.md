---
paths:
  - "**/*.rs"
---

# Rust tests

## What gets a test
- Must-test: domain logic with branches, parsers of outside data, state machines, persistence formats (one fixture
  per schema version that must still load), and every fixed bug (one regression test at the lowest level that
  reproduces it, named after the behaviour).
- Skip: getters, newtypes, derives, constants, glue and wiring, layout code. Decisions of UI code live in
  plain functions, and those get the tests.
- Assert observable behaviour through the public functions, never private helpers, call order or internal fields.
- Near-duplicates become one table test: a list of `(input, expected)` cases in one loop, each assertion naming its case.

## Time and waits
- A test waits on an event or condition with a deadline, never a fixed time. A time-based test is repaired or deleted.
- A repaired test waits on the event the flow produces (a channel, a condvar, a join, a done signal), not on a sleep,
  a fixed number of frames or rounds, a poll loop whose deadline is the logic, or an assertion on elapsed time.
- Where production code offers no such event, it gets a waiting seam (a test-only hook that signals "done" or
  "idle"), named after what the test waits on. A longer wait is no repair.
- Time comes from an injectable clock. Production reads the real clock; a test steps a manual clock and waits for
  the threads between steps. A clock fed from the real one only measures and prints; it asserts no count.
- A wall-clock deadline stays only as a hang guard that fails with what it waited for.
- A test that asserts a constant, asserts nothing that could fail, repeats another test, or passes by luck of timing is deleted.
- Why: tests that waited on time instead of events failed at random under a loaded machine and taught agents to rerun.

## Own processes and folders only
- Tests use their own temp folders, their own child processes and loopback sockets on port 0. They stop only what
  they started, by process id.
- A port that must refuse connections stays bound and not listening for the test's length; a freed port can be taken
  by the test's own connect.
- Ids, lock names and file names a test creates are unique per process and call: other test processes run beside it.
- Never the owner's real data, audio device, screen, windows or focus. A test on real data is
  `#[ignore = "local: <what it reads>"]`, reads its path from an environment variable and never runs in the check.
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
