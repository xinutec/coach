//! What a location save may store: text that fits its columns, said with the
//! reason when it doesn't, rather than a database error.

use coach::location::types::{EquipmentOption, NewLocation};

fn home() -> NewLocation {
    NewLocation {
        name: "Home".into(),
        is_default: true,
        room_for_power: true,
        equipment: vec!["resistance_band".into()],
        equipment_options: vec![],
        plates: vec![],
        health_place_id: None,
    }
}

#[test]
fn an_ordinary_location_is_fine() {
    assert_eq!(home().problem(), None);
}

#[test]
fn a_name_is_present_and_fits() {
    for name in ["", "   ", &"x".repeat(129)] {
        let l = NewLocation {
            name: name.to_string(),
            ..home()
        };
        assert!(l.problem().is_some(), "{name:?} was accepted");
    }
    let l = NewLocation {
        name: "é".repeat(128),
        ..home()
    };
    assert_eq!(l.problem(), None);
}

#[test]
fn a_band_label_fits_its_column() {
    let with_label = |label: String| NewLocation {
        equipment_options: vec![EquipmentOption {
            slug: "resistance_band".into(),
            labels: vec![label],
            ..Default::default()
        }],
        ..home()
    };
    assert_eq!(with_label("x".repeat(40)).problem(), None);
    assert!(with_label("x".repeat(41)).problem().is_some());
}
