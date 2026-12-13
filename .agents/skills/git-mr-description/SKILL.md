---
name: git-mr-description
description: "Use when opening or updating a PR or merge request, including follow-up pushes. Lead with the outcome. Show visible changes with real product captures."
---

# Make the change easy to judge

Give a product owner or principal engineer the outcome and any material trade-off in a five-second scan. Put the key sentence and the first useful evidence on the first phone screen.

## Understand the whole change, then write the short version

Read the diff from the target branch's merge base to the proposed head. Trace the behavior through the product, callers, saved state and tests. What can people now do, keep or lose? Verify it against the implementation. Commit messages are clues to intent.

After studying the diff, come back here. **Choose the evidence first.** Then write one short sentence about the consequence it cannot show.

## Did anything change on screen?

For a new control, changed layout or new view, **embed real screenshots in the MR**. Open [the visual blocks](references/views.md) and choose what lets someone judge the result.

| What changed | What to show |
|---|---|
| A detail moved or appeared | Crop around it with a familiar landmark. |
| A familiar screen changed shape | Compare the same state before and after. |
| A new route through the product | Show the entry and the destination. One frame works if both are visible. |
| Another role gets a changed view | Add a crop of its distinct controls with a short product path. |

Reuse verified captures from this change or take them in the app. A skipped live check still leaves the option of rendering real components with test data where the project permits it. If a view remains unavailable, show what you have and name the missing view and reason in the MR. Never substitute a mock-up.

For behavior alone, such as a keyboard shortcut with no visible change, use the action and its result.

## Write the opening

- **Title** names the change once, in the title field.
- **Opening sentence** adds the most important consequence the title leaves out. Say what happens to the user or their data. “Closing the picker keeps your draft” gives the result without a test instruction.
- **Evidence** carries the details. Let the image show the controls and the table hold the numbers. Say each thing once.

For “Read saved articles offline”, the whole body could be this short.

> **Images still need a connection.**

## Build around the reviewer's question

What question do the opening and the evidence leave unanswered? If none, stop. Otherwise read the matching reference below and start with its smallest useful block. Combine, reshape or invent blocks when they help the reviewer decide.

| What the reader still needs | A useful starting point |
|---|---|
| [Where does this apply?](references/impact.md) | Use the path people see in the app. Give independent effects parallel labels. Name the exception if the title suggests a wider scope. |
| [What happens when I act?](references/views.md) | Pair the control with its result (**Esc** → Discard draft). Use a short path for order. |
| [Which choice could I challenge?](references/decisions.md) | Name the constraint and its cost. Show a request and response for a contract change, or a timeline if event order explains a failure. |
| [How much changed?](references/evidence.md) | One pair inline (**1.8 s → 0.4 s**), or a table of overall results from the same workload. |

Each extra block needs its own reason. A redesign with a destructive action may need a comparison and a line about recovery. A keyboard fix there might need only the focus path.

## Cut the draft before sending it

**Cut repeated explanations.** Keep the shortest version that supports the same decision. For a new flow, check that the images show where to start and what opens. A list of areas cannot show either. Check the line beginnings on a narrow screen. Keep labels aligned and emphasis sparse.

For performance work, the default is **one takeaway + one comparison, no commentary after the table**. Keep the overall result. Drop the breakdown by fix, timings for individual operations, other workloads and follow-up notes. A regression that changes the verdict belongs in the lead.

An entire body for a change that involved three optimizations and several experiments could be this short.

> Only previews shrink, so downloads keep their original resolution.
>
> | Same 50 photos | Before | After |
> |---|---:|---:|
> | First load | 3.2 s | **0.9 s** |
> | Transfer | 24 MB | **4 MB** |

## Keep one current account

Distinguish new effects from existing behavior. On follow-up pushes, replace stale claims and images, including links inside collapsed sections. Preserve useful human edits. Rework the title and body if the direction changes. An internal follow-up may leave both accurate.

Use the project's publishing flow. When authorized to publish, upload changed assets to the same project and reuse valid links. On GitLab, `glab api -X POST projects/:id/uploads --form "file=@<path>"` returns a project-relative `.url` for the image. Embed that URL with descriptive alt text. Verify the published body and that reviewers can open the image. A local file or a link in chat leaves the MR incomplete. Updating the description does not authorize publishing, merging or changing the review state.
