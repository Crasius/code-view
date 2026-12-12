---
name: git-mr-description
description: "Use when opening or updating a PR or merge request, including follow-up pushes. Explain the product impact and engineering choices to senior reviewers."
---

# Write for a decision

Give a product owner and a principal engineer enough context to judge the result and its costs without reconstructing the diff. The title names the outcome. Open the body with what the title leaves out. A routine change can end there.

## Understand the change

Anchor the story in the complete change from the target branch's merge base to the proposed head. Follow the affected behavior across the boundaries that matter, such as a caller, stored state or a failure path. The surrounding code, running product and tests can reveal consequences invisible in the patch. Commit messages are clues to intent. Resolve discrepancies against the actual result.

## Compose around the reader's questions

Decide what a quick scan must reveal. Put the consequence that could change the verdict where readers will see it, even with details closed. Spend space on choices they cannot infer. If the change is visible, help them find it in the product without a test script.

Use the links below to read just the fragments that help. Mix, trim, rearrange or skip them. Invent a better form when it makes this change easier to judge. The examples illustrate form only. Ground every claim, number and asset in the actual evidence for this request.

| Reader's question | Building blocks |
|---|---|
| What changes for whom? | [One-line effect, locations, consequences, scope](references/impact.md) |
| What will I see or do differently? | [Focused crop, before and after, entry and result](references/views.md) |
| Which engineering choice matters here? | [Constraint and cost, contract, timing, rollout](references/decisions.md) |
| How much do we know? | [Measurements, charts, uncertainty, expandable proof](references/evidence.md) |

For example, a new control may need a location and two views. If using it consumes a shared quota, that cost belongs above the images. Read the title and body together. Can a reader tell what changed, what still applies and what decision matters? Cut repetition and background that cannot change their assessment.

When appearance or interaction is the point, capture it in the actual application at the relevant revisions. Keep comparable captures aligned and free of private data. Generated diagrams can explain verified behavior. If a capture is unavailable, explain the effect in words and flag any material uncertainty. Use accessible captions and crops that remain legible on a phone.

## Keep one current account

When the change evolves, reassess the title, scope, evidence and visuals together. Replace obsolete claims and images, including links inside collapsed sections. Preserve useful human edits. A change of direction can warrant a complete rewrite. An internal follow-up may leave the whole description accurate.

Use the project's publishing flow. Refresh changed assets in the same project and reuse valid links. On GitLab, `glab api -X POST projects/:id/uploads --form "file=@<path>"` returns a project-relative `.url` for the image. Verify that reviewers can access it. Updating the description does not authorize publishing, merging or changing the review state.
