//! Thin, best-effort client for health-sync's internal API. Coach uses it to
//! (a) list the user's detected places for the location-link picker, (b) find
//! which place the user is in right now, to auto-select a location, and (c) read
//! raw recovery data for the readiness model.
//!
//! It speaks health's `/internal/v1`, in the types `health-api` shares, with a
//! token that names coach; health reads one user's data for it
//! (`Config::health_for`).
//!
//! Every call is best-effort: on any error, timeout, or misconfiguration it
//! returns empty/`None` — a coach request must never fail because health is
//! slow or down. A failure is logged at warn: at debug, months of refused
//! calls once went unseen.

use std::time::Duration;

use chrono::NaiveDate;
use health_api::v1;
use serde::{Deserialize, Serialize};

use crate::config::HealthLink;
use health_api::v1::PlaceId;

/// Venue categories (health's coarse OSM class) that aren't training places, so
/// coach hides them from the link picker. Everything else — leisure (parks,
/// gyms), lodging, unclassified (home/work/named) — is kept.
const NON_TRAINING_CATEGORIES: &[&str] = &["food", "errand", "transport"];

/// A place health has detected for the user, surfaced to the link picker.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct DetectedPlace {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub id: PlaceId,
    pub label: String,
    pub amenity_label: Option<String>,
    /// Whether health considers this a recognisable place (a specific Home/Work
    /// or a mined venue name — not a bare, indistinguishable "Stay"). Defaults
    /// true so an older health that omits the field fails open.
    #[serde(default = "default_true")]
    pub named: bool,
    /// health's coarse venue class ("food", "leisure", "errand", …), or None
    /// when unmined. Coach uses it to drop clearly non-training venues.
    #[serde(default)]
    pub category: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub last_seen_ts: Option<i64>,
}

fn default_true() -> bool {
    true
}

impl DetectedPlace {
    /// Worth offering as a training location: recognisable in a picker, and not
    /// a clearly non-training venue (a restaurant, a shop, a transport hub).
    pub fn is_trainable(&self) -> bool {
        self.named
            && !self
                .category
                .as_deref()
                .is_some_and(|c| NON_TRAINING_CATEGORIES.contains(&c))
    }
}

impl From<v1::Place> for DetectedPlace {
    fn from(p: v1::Place) -> Self {
        DetectedPlace {
            id: p.id,
            label: p.label,
            amenity_label: p.amenity_label,
            named: p.named,
            category: p.category,
            last_seen_ts: p.last_seen_ts,
        }
    }
}

// `Stat` and `Recovery` are pure data the readiness model consumes; they live in
// the `coach-pacing` core and are re-exported here for the fetchers below.
pub use coach_pacing::health::{Recovery, Stat};

/// The same raw recovery *as of* a past day, for the ledger to judge an eased
/// session as eased.
#[derive(Clone, Debug)]
pub struct DayRecovery {
    pub as_of: NaiveDate,
    pub recovery: Recovery,
}

fn stat(s: v1::Stat) -> Stat {
    Stat {
        latest: s.latest,
        mean: s.mean,
        sd: s.sd,
        n: s.n,
    }
}

fn recovery_of(r: v1::Recovery) -> Recovery {
    Recovery {
        sleep_hours: r.sleep_hours,
        hrv: r.hrv.map(stat),
        resting_hr: r.resting_hr.map(stat),
    }
}

const TIMEOUT: Duration = Duration::from_secs(3);

/// The owner's detected places. Empty on any failure.
pub async fn places(http: &reqwest::Client, link: &HealthLink) -> Vec<DetectedPlace> {
    match get::<Vec<v1::Place>>(http, link, v1::PLACES, &[]).await {
        Ok(v) => v.into_iter().map(DetectedPlace::from).collect(),
        Err(e) => {
            tracing::warn!("health places lookup failed: {e:#}");
            Vec::new()
        }
    }
}

/// The id of the place the owner is in now, or `None` (also on any failure).
pub async fn current_place(http: &reqwest::Client, link: &HealthLink) -> Option<PlaceId> {
    match get::<Option<v1::CurrentPlace>>(http, link, v1::PLACE_NOW, &[]).await {
        Ok(v) => v.map(|p| p.id),
        Err(e) => {
            tracing::warn!("health current-place lookup failed: {e:#}");
            None
        }
    }
}

/// The owner's raw recovery as of each day in `from..=to`, oldest first. Empty
/// on any failure — the ledger then judges those days as full-effort.
pub async fn recovery_history(
    http: &reqwest::Client,
    link: &HealthLink,
    from: NaiveDate,
    to: NaiveDate,
) -> Vec<DayRecovery> {
    let range = [("from", from.to_string()), ("to", to.to_string())];
    match get::<Vec<v1::Recovery>>(http, link, v1::RECOVERY_HISTORY, &range).await {
        Ok(v) => v
            .into_iter()
            .filter_map(|r| {
                let as_of = NaiveDate::parse_from_str(&r.as_of, "%Y-%m-%d").ok()?;
                Some(DayRecovery {
                    as_of,
                    recovery: recovery_of(r),
                })
            })
            .collect(),
        Err(e) => {
            tracing::warn!("health recovery history lookup failed: {e:#}");
            Vec::new()
        }
    }
}

/// The owner's raw recovery this morning, or `None` (also on any failure).
pub async fn recovery(http: &reqwest::Client, link: &HealthLink) -> Option<Recovery> {
    match get::<v1::Recovery>(http, link, v1::RECOVERY, &[]).await {
        Ok(v) => Some(recovery_of(v)),
        Err(e) => {
            tracing::warn!("health recovery lookup failed: {e:#}");
            None
        }
    }
}

async fn get<T: for<'de> Deserialize<'de>>(
    http: &reqwest::Client,
    link: &HealthLink,
    path: &str,
    query: &[(&str, String)],
) -> anyhow::Result<T> {
    let mut url = url::Url::parse(&format!("{}{path}", link.url))?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    let resp = http
        .get(url)
        .header(v1::TOKEN_HEADER, &link.token)
        .timeout(TIMEOUT)
        .send()
        .await?
        .error_for_status()?;
    Ok(resp.json::<T>().await?)
}
