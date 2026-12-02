//! The rate-limit pauses in force, per connection and kind of request
//! ([`review_core::http::rate_limits`], the banner above the page says why and for how long). A
//! request a pause holds back is in flight for as long as the pause lasts, up to an hour, while
//! nothing can happen: what waits for it shows as waiting, which draws no frames, not as under way.
//!
//! Built from the frame's [`Moment`](super::queries::Moment), never read on its own: two reads of
//! the pauses in one frame can straddle the end of one, and the refresh bar would say held while
//! the chip says Checking.

use std::collections::BTreeSet;

use review_core::http::Api;

#[derive(Debug, Default)]
pub(crate) struct Pauses(BTreeSet<(String, Api)>);

impl Pauses {
    /// The pauses of `holds`: connection ids with the kind of request that waits.
    pub(crate) fn of_holds(holds: impl IntoIterator<Item = (String, Api)>) -> Self {
        Self(holds.into_iter().collect())
    }

    /// The connection's requests of `api` wait.
    pub(crate) fn holds(&self, connection_id: &str, api: Api) -> bool {
        self.0.iter().any(|(id, held)| id == connection_id && *held == api)
    }

    /// Some of the connection's requests wait, of either kind.
    pub(crate) fn holds_any(&self, connection_id: &str) -> bool {
        self.0.iter().any(|(id, _)| id == connection_id)
    }

    /// The connection's requests of `api` waiting.
    #[cfg(test)]
    pub(super) fn of_test(connection_id: &str, api: Api) -> Self {
        Self(BTreeSet::from([(connection_id.to_owned(), api)]))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use review_core::WallTime;
    use review_core::http::Api;

    use super::super::queries::Moment;

    /// Pins the conversion the bar reads: the moment's holds become its pauses. The single read a
    /// frame itself is enforced by `Pauses` having no constructor from the services (before, the
    /// bar read them through `Pauses::of` and the chip through `Moment::of`, and at a pause's end
    /// one frame could show the bar held and the chip Checking).
    #[test]
    fn the_bar_and_the_chip_agree_on_a_hold_within_a_frame() {
        let now = WallTime::from_unix_millis(1_700_000_000_000);
        let held = Moment::at(now).holding("gl", Api::GraphQl, Duration::from_secs(300));
        let pauses = held.pauses();
        assert!(pauses.holds("gl", Api::GraphQl), "the bar holds where the chip waits");
        assert!(!pauses.holds("gl", Api::Rest));
        assert!(!pauses.holds_any("gh"));
        assert!(!Moment::at(now).pauses().holds_any("gl"), "no hold, no held bar");
    }
}
