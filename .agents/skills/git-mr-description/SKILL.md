---
name: git-mr-description
description: "Use when opening or updating a PR or merge request, including follow-up pushes. Lead with the outcome. Show visible changes with real product captures."
---

# Make the change easy to judge

Make the main outcome and any material trade-off clear to a product owner or principal engineer in a five-second scan. Aim for one sentence plus the most useful evidence, even for a large diff.

## Find the consequence

Read the complete change from the target branch's merge base to the proposed head. Follow the affected behavior through to the result. What did people already have? What can they now do, keep or lose? Check the running product, callers, persisted state and tests where they settle the question. Commit messages are clues to intent.

Give the change a short title. **Open the body with one short sentence** that adds the most important outcome or trade-off the title leaves out. State the result in plain language. A useful lead often explains what happens after an action, beyond what a screenshot can show. Leave out instructions and feature lists.

For “Add offline access to saved articles”, this sentence can stand alone.

> Saved articles open offline, but **images still need a connection**.

## Build around the reviewer's question

Imagine the reader has seen only the title and first sentence. What would they still need to see to judge the change? If nothing is missing, stop. Otherwise use the relevant fragments below. Combine, reshape or invent blocks to fit the actual change. These are choices, never required sections.

| What the reader still needs | A useful starting point |
|---|---|
| [Where does this apply?](references/impact.md) | Use the path people see in the app. Give independent effects parallel labels. Name the exception if the title suggests a wider scope. |
| [What will I see or do?](references/views.md) | A real capture for appearance. A short arrow path for order. Use both when the picture leaves the next action unclear. |
| [Which choice could I challenge?](references/decisions.md) | Name the constraint and its cost. Show a request and response for a contract change, or a timeline if event order explains a failure. |
| [How much changed?](references/evidence.md) | One comparable pair inline (**1.8 s → 0.4 s**). For several measures, align rows with matching units and shared conditions. |

Let each block answer a different question. A redesign with a destructive action might need a comparison for the layout and one line about what can be recovered. A keyboard fix on that same screen might need only the focus path after the lead. An unchanged screenshot would hide the difference.

## Show the implemented state

If the reader needs to see a change to judge it, **embed the changed UI in the description**. Look for captures from this change's UI checks before making new ones. Use the actual application or its real UI rendered by the project's test harness with safe data. Inspect the result and verify the revision and state. A design study or mock-up cannot stand in for the product.

Choose the view that reveals the decision. For a redesign, favor matched base and head captures. For a new interaction, show the moment the new controls appear. Pair it with a short path or consequence when the image alone leaves a question. If a safe capture is unavailable, state the visible effect and flag the specific gap to the author.

## Read it once as the reviewer

Skim the opening, images, line beginnings and highlighted values on a narrow screen. Can you tell what changed, where it matters and what the user could lose? Keep related labels aligned, short sequences together and emphasis sparse.

Ground each claim in the change. Let the evidence replace prose. For performance work, show the overall result and enough context to judge it. Leave the breakdown, implementation notes, routine checks and follow-up work in their source. Keep extra text only if removing it would change a reviewer's decision.

## Keep one current account

Omit a second title. Distinguish new effects from existing behavior. On follow-up pushes, replace stale claims and images, including links inside collapsed sections. Preserve useful human edits. Rework the title and body if the direction changes. An internal follow-up may leave both accurate.

Use the project's publishing flow. When authorized to publish, upload changed assets to the same project and reuse valid links. On GitLab, `glab api -X POST projects/:id/uploads --form "file=@<path>"` returns a project-relative `.url` for the image. Embed that URL with descriptive alt text. Verify the published body and that reviewers can open the image. A local file or a link in chat leaves the MR incomplete. Updating the description does not authorize publishing, merging or changing the review state.
