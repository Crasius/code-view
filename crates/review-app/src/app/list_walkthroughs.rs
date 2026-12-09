//! Whole-app walkthroughs of the pull request lists, on the existing mock hosts: each child module
//! one concern of the lists' rework. `truth`: every list says how current it is. `one_truth`: a
//! pull request is one row whichever list or page read it. `leaving`: leaving a list page, by any
//! way the route changes, asks the host nothing.
//! `cargo test -p review-app --bin CodeView list_walkthroughs`

mod truth;

mod azure_units;
mod found_units;
mod frames;
mod hosts;
mod hosts_check;
mod leaving;
mod named_interest;
mod one_truth;
mod reviewed_by;
mod scale;
mod unseen_refresh;
