//! The text area height the user dragged a resizable composer to: `PaneSizes::description_editor`.
//! The app publishes the saved height into egui's temp data before the page draws; a resizable
//! composer reads it, and its grip holds the height it is dragged to and marks it when the drag
//! ends. After the page the app takes a marked height into the settings and saves it, as with the
//! editor choice (`preference`). `None` is the default: the text area grows with its text.

use egui::{Context, Id};

const STORE_ID: &str = "composer_height";

/// A height the grip chose, to be saved: `None` lets the text area grow with its text again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChosenHeight(pub Option<f32>);

#[derive(Clone, Copy, Default)]
struct Shared {
    /// What the settings hold, published each frame.
    saved: Option<f32>,
    /// The grip's height while it is dragged, until the app took it; wins over `saved`.
    dragged: Option<ChosenHeight>,
    /// The drag ended or reset since the app last took the height.
    is_chosen: bool,
}

fn id() -> Id {
    Id::unique(STORE_ID)
}

/// Hands the saved height to this frame's composers; call before they draw.
pub fn publish(ctx: &Context, height: Option<f32>) {
    ctx.data_mut(|data| data.get_temp_mut_or_default::<Shared>(id()).saved = height);
}

/// The height a grip chose since the last call, to be saved; call after the composers drew.
pub fn take_chosen(ctx: &Context) -> Option<ChosenHeight> {
    ctx.data_mut(|data| {
        let shared = data.get_temp_mut_or_default::<Shared>(id());
        if !shared.is_chosen {
            return None;
        }
        shared.is_chosen = false;
        shared.dragged.take()
    })
}

/// The height a resizable text area shows: `None` grows with the text.
pub(crate) fn current(ctx: &Context) -> Option<f32> {
    let shared = ctx.data(|data| data.get_temp::<Shared>(id())).unwrap_or_default();
    shared.dragged.map_or(shared.saved, |chosen| chosen.0)
}

/// Holds `height` while the grip moves; `is_done` marks it for the app to save.
pub(crate) fn set(ctx: &Context, height: Option<f32>, is_done: bool) {
    ctx.data_mut(|data| {
        let shared = data.get_temp_mut_or_default::<Shared>(id());
        shared.dragged = Some(ChosenHeight(height));
        shared.is_chosen |= is_done;
    });
}
