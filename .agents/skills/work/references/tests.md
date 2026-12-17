# Test policy

Every test is code that someone maintains and runs in every check. The suite holds only the tests that pay for that cost.

## Goal
- A test exists because it helps the next implementer: a tricky rule, a contract between parts, or a regression that is easy to bring back. Everything else is deleted. There is no completeness goal and no coverage target; a coverage report can point at untested critical code, it does not measure progress.
- A test that breaks on a refactor without a behaviour change has no value and is deleted, never repaired.
- Each behaviour has one test. Variants of one behaviour are rows of one table-driven test.
- The suite stays fast and deterministic: no fixed sleeps, no wall-clock limits, no repeated runs to show reliability.

## Value matrix
Every area that gets its first test has a rating, written in the commit body.

| Area risk | Test cost | Decision |
|---|---|---|
| High: money, auth and gating, data loss, migrations, concurrency, wire contracts, parsing, security | Low or medium | Test the behaviour at the lowest level that sees it |
| High | High: a slow stack, a browser, timing | One integration test at the public boundary, or the live exercise |
| Low: display, wiring, mapping, copy | Any | No test. The compiler, the analyzers and the live exercise cover it |

## Do not test
- Data records, mappings, plain data classes and record equality.
- Dependency registration, startup wiring and thin handlers that only pass data on.
- Code whose only job is to call a model or an external service; framework and library behaviour.
- Markup, CSS class strings, layout tokens, element counts, constants and user-facing strings.
- Private details and the order of mock calls.

## The four-question gate
A new test has answers to these four questions, in the commit body or the review note:
- **Protects:** which behaviour or contract does it protect?
- **Fails on:** which credible regression makes it fail? This answer is in the test name or one comment line.
- **Missed by:** why do the existing tests miss that regression?
- **Seam:** does it need a seam in production code that exists only for the test?

A missing answer to protects, fails on or missed by means no test. A seam means no test: the decision moves into a pure function, and that function is tested.

## Fixed bugs
- A fixed bug has a regression test only where the value matrix rates its area worth one. That test sits at the lowest level that can see the bug.
- The test fails without the fix: it ran once on the old code, or the report says why that run was impossible.
- A test written to narrow down a bug leaves in the same change, unless it passes the four-question gate.

## Time and waits
- A test waits on an event or a condition, with a deadline as a hang guard. Never a fixed sleep, never a wall-clock limit such as "within 2 s".
- The clock is injected. A test that depends on real time or machine load is repaired or deleted, never retried.
- Property tests use fixed seeds and small sample sets.
- Tests share one host where the stack allows it. Why: a private stack per test class multiplies the run time.
- Tests use their own processes, ports and temp folders (`.agents/rules/execution.md`). Choose evidence for the affected behavior and its consumers ([scope](../../../guides/checks.md)).

## Architecture tests
- A product keeps its architecture tests: dependency direction, layer boundaries and slice cycles. They run in seconds and are the only guard of direction inside one assembly or package. A test diet may reshape them; it never removes a boundary.

## What guards what
- The compiler and analyzers guard first: warnings as errors, strict null checks, exhaustive switches.
- Integration tests through the public boundary guard input, output and orchestration.
- Unit tests guard pure logic only: one property plus a few boundary examples (empty, missing, out of range).

## How to tell it is met
- The check time stays flat as features grow. Why: a suite grows until the check takes hours when each change adds tests for completeness, repeats scenarios and bounds steps by time, and machine load turns runs red.
- Every assertion depends on the code under test: its expected value is never the value the test set up itself.
- After a test diet, every architecture boundary still has its test; the report lists any that was restored.
