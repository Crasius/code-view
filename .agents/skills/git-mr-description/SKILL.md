---
name: git-mr-description
description: "Use when opening or updating a PR or merge request, including follow-up pushes. Explain the product impact and engineering choices to senior reviewers."
---

# Write for a decision

Give a product owner and a principal engineer enough context to judge the result and its costs without reconstructing the diff. The title names the outcome. The body earns its space by showing what the title leaves out.

## Understand the change

Anchor the story in the complete change from the target branch's merge base to the proposed head. Follow the affected behavior across the boundaries that matter, such as a caller, stored state or a failure path. The surrounding code, running product and tests can reveal consequences invisible in the patch. Commit messages are clues to intent. Resolve discrepancies against the actual result.

## Choose what makes it clear

Make the consequence easy to spot when skimming, including a limit or trade-off that could change the verdict. Give depth to decisions a reader cannot infer. A routine update can be one sentence. Choose the form and order that fit this change. These are possibilities, not sections to fill.

- A short location in the product and matching before/after views can explain a redesign. For a new interaction, the entry point and resulting state may tell more. Let the reader find it without a test script.
- For a design choice, show what makes it viable and what it costs. A timeline can expose why a client times out while the server still owns the job.
- A removal can leave existing data or installations behind. A comparison can make that boundary obvious. For performance claims, distinguish measured results from projections and name the conditions.

Product images come from the actual application at the relevant revisions. Keep comparable captures aligned and free of private data. Generated diagrams can explain verified behavior. If a capture is unavailable, explain the effect in words and flag any material uncertainty. Use accessible captions and crops that remain legible on a phone.

## Keep one current account

When the change evolves, reassess the title, scope, evidence and visuals together. Replace obsolete claims and images, including links inside collapsed sections. Preserve useful human edits. A change of direction can warrant a complete rewrite. An internal follow-up may leave the whole description accurate.

Use the project's publishing flow. Refresh changed assets in the same project and reuse valid links. On GitLab, `glab api -X POST projects/:id/uploads --form "file=@<path>"` returns a project-relative `.url` for the image. Verify that reviewers can access it. Updating the description does not authorize publishing, merging or changing the review state.
