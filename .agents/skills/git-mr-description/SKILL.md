---
name: git-mr-description
description: "Use when opening or updating a PR or merge request, including follow-up pushes. Lead with the outcome. Show visible changes with real product captures."
---

# Make the change easy to judge

Make the outcome clear at a glance. Give a product owner or principal engineer enough depth to judge each significant change without reconstructing it from code.

## Decide what deserves space

Read the diff from the target branch's merge base to the proposed head. Trace the behavior through the product, callers, saved state and tests. What can people now do, keep or lose? Verify it against the implementation. Commit messages are clues to intent.

After studying the diff, ask **which decisions could a reviewer make independently?** Explain the outcome and trade-offs of each. Lead with the part that needs the most judgment, even if it comes last in the user's journey.

- **One narrow effect** can fit in a sentence. For “Read saved articles offline”, the body might be “Images still need a connection.”
- **One substantial workflow** deserves a coherent explanation. Show the changed experience and explain what still matters after looking at it, such as when an edit takes effect or what happens on failure.
- **Independent workflows** can have their own short headings. In a publishing tool, two images and a line about returning may cover the reader's experience. The editor may need several paragraphs on authoring, preview and publication.

Choose evidence for each part before you shorten the prose.

## Did anything change on screen?

For a new control, changed layout or new view, **embed real screenshots in the MR**. Open [the visual blocks](references/views.md) and choose what lets someone judge the result.

| What changed | What to show |
|---|---|
| A detail moved or appeared | Crop around it with a familiar landmark. |
| A familiar screen changed shape | Compare the same state before and after. |
| A new route through the product | Show the entry and the destination. One frame works if both are visible. |
| Another role gets a changed workflow | Show that role's task in context. Explain the consequences the image cannot establish. |

Reuse verified captures from this change or take them in the app. A skipped live check still leaves the option of rendering real components with test data where the project permits it. If a view remains unavailable, show what you have and name the missing view and reason in the MR. Never substitute a mock-up.

For behavior alone, such as a keyboard shortcut with no visible change, use the action and its result.

## Write the opening

- **Title** names the change once, in the title field.
- **Opening sentence** adds the most important consequence the title leaves out. Say what happens to the user or their data. “Closing the picker keeps your draft” gives the result without a test instruction.
- **Evidence** carries the details. Let the image show the controls and the table hold the numbers. Say each thing once.

## Choose blocks for each part

Read the references that answer the reviewer's questions. Combine, reshape or invent blocks to suit the change. A screenshot can show the controls while a short explanation makes the design decision open to review.

| What the reader still needs | A useful starting point |
|---|---|
| [Where does this apply?](references/impact.md) | Use the path people see in the app. Give independent effects parallel labels. Name the exception if the title suggests a wider scope. |
| [What happens when I act?](references/views.md) | Pair the control with its result (**Esc** → Discard draft). Use a short path for order. |
| [Which choice could I challenge?](references/decisions.md) | Name the constraint and its cost. Show a request and response for a contract change, or a timeline if event order explains a failure. |
| [How much changed?](references/evidence.md) | One pair inline (**1.8 s → 0.4 s**), or a table of overall results from the same workload. |

For performance work, start with the takeaway and a comparable result. Explain a cost, regression or limitation when it changes the verdict. Leave out the experiment log.

## Check the draft at two speeds

**Scan** the opening and line beginnings at phone width. Can you find each significant change? Use product labels, short paragraphs and sparse emphasis.

**Read** one part at a time. Can you tell what changed, why a choice matters and who bears the cost? If a whole workflow has shrunk to a caption, restore the missing explanation. Cut repetition and implementation trivia.

## Keep one current account

Distinguish new effects from existing behavior. On follow-up pushes, replace stale claims and images, including links inside collapsed sections. Preserve useful human edits. Rework the title and body if the direction changes. An internal follow-up may leave both accurate.

Use the project's publishing flow. When authorized to publish, upload changed assets to the same project and reuse valid links. On GitLab, `glab api -X POST projects/:id/uploads --form "file=@<path>"` returns a project-relative `.url` for the image. Embed that URL with descriptive alt text. Verify the published body and that reviewers can open the image. A local file or a link in chat leaves the MR incomplete. Updating the description does not authorize publishing, merging or changing the review state.
