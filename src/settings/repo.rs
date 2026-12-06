//! Settings queries. A missing row means "defaults"; the first PATCH upserts.

use anyhow::Result;
use sqlx::MySqlPool;

use super::types::{Settings, SettingsPatch, SettingsRow};

/// Current settings, or defaults if the user has never saved any.
pub async fn get(pool: &MySqlPool, user_id: &str) -> Result<Settings> {
    let row = sqlx::query_as::<_, SettingsRow>(
        "SELECT timezone, window_start_hour, window_end_hour, \
                min_rest_min, mode, days_per_week, emphasis \
         FROM settings WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(r) => Settings::try_from(r),
        None => Ok(Settings::default()),
    }
}

/// Apply a patch over the current (or default) settings and store the result.
/// Whether the result is valid is the caller's question ([`Settings::problem`]).
pub async fn upsert(pool: &MySqlPool, user_id: &str, p: &SettingsPatch) -> Result<Settings> {
    let s = get(pool, user_id).await?.apply(p);
    put(pool, user_id, s).await
}

/// Store these settings as the user's.
pub async fn put(pool: &MySqlPool, user_id: &str, mut s: Settings) -> Result<Settings> {
    sqlx::query(
        "INSERT INTO settings \
           (user_id, timezone, window_start_hour, window_end_hour, \
            min_rest_min, mode, days_per_week, emphasis, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, NOW()) \
         ON DUPLICATE KEY UPDATE \
           timezone = VALUES(timezone), \
           window_start_hour = VALUES(window_start_hour), \
           window_end_hour = VALUES(window_end_hour), \
           min_rest_min = VALUES(min_rest_min), \
           mode = VALUES(mode), \
           days_per_week = VALUES(days_per_week), \
           emphasis = VALUES(emphasis), \
           updated_at = NOW()",
    )
    .bind(user_id)
    .bind(&s.timezone)
    .bind(s.window_start_hour)
    .bind(s.window_end_hour)
    .bind(s.min_rest_min)
    .bind(s.mode.as_db())
    .bind(s.days_per_week)
    .bind(s.emphasis.map(|r| r.as_db()))
    .execute(pool)
    .await?;
    s.saved = true;
    Ok(s)
}
