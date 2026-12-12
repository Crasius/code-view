---
name: git-mr-description
description: "Use when opening or updating a PR or merge request, including follow-up pushes. Give senior reviewers the outcome in as few words as possible."
---

# Make the decision clear at a glance

Write for a five-second scan by a product owner or principal engineer. Aim for **one line, often 10–25 words in the entire body**, even for a large diff. A compact visual can carry the answer on its own.

Give the outcome a short title. Pick the single most useful fact it leaves out. Write that first and stop. Go longer only to preserve a consequence that could change the decision. Keep that risk visible.

For “Cache gallery thumbnails on device”, this can be the whole body.

> Repeat visits **1.8 s → 0.4 s** on the test phone. The cache uses up to 100 MB.

## Understand the whole change

Anchor the story in the complete change from the target branch's merge base to the proposed head. Follow the affected behavior across the boundaries that matter, such as a caller, stored state or a failure path. The surrounding code, running product and tests can reveal consequences invisible in the patch. Commit messages are clues to intent. Resolve discrepancies against the actual result.

## Pick the shortest useful form

Use a fragment when it saves reading. Combine, adapt, skip or invent forms freely. The questions below are alternatives. Read only what helps. Ground every claim, number and asset in this change.

| Reader's question | Building blocks |
|---|---|
| What changes for whom? | [One-line effect, locations, consequences, scope](references/impact.md) |
| What will I see or do differently? | [Focused crop, before and after, entry and result](references/views.md) |
| Which engineering choice matters here? | [Constraint and cost, contract, timing, rollout](references/decisions.md) |
| How much do we know? | [Measurements, charts, uncertainty, expandable proof](references/evidence.md) |

Let a number, caption or diagram replace prose. A product path can locate a visible change without test instructions. Explain an engineering choice through its consequence. Leave the investigation, per-fix timings, routine checks and follow-up work in their source. Link a key fact directly if needed. Even collapsed text costs attention.

When appearance or interaction is the point, capture it in the actual application at the relevant revisions. Keep comparable captures aligned and free of private data. Generated diagrams can explain verified behavior. If a capture is unavailable, explain the effect in words and flag any material uncertainty. Use accessible captions and crops that remain legible on a phone.

## Keep one current account

If the title and first line carry the decision, cut the rest. Omit a second title. Distinguish new effects from existing behavior. On follow-up pushes, replace stale claims and images, including links inside collapsed sections. Preserve useful human edits. Rework the title and body if the direction changes. An internal follow-up may leave both accurate.

Use the project's publishing flow. Refresh changed assets in the same project and reuse valid links. On GitLab, `glab api -X POST projects/:id/uploads --form "file=@<path>"` returns a project-relative `.url` for the image. Verify that reviewers can access it. Updating the description does not authorize publishing, merging or changing the review state.
