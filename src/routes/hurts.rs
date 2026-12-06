//! "This hurts" and "Can't do one yet" on a card, and taking each back.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use coach_pacing::domain::ExerciseId;

use crate::error::AppError;
use crate::exercise::repo as ex_repo;
use crate::pacing::engine::{HURT_REST_DAYS, TOO_HARD_REST_DAYS};
use crate::pacing::hurts::{self, Report};
use crate::session::AuthUser;
use crate::state::AppState;

async fn say(app: &AppState, user: &str, id: i64, report: Report) -> Result<StatusCode, AppError> {
    if ex_repo::get(&app.pool, id).await?.is_none() {
        return Err(AppError::NotFound);
    }
    hurts::record(
        &app.pool,
        user,
        ExerciseId(id),
        report,
        Utc::now().naive_utc(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unsay(
    app: &AppState,
    user: &str,
    id: i64,
    report: Report,
    days: i64,
) -> Result<StatusCode, AppError> {
    let from = Utc::now().naive_utc() - Duration::days(days);
    hurts::take_back(&app.pool, user, ExerciseId(id), report, from).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /api/exercises/{id}/hurts → the movement rests, and the next verdict says so.
pub async fn report(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    say(&app, &user.user_id, id, Report::Hurts).await
}

/// DELETE /api/exercises/{id}/hurts → take back the reports still resting it.
pub async fn take_back(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    unsay(&app, &user.user_id, id, Report::Hurts, HURT_REST_DAYS).await
}

/// POST /api/exercises/{id}/too-hard → the easier rung builds toward it.
pub async fn too_hard(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    say(&app, &user.user_id, id, Report::TooHard).await
}

/// DELETE /api/exercises/{id}/too-hard → take it back.
pub async fn take_back_too_hard(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    unsay(&app, &user.user_id, id, Report::TooHard, TOO_HARD_REST_DAYS).await
}
