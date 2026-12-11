# Formats

The formats of a rule, a skill and the provenance block of an upstream skill. Angle brackets mark the values to fill in.

## Rule

Path: `.agents/rules/<name>.md`. At most 80 lines and 6,000 bytes; without `paths:` at most 60 lines and 4,600 bytes.

```markdown
---
paths:
  - "src/**/*.cs"
  - "src/**/*.razor.cs"
---

# <Title of the rule>

## Goal
- <Outcome.> <Why: the reason, where the outcome would be misread without it.>

## How to tell it is met
- <Observable: a command and its exit code, a file state, a screenshot.>

## Facts no agent could derive
- <Version, name, path, flag or mechanism, with its consequence.>
```

- `paths:` is a YAML list of globs. A rule that applies to every task has no frontmatter.
- `*.razor` does not cover `*.razor.cs`: compound extensions are matched on purpose.
- Generated or vendored folders are outside `paths:` unless the rule is about them.
- The first `#` heading is the title. `AGENTS.md` lists it with its paths.
- A section that would stay empty is left out; a rule of facts alone needs no goal heading.

## Skill

Path: `.agents/skills/<name>/SKILL.md`. Body at most 150 lines and 9,000 bytes.

```markdown
---
name: <name, equal to the folder>
description: "<What it does.> Use when <trigger>."
---

# <Title>

<Two to four sentences: what it covers, why it matters, what it leaves to which sibling.>

## Goal
- **<Outcome.>** <Reason.>

## How to tell it is met
- <Objective check, a command with an exit code where one exists.>

## Facts no agent could derive
- **<Problem or fact.>** <Mechanism and consequence.>

## Related
- Hub: `<hub>`.
```

- The frontmatter holds only `name` and `description` at the top level.
- Description: at most 180 characters, 500 for a hub. What it does first, then when to use it.
- A numbered list appears only where a script or tool depends on the order.
- A hub adds a `## Route` table with one row per micro skill.
- Reference files sit one level below: `references/<topic>.md`, each at most 150 lines.
- Scripts sit in `scripts/`. The body names each script, its input, its output and its exit codes.

## Provenance block for upstream skills

A skill copied from an outside source ends with this section. It records where the skill came from and what this repo changed.

```markdown
## Provenance

| Field | Value |
|---|---|
| Origin | upstream, or local |
| Upstream repo | <URL> |
| Upstream path | <path of the file in that repo> |
| Raw URL | <URL of the raw file> |
| Imported | <version or commit at import> |
| Last reviewed upstream version | <commit, or "never reviewed"> |
| Sync policy | merge, local, detached or vendored |
| Notes | <one line> |

Local changes (protected, never overwrite from upstream):
- <change and its reason>
```

- `merge`: compared with upstream on refresh; relevant improvements are taken.
- `local`: written for this repo, no upstream. It changes by new research.
- `detached`: copied once, never refreshed.
- `vendored`: tied to a package version. A refresh only confirms that the version still matches.
