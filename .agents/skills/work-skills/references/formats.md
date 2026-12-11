# Formats

Read this when you create a rule or skill, or copy a skill from upstream. Angle brackets mark the values you fill in.

## Rule

Path: `.agents/rules/<name>.md`. At most 80 lines and 6,000 bytes; without `paths:` at most 60 lines and 4,600 bytes.

```markdown
---
paths:
  - "src/**/*.cs"
  - "src/**/*.razor.cs"
---

# <Title of the rule>

- <Rule.> <Reason in one clause.>
```

- `paths:` is a YAML list of globs. Leave out the frontmatter for a rule that applies to every task.
- Match compound extensions on purpose. `*.razor` does not cover `*.razor.cs`.
- Do not cover generated or vendored folders unless the rule is about them.
- The first `#` heading is the title. `AGENTS.md` lists it with its paths.

## Skill

Path: `.agents/skills/<name>/SKILL.md`. Body at most 150 lines and 9,000 bytes.

```markdown
---
name: <name, equal to the folder>
description: "<What it does.> Use when <trigger>."
---

# <Title>

<Two to four sentences: what it covers, why it matters, what it leaves to which sibling.>

## Rules
- **<Rule.>** <Reason.>

## Procedure
1. <Step.>

## Checks
- <Objective check, preferably a command with an exit code.>

## Gotchas
- **<Problem.>** <Why it happens and what to do about it.>

## Related
- Hub: `<hub>`.
```

- The frontmatter holds only `name` and `description` at the top level.
- Description: at most 180 characters, 500 for a hub. Write what it does first, then when to use it.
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

- `merge`: compare with upstream on refresh and take relevant improvements.
- `local`: written for this repo, no upstream. Update by new research.
- `detached`: copied once, never refreshed.
- `vendored`: tied to a package version. On refresh, check only that the version still matches.
