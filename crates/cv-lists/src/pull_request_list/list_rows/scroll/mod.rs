//! Where the list's scroll offset goes without the wheel or the bar: J and K scroll the row they
//! move to into view ([`keys`]), and rows that come or go above the screen by themselves move
//! nothing on it ([`anchor`]).

pub(super) mod anchor;
pub(super) mod keys;
