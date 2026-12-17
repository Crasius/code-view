# Changes that are ready to use

Choose tools and order to fit the task. These outcomes also apply when the client has no shell hooks.

- **Ownership**. Keep the owner's checkout usable. Isolate concurrent changes and protect other work, including uncommitted files. [Working copies and build caches](../guides/workspace.md)
- **Evidence**. Verify the affected behavior and consumers. Reuse valid results for unchanged inputs. [Selecting checks and diagnosing gaps](../guides/checks.md)
- **Publication**. On every push, keep the live request accurate, drafts included. [Writing and visual evidence](../skills/git-mr-description/SKILL.md)
- **Integration**. The agent may merge a verified change unless review or acceptance is pending. With CI, use a request and require green checks on the actual head. [Delivery, exceptions and cleanup](../guides/delivery.md)

A regression fix records `Regression-of: <sha>` and updates the relevant Risk entry in `AGENTS.md`. Keep the generated revert line. If the base breaks, coordinate one repair and verify the affected work against it.
