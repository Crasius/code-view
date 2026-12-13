# What will I see or do differently?

Look in the project's UI check output, including ignored captures in the task and main checkouts. Match each image to the revision and state that produced it. Open it and check for private data and stale controls. Keep local outputs out of git.

When the live app is unavailable, a component test can supply the view. Render the shipped component with its styles and sample data, then capture that output. Verify behavior separately. A rendered return link alone cannot prove that the selection survives.

Crop to a recognizable landmark and the change. Check labels at phone width and keep the full image accessible. Use product labels in paths and describe the relevant difference in alt text. A generated diagram can explain behavior, but only product captures show the UI.

## One detail in context

Paid invoices now leave the overdue list without a refresh.

Invoices › **Overdue**

A small crop with the status and the affected row can replace two nearly identical screens. Keep enough of the row to identify the invoice. The value of the caption is the event that the still image cannot show.

## Before and after

A redesign is easiest to judge with the same data, theme, viewport and crop at the base and head. Keep an unchanged landmark in both frames.

Two compact controls can fit side by side. This Markdown fragment uses reference labels. Bind them to the uploaded images in the body.

```markdown
The whole card now stops capture.

| Before | After |
|---|---|
| ![Timer above a small square Stop button][old] | ![The same timer inside a highlighted Recording card][new] |
```

For wide screens, stack the shots in reading order with a short caption above each. Keep the originals accessible at full size.

## Entry and result

A new action may have no useful “before”. Two moments from the proposed version can show both discovery and outcome.

```markdown
Photos open full screen without losing your place in the gallery.

**Gallery**

![A lighthouse among the gallery thumbnails][entry]

**Viewer · image 3 of 12**

![The same lighthouse fills the viewer with its caption below][result]
```

Here the same image anchors both shots. Verify that **Back** restores the gallery's scroll position before claiming it in the opening sentence. If the controls already identify each state, let the images stand without captions.

## A workflow with its own decision

Suppose the gallery change also lets photographers edit a caption across several albums. The viewer shots explain navigation. Photographers need to know who will see an edit, when it takes effect and how the product handles a failed save.

```markdown
### Studio · Shared captions

A photo now owns its caption. Editing it once updates every album that contains the photo. The editor lists the affected albums before you publish.

![The lighthouse in the caption editor with its two albums listed][editor]

**Preview** shows the draft in the selected album. Visitors still see the published caption.

**Publish** updates both albums together. If the save fails, both keep the old caption and the draft stays open for another attempt.
```

The photo ties the views together. The text explains the reach of a change and the cost of sharing a caption. If the editor simply opens the same viewer, naming the second entry point can be enough.

## One frame with a choice

Sometimes one active state shows both the edit and the choices it unlocks. Bind `[edit]` to the capture of that state.

```markdown
Copies keep the original photo's **album and rating**.

![Crop handles above Save a copy and Replace][edit]

- **Save a copy** → New photo
- **Replace** → Confirmation → Original overwritten
```

Check the saved copy and the confirmation path separately. Seeing a button proves neither.

## When appearance hides the change

For a keyboard fix, the sentence gives the benefit. The path shows the exact focus order.

Closing the picker keeps keyboard focus in the form.

> **Esc** → **Add member** regains focus → **Tab** → **Save**

A capture of a single state cannot establish focus order, latency or a screen reader announcement. Use observed behavior or identify what remains unverified. If a capture is missing, never publish a placeholder, a mock-up or a stale view as evidence.
