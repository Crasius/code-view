//! How current a row or a card is, as marks that take no room: a row's left edge ([`edge`]) and a
//! card's refresh bar ([`refresh_bar`]), which draw their light and dots alike ([`light`]).

pub(super) mod edge;
mod light;
pub(super) mod refresh_bar;
