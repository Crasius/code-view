---
paths:
  - "crates/**/*.rs"
---

# egui desktop UI

The window, data root and instance rules of rule `desktop` apply too. This rule covers the egui code.

## Crate and window
- eframe without default features, with the glow renderer, AccessKit, the default fonts and the clipboard; egui
  with the default fonts; `egui_kittest` as a dev-dependency. On Linux the app adds winit's Wayland and X11
  backends as a target-specific eframe feature; both load their system libraries at run time.
- `main` only opens the window. State and drawing live in an app type whose drawing function takes `&mut Ui`,
  so kittest drives it without a window. The window has a minimum size; outside tests the Windows build opens
  no console window.
- `clippy.toml` also bans `Ui::put` and `Ui::scope_builder` (see Layout) and `Instant::now` and `SystemTime::now`:
  time comes from the injectable clock (rule `rust-tests`), whose implementation carries the one `expect`.

## Update path
- `ui()` runs on the UI thread for every repainted frame. Nothing there blocks or grows with the data size except
  drawing the visible rows: no disk, network, decode or child process; `clippy.toml` bans the blocking calls.
- Background work runs on a worker. It stores its result first, then wakes the UI once with `request_repaint`.
  Nothing polls.
- Never call `ctx.request_repaint()` unconditionally. Timers and playback use `request_repaint_after`. Idle means
  no frames. Why: an unconditional repaint turns zero idle CPU into a busy loop at the display rate.
- Long lists build only the rows in view (`ScrollArea::show_rows` or `show_viewport`).
- Derived data (galleys, thumbnails, layouts) is cached by a content key, with a size limit and an eviction rule
  in the module doc. A cache of galleys drops them when egui rebuilds the font atlas.
- Nothing in egui temp data holds a strong `Context`; it holds a `Weak` or an id.

## Layout and spacing
- Colours, sizes, spacing and fonts come from one theme module. Feature code never uses raw values; a missing
  token goes into the theme first. Both palettes get every new colour.
- Space is generous: padding at every edge, clear gaps between rows and sections. Layouts fill the window;
  no fixed page width that leaves an empty band.
- Never draw into already-allocated space with `Ui::put` or `Ui::scope_builder`: egui moves the cursor back and
  pulls the next row up into it. Drawing goes into an allocated rect through a helper of the project.
- A multi-line block is centred in a row by a measured height, never with `ui.vertical` inside a centered row.
- Rows lay out their trailing parts (badges, buttons, durations) first and elide the leading text into the rest,
  with a tooltip that shows the full text. Nothing clips or overlaps at the smallest window size.
- No shifts: a skeleton has the final geometry, a control that may be inactive stays visible and disabled, a
  scrolling page reserves its scroll-bar gutter, a background refresh never moves the scroll position.
- Popups and menus size from this frame's content and open at their final place, inside the window.
- Fonts are bundled, so layout and tests are the same on every machine. Icons come from one icon set, never emoji.

## Behaviour proof: kittest
- Every UI change gets or updates a kittest test that drives the real drawing function through the AccessKit tree
  (`Harness::new_ui_state`, `get_by_label`, clicks through `cv_testkit::Clicks`, rule `testing`, Walkthroughs) and
  asserts state, focus or geometry, never pixels.
- A test for an owner-reported bug follows the owner's path with pointer and key events, not a pushed action.
- A test steps the harness after an event woke the UI (a repaint request, a worker's done signal), never a fixed
  number of frames (rule `rust-tests`, Time and waits).
- Single-key shortcuts fire only with no modifier held and while no text field has focus; a test types the key
  into a field and asserts that nothing else happened.

## Look proof: screenshots
- A new screen or redesign starts from a design board the owner accepted and matches it in offscreen screenshots of
  the kittest harness (a renderer feature of `egui_kittest`, written to `tmp/`) at the smallest and a large window
  size, in both palettes.
- Any change to layout, alignment or size: offscreen screenshots of the touched screen in `tmp/` were looked at before the report. They prove the look only; the kittest assertions stay the proof of behaviour.
- Never capture the owner's screen or windows. The owner judges the shipped build; the report says what changed and where.

## Start in the background
- A start by an agent or a script never takes the owner's focus: `--background` opens the window with
  `ViewportBuilder::with_active(false)`, behind the foreground window. A test asserts the inactive viewport.
- It starts detached from the agent's session, so the program outlives the agent, and only that process id is stopped.
- Never start anything that plays on the real audio device or opens a window on the owner's desktop in a test.
