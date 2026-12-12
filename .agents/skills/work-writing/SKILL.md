---
name: work-writing
description: "Simplified English for agent text, the German report with a tick per requirement, decision entries and queue rows. Use when you write a report, decision, doc, comment or commit."
---

# Writing

Every text an agent writes has one goal: the reader gets one meaning on the first pass. The word list is in [references/words.md](references/words.md).

## Scope
- Covered: code comments, commit messages, docs, rules, skills, agent prompts and reports. PR and merge request descriptions have their own skill, `git-mr-description`.
- Exempt: text the product shows to its users (written for its audience in the product language), quoted material and identifiers.

## Simplified English
- One word names one thing in the whole text. Why: a second word makes the reader look for a second thing.
- No word without a fact: no `simply`, `just`, `basically`, `robust`, `seamless`, `powerful`, `properly`.
- Common words ([references/words.md](references/words.md)), no idioms or metaphors, no more than three nouns in a row.
- An abbreviation appears in full the first time, with the short form in brackets.
- Active voice with a named actor, a simple tense, the verb kept: `decide`, not `make a decision`.
- `can` marks a possibility, `must` a requirement, `will` a future event. `may`, `might`, `should` and `would` carry no instruction.
- Instructions and rules state the outcome, not advice: no `prefer`, `consider` or `try to`.
- An instruction has 20 words or fewer, a description 25 or fewer. One instruction per sentence, with its articles.
- The condition comes before the action, a warning before what it warns about. More than three parallel items form a list.
- The reason stands next to a rule when it changes what the reader does. No emojis.

The chat with the owner is German, with the same sentence rules. Never address the owner by name.

## Report to the owner
Every task ends with a German report: facts and pointers, not a story. The evidence lives in the commit bodies; the report cites the hashes. An empty section is left out, "Anforderungen" never.

```
Anforderungen:
- [x] <requirement in the owner's words> → <commit>
- [ ] <requirement>: offen, <cause>, <next step> (queue row)
- [-] <requirement>: entfällt, <reason>
Geprüft:
- <what you checked and how, in plain words> → <result> (<commit>)
Entschieden:
- <D-id>: <one line>, offen für Veto
Bitte entscheiden:
- <question about permission, destruction or scope>: <options and what each changes>
Toolkit-Kandidat:
- <file>: <one-line change>, <why it is generic>
```

- Every requirement of the request gets one tick line, so nothing falls off silently.
- Every open requirement names its cause, not only its symptom, and has a row in `docs/queue.md`.
- "Bitte entscheiden" holds only questions about permissions, destructive actions or scope; the agent decides the rest.
- Changed rules, skills and tools are named. Why: the owner wants to see the workflow improve.
- File names, IDs and commands stay verbatim; the rest is German.

## Decision entries
- An entry exists only for an owner ruling or a vetoable choice that a later session would otherwise propose again. At most one per task.
- The format and the ID rule are in the head of `docs/decisions.md`. Never reuse an ID.
- A ruling the owner gave in chat is an entry too.
- A changed decision is rewritten in place under its id; the commit body names the old statement. Never add a second entry for the same topic.

## Queue rows
- `docs/queue.md` is the complete list of open work, one row per line in the format its head names.
- Every open requirement and owner action has a row.
- A row leaves in the commit that closes it. Queue edits ride along in a task commit; they never get a task of their own. A row is never kept "done".

## Commit messages
- Subject in the imperative, 72 characters or fewer: "Add the retry limit to the import job".
- Body: what changed, why, and the evidence: the check result and what was exercised live.
- Trailer and git rules: `AGENTS.md`.

## Related
- Hub `work`; sibling `work-review` (findings).
