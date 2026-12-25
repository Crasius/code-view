# Test policy

Every test is code that someone maintains and runs in every check. The suite holds only the tests that pay for that cost.

## Goal
- **Value-gated suite.** Every test exists because its expected value (`damage * catch-likelihood / ongoing-cost`) pays for maintaining and running it on every check: a tricky rule, a contract between parts, an architecture boundary, or a regression that is easy to reintroduce. Everything else leaves. There is no completeness goal and no coverage target; a coverage report can point at untested critical code, it does not measure progress.
- **Behavior, not structure.** A test that breaks on a refactor without a behavior change has no value and is deleted, never repaired. Each behavior has one test; variants are rows of one table-driven test.
- **Deterministic automated outcomes.** Every automated check test depends solely on the code under test — never on host timing, thread scheduling, machine load, wall-clock time, ambient environment variables, shared mutable state, locale, or external services. (Opt-in external live tests stay excluded from automated checks.)
- **Constant-cost (`O(1)`) test setup.** Infrastructure startup and shared fixture preparation (hosts, databases, schemas, servers, compiled fixtures) pay one fixed cost per suite or shared host rather than scaling with test count. Setup overhead stays fixed whether a suite runs 10 tests or 1,000; per-test isolation uses cheap state boundaries (unique keys, transactions, temp folders, in-process doubles at ports) instead of restarting processes or heavy fixtures per test.

## Value matrix
Every area that gets its first test has a rating, written in the commit body.

| Area risk | Test cost | Decision |
|---|---|---|
| High: money, auth and gating, data loss, migrations, concurrency, wire contracts, parsing, security | Low or medium | Test the behaviour at the lowest level that sees it |
| High | High: a slow stack, a browser, timing | One integration test at the public boundary, or the live exercise |
| Low: display, wiring, mapping, copy | Any | No test. The compiler, the analyzers and the live exercise cover it |

Judge borderline areas by expected value (`damage * catch-likelihood / ongoing-cost`): keep a thin wiring, gateway or schema-fixture test when one missed mistake silently breaks production.

## Do not test
Any test that fails the value or determinism goals above stays out — in particular:
- Data records, mappings, plain data classes and record equality.
- Dependency registration, startup wiring and thin handlers that only pass data on (keep only when expected value justifies guarding a critical wiring, gateway or schema contract).
- Code whose only job is to call a model or an external service; framework and library behaviour.
- Markup, CSS class strings, layout tokens, element counts, constants and user-facing strings.
- Private details and the order of mock calls.
- Tombstone tests asserting that a removed feature or retired option stays gone.
- Silent no-op skips: missing mandatory test infrastructure (such as the test database in `db.md`) must fail the check; only optional local or live tests may skip, and then with an explicit runner skip/ignore with a reason so skipped coverage stays visible.
- Wall-clock speed or complexity proofs; prove algorithmic bounds with operation or query counts, not elapsed time.

## The four-question gate
A new test has answers to these four questions, in the commit body or the review note:
- **Protects:** which behaviour or contract does it protect?
- **Fails on:** which credible regression makes it fail? This answer is in the test name or one comment line.
- **Missed by:** why do the existing tests miss that regression?
- **Seam:** does it need a seam in production code that exists only for the test?

A missing answer to protects, fails on or missed by means no test. A test-only seam means no test: move the decision into a pure function and test that. An observable completion or state-change signal that makes production lifecycle explicit is not a test-only seam.

## Fixed bugs
- A fixed bug has a regression test only where the value matrix rates its area worth one. That test sits at the lowest level that can see the bug.
- The test fails without the fix: it ran once on the old code, or the report says why that run was impossible.
- A test written to narrow down a bug leaves in the same change, unless it passes the four-question gate.

## Determinism, signals and constant-cost setup
- **Synchronize on observable state, never on time.** Because test outcomes must never depend on host load or timing, test code uses zero wall-clock waits, sleeps, polling loops, elapsed-time assertions or per-test timeouts. Block on real completion or state-change signals (event, channel, condvar, lock notification, promise, process exit); only the test runner carries one central hang timeout.
- **Make production observable.** When production code offers no signal to wait on, improve production code to emit one instead of polling or waiting.
- **Control time and enforce mechanically.** Time logic runs on an injected manual clock stepped by the test. Enforce the ban on ambient wall-clock and sleep APIs mechanically in the project's linter or banned-API gate without per-test waivers for clock or sleep calls.
- **Fixed seeds and small samples.** Property and randomized tests use fixed seeds and bounded sample sets.
- **Amortized `O(1)` infrastructure & hermetic isolation.** Start shared hosts, databases, browsers or compiled fixtures once per suite rather than per test or test class. Isolate tests via cheap unique keys, own temp folders, own loopback ports and own child PIDs — never global table locks on a shared database, never OS credential stores or user profiles, and never per-test subprocess spawns when in-process setup works (`.agents/rules/execution.md`). Choose evidence for the affected behavior and its consumers ([scope](../../../guides/checks.md)).

## Architecture tests
- A product keeps its architecture tests: dependency direction, layer boundaries and slice cycles. They run in seconds and are the only guard of direction inside one assembly or package. A test diet may reshape them; it never removes a boundary.

## What guards what
- The compiler and analyzers guard first: warnings as errors, strict null checks, exhaustive switches.
- Integration tests through the public boundary guard input, output and orchestration.
- Unit tests guard pure logic only: one property plus a few boundary examples (empty, missing, out of range).

## How to tell it is met
- Shared setup overhead stays constant (`O(1)`) as test count grows, and total check time stays bounded with zero flaky retries under machine load.
- Every assertion depends on the code under test: its expected value is never the value the test set up itself.
- After a test diet, every architecture boundary still has its test; the report lists any that was restored. When a smaller tier audits or deletes tests, a stronger reviewer verifies deletions and checks for newly introduced cycles before merge.
