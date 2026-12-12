//! A logged set's fields must fit its exercise's metric — the server-side half
//! of R2-1 (docs/field-test.md): a stale client field must not be able to store
//! "10 reps · 4 kg" against a bodyweight mobility drill.
//!
//! These exercise `NewSet::validate`, which *parses* the body into a `LoggedSet`
//! rather than merely disapproving of it. The distinction is what makes the rule
//! unskippable: `workout::repo::create` accepts only the parsed form, so a future
//! write path cannot forget to ask.

use coach::exercise::types::Metric;
use coach::workout::types::NewSet;
use coach_pacing::domain::ExerciseId;

fn set(reps: Option<i32>, load_kg: Option<f64>, hold_s: Option<i32>) -> NewSet {
    carry(reps, load_kg, hold_s, None)
}

/// The same, for the metric measured in metres.
fn carry(
    reps: Option<i32>,
    load_kg: Option<f64>,
    hold_s: Option<i32>,
    distance_m: Option<i32>,
) -> NewSet {
    NewSet {
        exercise_id: ExerciseId(1),
        reps,
        load_kg,
        hold_s,
        distance_m,
        rpe: None,
        note: None,
        logged_at: None,
        confirm_load: None,
    }
}

#[test]
fn a_bodyweight_drill_takes_no_load() {
    assert!(
        set(Some(10), Some(4.0), None)
            .validate(Metric::Reps)
            .is_err()
    );
    assert!(set(Some(10), None, None).validate(Metric::Reps).is_ok());
}

#[test]
fn a_hold_takes_seconds_not_reps() {
    assert!(set(Some(10), None, None).validate(Metric::Hold).is_err());
    assert!(set(None, None, Some(30)).validate(Metric::Hold).is_ok());
}

#[test]
fn a_weighted_lift_takes_load_and_reps_but_no_clock() {
    assert!(
        set(Some(5), Some(60.0), Some(30))
            .validate(Metric::WeightedReps)
            .is_err()
    );
    assert!(
        set(Some(5), Some(60.0), None)
            .validate(Metric::WeightedReps)
            .is_ok()
    );
}

#[test]
fn a_carry_takes_load_and_seconds_but_no_reps() {
    assert!(
        set(Some(5), Some(24.0), Some(30))
            .validate(Metric::WeightedHold)
            .is_err()
    );
    assert!(
        set(None, Some(24.0), Some(30))
            .validate(Metric::WeightedHold)
            .is_ok()
    );
}

#[test]
fn partial_data_within_the_metric_is_fine() {
    // Logging reps without a load on a weighted lift is honest (e.g. an empty-bar
    // technique set the athlete chose not to weigh) — the metric allows the field,
    // it doesn't demand it.
    assert!(
        set(Some(5), None, None)
            .validate(Metric::WeightedReps)
            .is_ok()
    );
}

// ---- plausibility bounds (R3-1): values must describe something a human did,
// not a fat-fingered 3 530-second farmers walk.

#[test]
fn a_fifty_nine_minute_carry_is_not_a_set() {
    assert!(
        set(None, Some(12.0), Some(3530))
            .validate(Metric::WeightedHold)
            .is_err()
    );
    assert!(
        set(None, Some(12.0), Some(35))
            .validate(Metric::WeightedHold)
            .is_ok()
    );
}

#[test]
fn zero_and_negative_values_are_refused() {
    assert!(set(Some(0), None, None).validate(Metric::Reps).is_err());
    assert!(
        set(Some(5), Some(-2.0), None)
            .validate(Metric::WeightedReps)
            .is_err()
    );
    assert!(set(None, None, Some(0)).validate(Metric::Hold).is_err());
}

#[test]
fn generous_but_finite_ceilings() {
    assert!(set(Some(500), None, None).validate(Metric::Reps).is_err());
    assert!(set(Some(100), None, None).validate(Metric::Reps).is_ok());
    assert!(
        set(Some(5), Some(400.0), None)
            .validate(Metric::WeightedReps)
            .is_err()
    );
    assert!(set(None, None, Some(600)).validate(Metric::Hold).is_ok());
}

#[test]
fn an_out_of_scale_rpe_is_refused() {
    let mut s = set(Some(5), None, None);
    s.rpe = Some(11);
    assert!(s.validate(Metric::Reps).is_err());
    let mut s = set(Some(5), None, None);
    s.rpe = Some(9);
    assert!(s.validate(Metric::Reps).is_ok());
}

// ---- the metre-measured carry ----------------------------------------------

#[test]
fn a_distance_carry_takes_metres_and_a_weight() {
    assert!(
        carry(None, Some(20.0), None, Some(10))
            .validate(Metric::WeightedDistance)
            .is_ok()
    );
    // Its own unit only: seconds belong to the timed carry, reps to neither.
    assert!(
        carry(None, Some(20.0), Some(30), None)
            .validate(Metric::WeightedDistance)
            .is_err()
    );
    assert!(
        carry(Some(10), Some(20.0), None, None)
            .validate(Metric::WeightedDistance)
            .is_err()
    );
}

#[test]
fn metres_belong_to_no_other_metric() {
    for m in [
        Metric::Reps,
        Metric::WeightedReps,
        Metric::Hold,
        Metric::WeightedHold,
    ] {
        assert!(
            carry(Some(8), Some(20.0), Some(30), Some(10))
                .validate(m)
                .is_err(),
            "{m:?} accepted a distance"
        );
    }
}

#[test]
fn a_carry_across_the_county_is_not_a_set() {
    assert!(
        carry(None, Some(20.0), None, Some(5000))
            .validate(Metric::WeightedDistance)
            .is_err()
    );
}

/// A note is stored in a 255-character column: past it the database refuses the
/// row, and a bare 500 reads as "that didn't save" with no reason. Counted in
/// characters, as the column is, so a note in any script gets its full length.
#[test]
fn a_note_fits_its_column_or_is_refused_with_the_reason() {
    let with_note = |n: usize| NewSet {
        note: Some("é".repeat(n)),
        ..set(Some(10), None, None)
    };
    assert!(with_note(255).validate(Metric::Reps).is_ok());
    assert_eq!(
        with_note(256).validate(Metric::Reps).err(),
        Some("a note is at most 255 characters")
    );
}
