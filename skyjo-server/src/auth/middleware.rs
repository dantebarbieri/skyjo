//! Routes for signed-in people only. Only the old login and Genetic's training have such routes.

use axum::extract::State;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::AppState;
use crate::auth;
use crate::error::ServerError;

/// Resolve the request's Bearer token to a user. With shared accounts enabled
/// the token is an accounts access token and the Skyjo role comes from
/// `skyjo_roles`; otherwise it is a legacy Skyjo JWT.
pub async fn authenticate_request(
    state: &AppState,
    headers: &axum::http::HeaderMap,
) -> Result<auth::AuthUser, ServerError> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or(ServerError::Unauthorized)?;
    match state.persistence.accounts() {
        Some(accounts) => {
            let player = accounts.verify(token)?;
            let permission = state
                .persistence
                .account_role(player.id)
                .await
                .map_err(|e| ServerError::InternalError(e.to_string()))?;
            Ok(auth::AuthUser {
                id: player.id,
                username: player.name.clone(),
                display_name: player.name,
                permission,
            })
        }
        None => auth::validate_access_token(token, &state.jwt_secret),
    }
}

async fn require_permission(
    state: AppState,
    mut req: axum::extract::Request,
    next: Next,
    allowed: fn(auth::PermissionLevel) -> bool,
) -> Response {
    match authenticate_request(&state, req.headers()).await {
        Ok(user) => {
            if !allowed(user.permission) {
                return ServerError::Forbidden.into_response();
            }
            req.extensions_mut().insert(user);
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

/// Middleware that requires a valid JWT with moderator or admin permission.
/// Used to protect genetic mutation endpoints and other privileged routes.
pub async fn require_moderator_middleware(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    require_permission(state, req, next, |p| p != auth::PermissionLevel::User).await
}

/// Middleware that requires a valid JWT (any permission level).
pub async fn require_auth_middleware(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    require_permission(state, req, next, |_| true).await
}

/// Middleware that requires admin permission.
pub async fn require_admin_middleware(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    require_permission(state, req, next, |p| p == auth::PermissionLevel::Admin).await
}

/// Legacy Skyjo account endpoints (`/auth/*`, `/users/me/*`, `/admin/users*`)
/// answer 410 Gone once shared accounts are enabled (design §14).
pub async fn legacy_accounts_gone_middleware(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    if state.persistence.accounts().is_some() {
        return ServerError::Gone.into_response();
    }
    next.run(req).await
}
