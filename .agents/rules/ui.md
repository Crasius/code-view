---
paths:
  - "crates/review-app/src/**"
  - "crates/review-app/assets/**"
  - "crates/cv-*/src/**"
  - "crates/cv-base/assets/**"
---

# UI: egui, theme, messages

The app is egui, but it must feel like a fluid modern web app, not like a "native Rust" tool. The diff viewer comes first: fast, readable, syntax colours per language. Rule `egui` holds the general egui rules (update path, layout, kittest, look proof, background start); this rule holds what is particular to this app.

## Design
- A new screen or a redesign: the harness design skills first (direction, build, review, in that order).
- Keep the existing design system; extend it, replace it only when the owner asks.

## Theme and widgets
- Colours, sizes, spacing, motion and fonts come from `cv_base::theme` (`palette`, `style`, `motion`, `fonts`, `syntax`). Features never use raw colours, sizes or font names. A missing token goes into the theme first.
- Both palettes (`Palette::LIGHT`, `Palette::DARK`) get every new colour. Text contrast is at least 4.5:1 on its fill.
- Icons come from the bundled Phosphor fonts through `cv_base::theme::icons`. No emoji as icons.
- Reuse `cv-widgets` (buttons, rows, tabs, states, skeleton, splitter, badges, elide, ...) before you write a new one. A pattern used twice becomes a widget.
- Motion goes through `cv_base::theme::motion` and respects the system's reduced-motion setting.
- A scroll area whose offset the app places (a jump to a line, a restored position) goes through `cv_widgets::scroll::placed`, because egui measures the area's end from last frame's content and would spring an offset past it back; its regression tests are in `cv-widgets` (`scroll.rs`).

## Messages and states
- No dead ends. Every hint, error and empty state carries the direct action: "Open on GitHub/GitLab/Azure DevOps" with the exact URL, Retry, Refresh, or "Add token"/"Fix token" into the setup at the right step. Name the platform concretely.
- Loading shows the final layout (skeletons) so nothing jumps when data arrives. A note that appears later must not push content that is already visible.
- The same rule holds for reports to the owner: give the exact URL, not "open it on the platform".

## Checks the app already has
- Small and large windows: `crates/review-app/src/app/layout_audit_walkthrough.rs` and `app/clip_check.rs` assert that text elides and nothing clips or overlaps.
- Zoom levels other than 100 %: `crates/cv-shell/src/zoom.rs`.
- Frame cost on large pull requests: the frame statistics (Ctrl+Shift+F); no per-frame allocation or layout of the whole diff.
- A claim about alignment, size or spacing is visual: look at the rendered result before you report it (rule `egui`, Look proof). The owner judges the shipped build; tell them what changed and where to find it.
