//! Per-user coach settings: the nudge window + the dynamic-engine knobs (mode +
//! light dials). Enum columns follow the coach convention — read as `String`
//! into `SettingsRow`, converted to typed enums (sqlx won't decode MySQL ENUM).

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::muscle::types::Region;

// `Mode` lives in the pure `coach-pacing` core (the engine optimises for it);
// re-exported for the DB row below.
pub use coach_pacing::domain::Mode;

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Settings {
    pub timezone: String,
    pub window_start_hour: i32,
    /// Coach nudges inside `[start, end)`; after `end` it goes quiet and rolls what's
    /// left to tomorrow. Logging is open any time.
    pub window_end_hour: i32,
    pub min_rest_min: i32,
    /// The active coach mode.
    pub mode: Mode,
    /// Roughly how many days a week you train — scales the weekly volume budget.
    pub days_per_week: i32,
    /// Optional region to bias volume toward; `null` = no emphasis.
    pub emphasis: Option<Region>,
    /// Whether these were ever saved. `false` is the defaults, so the client can
    /// set the phone's own timezone on first use.
    pub saved: bool,
}

impl Settings {
    /// These settings with a patch applied: present fields replace, absent ones stay.
    pub fn apply(mut self, p: &SettingsPatch) -> Self {
        if let Some(v) = &p.timezone {
            self.timezone.clone_from(v);
        }
        if let Some(v) = p.window_start_hour {
            self.window_start_hour = v;
        }
        if let Some(v) = p.window_end_hour {
            self.window_end_hour = v;
        }
        if let Some(v) = p.min_rest_min {
            self.min_rest_min = v;
        }
        if let Some(v) = p.mode {
            self.mode = v;
        }
        if let Some(v) = p.days_per_week {
            self.days_per_week = v;
        }
        if let Some(v) = p.emphasis {
            self.emphasis = v; // double-option: present → set (a region or null)
        }
        self
    }

    /// What makes these unsavable, said to the athlete, or `None`. An unknown
    /// timezone would otherwise be read as London without a word.
    pub fn problem(&self) -> Option<String> {
        if self.timezone.parse::<chrono_tz::Tz>().is_err() {
            return Some(format!(
                "\"{}\" isn't a timezone I know. Pick one from the list.",
                self.timezone
            ));
        }
        if !(0..=23).contains(&self.window_start_hour)
            || !(1..=24).contains(&self.window_end_hour)
            || self.window_start_hour >= self.window_end_hour
        {
            return Some("The window has to start before it ends, between 0 and 24.".into());
        }
        if !(1..=7).contains(&self.days_per_week) {
            return Some("Days per week is between 1 and 7.".into());
        }
        if self.min_rest_min < 0 {
            return Some("The rest between nudges can't be negative.".into());
        }
        None
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            timezone: "Europe/London".to_string(),
            window_start_hour: 8,
            window_end_hour: 21,
            min_rest_min: 20,
            mode: Mode::default(),
            days_per_week: 4,
            emphasis: None,
            saved: false,
        }
    }
}

/// DB row shape (enum columns as raw strings), converted to [`Settings`].
#[derive(sqlx::FromRow)]
pub(crate) struct SettingsRow {
    pub timezone: String,
    pub window_start_hour: i32,
    pub window_end_hour: i32,
    pub min_rest_min: i32,
    pub mode: String,
    pub days_per_week: i32,
    pub emphasis: Option<String>,
}

impl TryFrom<SettingsRow> for Settings {
    type Error = anyhow::Error;
    fn try_from(r: SettingsRow) -> Result<Self> {
        Ok(Settings {
            timezone: r.timezone,
            window_start_hour: r.window_start_hour,
            window_end_hour: r.window_end_hour,
            min_rest_min: r.min_rest_min,
            mode: Mode::from_db(&r.mode).ok_or_else(|| anyhow!("unknown mode {:?}", r.mode))?,
            days_per_week: r.days_per_week,
            emphasis: r
                .emphasis
                .as_deref()
                .map(|e| Region::from_db(e).ok_or_else(|| anyhow!("unknown emphasis {e:?}")))
                .transpose()?,
            saved: true,
        })
    }
}

/// Body for PATCH /api/settings. Only present fields are written; `emphasis`
/// uses double-option so an explicit `null` clears it.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct SettingsPatch {
    pub timezone: Option<String>,
    pub window_start_hour: Option<i32>,
    pub window_end_hour: Option<i32>,
    pub min_rest_min: Option<i32>,
    pub mode: Option<Mode>,
    pub days_per_week: Option<i32>,
    #[serde(default, deserialize_with = "double_option")]
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub emphasis: Option<Option<Region>>,
}

/// Absent → leave unchanged; `null` → clear; value → set.
fn double_option<'de, T, D>(de: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::deserialize(de)?))
}
