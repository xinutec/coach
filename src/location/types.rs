//! Location wire types. `equipment` is the set of equipment slugs available at
//! the location (the frontend has the full catalog from /api/equipment).

use health_api::v1::PlaceId;
use serde::{Deserialize, Deserializer, Serialize};

/// A row in `locations`: its own type, so it cannot be passed where another
/// number is meant. A plain number in SQL, URLs and JSON.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, sqlx::Type, Serialize, Deserialize,
)]
#[sqlx(transparent)]
pub struct LocationId(pub i64);

impl std::fmt::Display for LocationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Distinguish an absent field from an explicit `null` in a PATCH body: absent →
/// `None` (leave unchanged), `null` → `Some(None)` (clear), value → `Some(Some)`.
fn double_option<'de, T, D>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Some(Option::deserialize(de)?))
}

/// Per-equipment specifics at a location: which discrete weights (fixed free
/// weights), named variants (bands), or bar/handle you own. Plates live on
/// `Location` (they may be shared across bars). All-empty = no specifics given.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct EquipmentOption {
    pub slug: String,
    /// Discrete weights owned (kg) — coach snaps load suggestions to these.
    /// For fixed free weights (dumbbell, kettlebell).
    pub weights: Vec<f64>,
    /// How many of each weight in `weights` you own (same order). A movement that
    /// uses two dumbbells can't be built from a weight you own one of. Missing or
    /// short → "plenty", which is what a gym rack is.
    #[serde(default)]
    pub weight_qty: Vec<u32>,
    /// Named variants owned (e.g. band tensions) — informational.
    pub labels: Vec<String>,
    /// A loadable bar or dumbbell handle's own weight (kg) — the load floor.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub bar_kg: Option<f64>,
    /// How many of that bar/handle you own. A both-arms dumbbell press needs two.
    /// `None` = plenty.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub bar_qty: Option<u32>,
    /// How many discs fit on one sleeve. `None` = as many as you own.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub plate_slots: Option<u32>,
}

/// A plate you own at a location. `equipment` names the kit it fits — `None` is
/// the shared pool every loadable bar here draws from (Olympic discs go on the
/// barbell *and* the trap bar), while a value pins it to one piece of kit (a
/// dumbbell handle's small discs will not go on a barbell). `qty` is how many
/// discs you have: `None` = plenty (a gym rack), otherwise only pairs
/// (`qty / 2`) can be loaded, since plates go on both ends or not at all.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Plate {
    #[serde(default)]
    pub equipment: Option<String>,
    pub load_kg: f64,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub qty: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Location {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub id: LocationId,
    pub name: String,
    pub is_default: bool,
    /// Room here to jump or throw; without it the coach offers no power work.
    pub room_for_power: bool,
    pub equipment: Vec<String>,
    /// Specifics for equipment that has them (weights/band variants/bar weight).
    /// Only equipment with at least one option appears here.
    pub equipment_options: Vec<EquipmentOption>,
    /// Plates available at this location.
    pub plates: Vec<Plate>,
    /// health-sync focus_place this location is linked to (for auto-select), if any.
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub health_place_id: Option<PlaceId>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct LocationRow {
    pub id: LocationId,
    pub name: String,
    pub is_default: bool,
    pub room_for_power: bool,
    pub equipment_csv: Option<String>,
    pub health_place_id: Option<PlaceId>,
}

impl From<LocationRow> for Location {
    fn from(r: LocationRow) -> Self {
        Location {
            id: r.id,
            name: r.name,
            is_default: r.is_default,
            room_for_power: r.room_for_power,
            equipment: r
                .equipment_csv
                .filter(|s| !s.is_empty())
                .map(|s| s.split(',').map(str::to_string).collect())
                .unwrap_or_default(),
            equipment_options: Vec::new(), // filled by the repo (separate query)
            plates: Vec::new(),            // filled by the repo (separate query)
            health_place_id: r.health_place_id,
        }
    }
}

/// Which of the user's locations they're currently at (resolved from health's
/// detected current place), or none.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct CurrentLocation {
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub location_id: Option<LocationId>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct NewLocation {
    pub name: String,
    #[serde(default)]
    pub is_default: bool,
    /// Absent means room, as most places to train have it.
    #[serde(default = "room_by_default")]
    pub room_for_power: bool,
    #[serde(default)]
    pub equipment: Vec<String>,
    #[serde(default)]
    pub equipment_options: Vec<EquipmentOption>,
    #[serde(default)]
    pub plates: Vec<Plate>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub health_place_id: Option<PlaceId>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct LocationPatch {
    pub name: Option<String>,
    pub is_default: Option<bool>,
    pub room_for_power: Option<bool>,
    /// When present, replaces the whole equipment set.
    pub equipment: Option<Vec<String>>,
    /// When present, replaces all per-equipment specifics (weights/band variants).
    pub equipment_options: Option<Vec<EquipmentOption>>,
    /// When present, replaces the location's plate set.
    pub plates: Option<Vec<Plate>>,
    /// Link to a health focus_place: absent → unchanged, `null` → unlink, id → link.
    #[serde(default, deserialize_with = "double_option")]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub health_place_id: Option<Option<PlaceId>>,
}

fn room_by_default() -> bool {
    true
}

/// The longest name `locations.name` holds, in characters.
const NAME_MAX: usize = 128;
/// The longest band label `location_equipment_option.label` holds.
const LABEL_MAX: usize = 40;

/// What makes a name unstorable, said to the athlete, or `None`.
fn name_problem(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some("A location needs a name.".into());
    }
    (name.chars().count() > NAME_MAX)
        .then(|| format!("A location name is at most {NAME_MAX} characters."))
}

/// The same for the kit's specifics: a band label longer than its column holds.
fn options_problem(options: &[EquipmentOption]) -> Option<String> {
    options
        .iter()
        .flat_map(|o| &o.labels)
        .any(|l| l.chars().count() > LABEL_MAX)
        .then(|| format!("A band name is at most {LABEL_MAX} characters."))
}

impl NewLocation {
    /// What makes this unstorable, or `None`: text past what its column holds would
    /// otherwise reach the database and come back as a bare error.
    pub fn problem(&self) -> Option<String> {
        name_problem(&self.name).or_else(|| options_problem(&self.equipment_options))
    }
}

impl LocationPatch {
    /// The same check, for the fields this patch carries.
    pub fn problem(&self) -> Option<String> {
        self.name
            .as_deref()
            .and_then(name_problem)
            .or_else(|| self.equipment_options.as_deref().and_then(options_problem))
    }
}
