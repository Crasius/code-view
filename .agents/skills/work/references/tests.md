# Test policy

Read this when you add, change or delete tests. Every test is code that someone maintains and runs in every check. Keep only the tests that pay for that cost.

## Keep few, meaningful tests
- Keep a test when it helps the next implementer: a tricky rule, a contract between parts, or a regression that is easy to bring back.
- Delete the rest. There is no completeness goal and no coverage target. A coverage report can point at untested critical code; it does not measure progress.
- A test that breaks on a refactor without a behaviour change has no value. Delete it; never repair it.

## Value matrix
Rate the area before you write the first test for it. Write the rating in the commit body.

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
Answer these before you add a test, in the commit body or the review note.
1. Which behaviour or contract does the test protect?
2. Which credible regression makes it fail?
3. Why do the existing tests miss that regression?
4. Does it need a seam in production code that exists only for the test?

A missing answer to 1, 2 or 3 means no test. "Yes" to 4 means no test: extract the decision into a pure function and test that.
- The answer to 2 goes into the test name or one comment line.
- One test per behaviour. Variants of one behaviour are rows of one table-driven test.

## Fixed bugs
- A fixed bug gets a regression test only where the value matrix rates its area worth one.
- That test fails without the fix: run it once on the old code. When that run is impossible, say why.
- Put it at the lowest level that can see the bug.

## Time and waits
- A test waits on an event or a condition, with a deadline as a hang guard. Never a fixed sleep, never a wall-clock limit such as "within 2 s".
- Inject the clock. A test that depends on real time or machine load is repaired or deleted, never retried.
- One run per behaviour; no loops that repeat a scenario to show reliability. Fixed seeds and small sample sets for property tests.
- Tests share one host where the stack allows it. A private stack per test class multiplies the run time.
- Tests use their own processes, ports and temp folders (`.agents/rules/execution.md`). `check.sh` decides what runs locally; CI runs the full set.

## Temporary tests
- A test you write to narrow down a bug is temporary. Delete it in the same change, unless it passes the four-question gate.

## Architecture tests
- A product keeps its architecture tests: dependency direction, layer boundaries and slice cycles. They run in seconds and are the only guard of direction inside one assembly or package. A test diet may reshape them; it never removes a boundary.

## Tiers
1. The compiler and analyzers first: warnings as errors, strict null checks, exhaustive switches.
2. Integration tests through the public boundary for input, output and orchestration.
3. Unit tests only for pure logic: one property plus a few boundary examples (empty, missing, out of range).

## Gotchas
- **The suite grows until the check takes hours.** Mechanism: each change adds tests for completeness, repeats scenarios and bounds steps by time, and machine load turns runs red. Prevention: the gate questions and "Time and waits". Fix: delete what does not guide, collapse repeats, replace sleeps with waits on the condition.
- **An assertion that cannot fail.** Mechanism: the expected value equals the value the test set up. Prevention: each assertion depends on the code under test. Fix: assert an outcome the code computes.
- **A test diet deletes boundaries.** Mechanism: a boundary rule never failed, so it looks redundant. Prevention: the architecture rule above. Fix: restore each removed boundary and list them in the report.
