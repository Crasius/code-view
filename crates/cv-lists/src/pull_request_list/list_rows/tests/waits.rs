//! The frame's pauses reach the rows' statuses where a row is painted: the wait for its card's own
//! listing (`StatusRow::waits_for_listing`) reads them there.

use super::*;

/// Review of prl-row-status round b, fix 4: the statuses tests build the row themselves, so
/// nothing pinned that the painted row reads the frame's pauses. A GitLab card previewing known
/// rows, its own REST unit never sent: under a REST pause its painted row does not wait (its
/// status goes out over GraphQL), with no pause it waits for the unit.
#[test]
fn a_painted_row_reads_the_frames_pauses_for_its_wait() {
    let waits = |pauses: Pauses| {
        let card = ConnectionResult::loaded_for_test("gl", ProviderKind::GitLab, vec![row(1)])
            .known_for_test()
            .own_unit_on_first_load_through_for_test(Api::Rest);
        let mut scene = scene(true);
        scene.queries = ConnectionQueries::of_cards_for_test(vec![card]);
        scene.pauses = pauses;
        let mut harness = harness(1300.0, scene);
        harness.run_steps(2);
        let painted = &harness.state().painted.statuses;
        painted.iter().map(|row| row.waits_for_listing).collect::<Vec<_>>()
    };
    assert_eq!(waits(Pauses::of_test("gl", Api::Rest)), [false], "the REST pause holds the unit");
    assert_eq!(waits(Pauses::default()), [true], "no pause: the unit's load follows");
}
