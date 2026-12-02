//! Whole-app walkthroughs of the pull request lists, on the existing mock hosts: each child module
//! one concern of the lists' rework. `truth`: every list says how current it is.
//! `cargo test -p review-app --bin CodeView list_walkthroughs`

mod truth;

mod azure_units;
mod hosts;
mod hosts_check;
