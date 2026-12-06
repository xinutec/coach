//! Pacing-settings endpoints.

use axum::Json;
use axum::extract::State;

use crate::error::AppError;
use crate::session::AuthUser;
use crate::settings::repo;
use crate::settings::types::{Settings, SettingsPatch};
use crate::state::AppState;

/// GET /api/settings → current settings (defaults if never saved).
pub async fn get(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<Json<Settings>, AppError> {
    Ok(Json(repo::get(&app.pool, &user.user_id).await?))
}

/// PATCH /api/settings → update any subset of the settings. A result that
/// isn't valid is refused whole, with the reason.
pub async fn patch(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
    Json(body): Json<SettingsPatch>,
) -> Result<Json<Settings>, AppError> {
    let next = repo::get(&app.pool, &user.user_id).await?.apply(&body);
    if let Some(problem) = next.problem() {
        return Err(AppError::BadRequest(problem));
    }
    Ok(Json(repo::put(&app.pool, &user.user_id, next).await?))
}
