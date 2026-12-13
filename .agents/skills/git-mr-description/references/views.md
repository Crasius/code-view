# What will I see or do differently?

Use the project's UI rules to locate the screenshots from the change, including ignored output in the task and main checkouts. Match the files to the render or test that produced them. Inspect them for private data and stale controls. If needed, use the project's capture method with sample data. Keep local outputs out of git.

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

Here the same image anchors both shots. Verify that **Back** restores the gallery's scroll position before claiming it in the opening sentence.

Sometimes one active state answers both questions. Here the editor reveals its save actions after the first edit. Bind `[edit]` to the capture of that state.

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
