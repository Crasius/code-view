---
name: git-mr-description
description: "Use when opening or updating a PR or merge request, including follow-up pushes. Lead with the outcome in one short sentence and keep the rest easy to scan."
---

# Make the decision clear at a glance

Give the change a short title. **Open the body with one short sentence** that tells a product owner or principal engineer why the change matters. Add what the title leaves out. If they read only that sentence, what will they know about the outcome or trade-off?

That sentence can be the entire body. Aim for a five-second scan, often 10–25 words in total, even for a large diff. Keep any risk that could change the decision visible.

For “Add offline access to saved articles”, this is enough.

> Saved articles open offline, but **images still need a connection**.

## Guide the eye

Add only what helps a reader judge the change. Let the relationship between the facts guide the eye.

- **Sequence** · Keep one short journey together. Arrows show what follows what.
- **Independent effects** · Align short labels down the left edge so each stands on its own.
- **Comparison** · One change can fit inline (**1.8 s → 0.4 s**). Align several measures in rows with matching units.

Emphasize the few words or values that matter. On a phone, shorten labels or break a long path at a natural transition so the order stays clear.

## Understand the whole change

Anchor the story in the complete change from the target branch's merge base to the proposed head. Follow the affected behavior across the boundaries that matter, such as a caller, stored state or a failure path. The surrounding code, running product and tests can reveal consequences invisible in the patch. Commit messages are clues to intent. Resolve discrepancies against the actual result.

## Pick the shortest useful form

The fragments below can supply the opening sentence or support it. Combine, adapt, skip or invent forms freely. Read only what helps. Ground every claim, number and asset in this change.

| Reader's question | Building blocks |
|---|---|
| What changes for whom? | [One-line effect, locations, consequences, scope](references/impact.md) |
| What will I see or do differently? | [Focused crop, before and after, entry and result, interaction path](references/views.md) |
| Which engineering choice matters here? | [Constraint and cost, contract, timing, rollout](references/decisions.md) |
| How much do we know? | [Measurements, charts, uncertainty, expandable proof](references/evidence.md) |

Let a number, caption or diagram replace further explanation. A product path can locate a visible change without test instructions. Explain an engineering choice through its consequence. Leave the investigation, per-fix timings, routine checks and follow-up work in their source. Link a key fact directly if needed. Even collapsed text costs attention.

When appearance or interaction is the point, capture it in the actual application at the relevant revisions. Keep comparable captures aligned and free of private data. Generated diagrams can explain verified behavior. If a capture is unavailable, explain the effect in words and flag any material uncertainty. Use accessible captions and crops that remain legible on a phone.

## Keep one current account

Omit a second title. Distinguish new effects from existing behavior. On follow-up pushes, replace stale claims and images, including links inside collapsed sections. Preserve useful human edits. Rework the title and body if the direction changes. An internal follow-up may leave both accurate.

Use the project's publishing flow. Refresh changed assets in the same project and reuse valid links. On GitLab, `glab api -X POST projects/:id/uploads --form "file=@<path>"` returns a project-relative `.url` for the image. Verify that reviewers can access it. Updating the description does not authorize publishing, merging or changing the review state.
