//! What a settings save may store: a timezone the engine can read, and a window
//! and week that describe real hours and days.

use coach::settings::types::{Settings, SettingsPatch};

fn patch() -> SettingsPatch {
    SettingsPatch {
        timezone: None,
        window_start_hour: None,
        window_end_hour: None,
        min_rest_min: None,
        mode: None,
        days_per_week: None,
        emphasis: None,
    }
}

fn applied(p: SettingsPatch) -> Settings {
    Settings::default().apply(&p)
}

#[test]
fn the_defaults_are_valid() {
    assert_eq!(Settings::default().problem(), None);
}

/// An unknown zone used to be stored and then silently read as London.
#[test]
fn a_timezone_must_be_a_real_zone() {
    for bad in ["Amsterdam", "europe/amsterdam", "", "CET+1"] {
        let s = applied(SettingsPatch {
            timezone: Some(bad.into()),
            ..patch()
        });
        assert!(s.problem().is_some(), "{bad:?} was accepted");
    }
    let s = applied(SettingsPatch {
        timezone: Some("America/New_York".into()),
        ..patch()
    });
    assert_eq!(s.problem(), None);
}

#[test]
fn the_window_is_a_span_of_real_hours() {
    for (start, end) in [(21, 8), (8, 8), (-1, 10), (8, 25)] {
        let s = applied(SettingsPatch {
            window_start_hour: Some(start),
            window_end_hour: Some(end),
            ..patch()
        });
        assert!(s.problem().is_some(), "{start}–{end} was accepted");
    }
    let s = applied(SettingsPatch {
        window_start_hour: Some(0),
        window_end_hour: Some(24),
        ..patch()
    });
    assert_eq!(s.problem(), None);
}

#[test]
fn a_week_has_one_to_seven_training_days() {
    for days in [0, 8, -3] {
        let s = applied(SettingsPatch {
            days_per_week: Some(days),
            ..patch()
        });
        assert!(s.problem().is_some(), "{days} days was accepted");
    }
}

#[test]
fn a_rest_between_nudges_is_not_negative() {
    let s = applied(SettingsPatch {
        min_rest_min: Some(-5),
        ..patch()
    });
    assert!(s.problem().is_some());
}

/// The client sets the phone's timezone on first use, which needs to know that
/// nothing has been saved yet.
#[test]
fn defaults_say_they_were_never_saved() {
    assert!(!Settings::default().saved);
}
