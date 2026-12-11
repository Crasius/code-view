---
name: work-writing
description: "Simplified English for agent text, the German report with a tick per requirement, decision entries and queue rows. Use when you write a report, decision, doc, comment or commit."
---

# Writing

Every text an agent writes has one goal: the reader gets one meaning on the first pass. The word list is in [references/words.md](references/words.md).

## Scope
- Covered: code comments, commit messages, merge request text, docs, rules, skills, agent prompts and reports.
- Exempt: text the product shows to its users (write it for its audience in the product language), quoted material and identifiers.

## Simplified English
1. One word for one thing in the whole text. A second word makes the reader look for a second thing.
2. Delete words that carry no fact: `simply`, `just`, `basically`, `robust`, `seamless`, `powerful`, `properly`.
3. Use common words ([references/words.md](references/words.md)), no idioms or metaphors, no more than three nouns in a row.
4. Write an abbreviation in full the first time, with the short form in brackets.
5. Active voice with a named actor, a simple tense, the verb kept: `decide`, not `make a decision`.
6. `can` for a possibility, `must` for a requirement, `will` for a future event; avoid `may`, `might`, `should` and `would` in instructions.
7. An instruction has 20 words or fewer, a description 25 or fewer. One instruction per sentence. Keep the articles.
8. The condition comes before the action, a warning before its step. A list for more than three parallel items.
9. Give the reason next to a rule when it changes what the reader does. No emojis.

The chat with the owner is German, with the same sentence rules. Never address the owner by name.

## Report to the owner
Every task ends with a German report: facts and pointers, not a story. The evidence lives in the commit bodies; the report cites the hashes. Leave out an empty section, never "Anforderungen".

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
- "Bitte entscheiden" holds only questions about permissions, destructive actions or scope. Decide the rest.
- Name changed rules, skills and tools; the owner wants to see the workflow improve.
- Keep file names, IDs and commands verbatim. Translate the rest.

## Decision entries
- Write an entry only for an owner ruling or a vetoable choice that a later session would otherwise propose again. At most one per task.
- The format and the ID rule are in the head of `docs/decisions.md`. Never reuse an ID.
- A ruling the owner gave in chat is an entry too.
- A changed decision is rewritten in place under its id; the commit body names the old statement. Never add a second entry for the same topic.

## Queue rows
- `docs/queue.md` is the complete list of open work, one row per line in the format its head names.
- Add a row for every open requirement and owner action.
- Remove a row in the commit that closes it. Queue edits ride along in a task commit; they never get a task of their own. A row is never kept "done".

## Commit messages
- Subject in the imperative, 72 characters or fewer: "Add the retry limit to the import job".
- Body: what changed, why, and the evidence: the check result and what you exercised live.
- Follow the trailer and git rules in `AGENTS.md`.

## Related
- Hub `work`; sibling `work-review` (findings).
