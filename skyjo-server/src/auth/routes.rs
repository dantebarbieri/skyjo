//! Skyjo's own login, registration, settings and admin page. Off unless `SKYJO_LEGACY_LOGIN` is set.

use axum::Router;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get, patch, post};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::auth::middleware::{
    legacy_accounts_gone_middleware, require_admin_middleware, require_auth_middleware,
};
use crate::auth::{self, AuthUser, PermissionLevel};
use crate::error::ServerError;
use crate::features::{self, Features};

pub fn routes(app_state: &AppState, features: Features) -> Router<AppState> {
    // Admin routes (require admin auth)
    let admin_routes = Router::new()
        .route("/admin/users", get(admin_list_users))
        .route("/admin/users", post(admin_create_user))
        .route(
            "/admin/users/{id}/permission",
            patch(admin_update_permission),
        )
        .route("/admin/users/{id}", delete(admin_delete_user))
        // Legacy user management retires with shared accounts (§14).
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            legacy_accounts_gone_middleware,
        ))
        .route("/admin/settings", get(admin_get_settings))
        .route("/admin/settings", patch(admin_update_settings))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            require_admin_middleware,
        ));

    // Authenticated user routes
    let user_routes = Router::new()
        .route("/users/me/password", patch(update_my_password))
        .route("/users/me/display-name", patch(update_my_display_name))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            require_auth_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            legacy_accounts_gone_middleware,
        ));

    // Auth routes (public)
    let auth_routes = Router::new()
        .route("/auth/login", post(auth_login))
        .route("/auth/refresh", post(auth_refresh))
        .route("/auth/logout", post(auth_logout))
        .route("/auth/setup-status", get(auth_setup_status))
        .route("/auth/setup", post(auth_setup))
        .route("/auth/register", post(auth_register))
        .route(
            "/auth/me",
            get(auth_me).layer(axum::middleware::from_fn_with_state(
                app_state.clone(),
                require_auth_middleware,
            )),
        )
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            legacy_accounts_gone_middleware,
        ));
    Router::new()
        .merge(admin_routes)
        .merge(user_routes)
        .merge(auth_routes)
        .layer(axum::middleware::from_fn_with_state(
            (features.legacy_login, ServerError::Gone),
            features::gone_unless,
        ))
}

// --- Auth Handlers ---

#[derive(Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Serialize)]
struct LoginResponse {
    access_token: String,
    user: UserInfo,
}

#[derive(Serialize)]
struct UserInfo {
    id: String,
    username: String,
    display_name: String,
    permission: PermissionLevel,
}

impl From<&auth::User> for UserInfo {
    fn from(u: &auth::User) -> Self {
        Self {
            id: u.id.to_string(),
            username: u.username.clone(),
            display_name: u.display_name.clone(),
            permission: u.permission_level,
        }
    }
}

/// Build a Set-Cookie value for the refresh token.
/// Omits `Secure` flag when not behind HTTPS to support plain HTTP dev/docker setups.
fn refresh_cookie(token: &str, max_age_secs: i64, secure: bool) -> String {
    let secure_flag = if secure { " Secure;" } else { "" };
    format!(
        "refresh_token={token}; HttpOnly;{secure_flag} SameSite=Strict; Path=/api/auth; Max-Age={max_age_secs}"
    )
}

fn clear_refresh_cookie(secure: bool) -> String {
    let secure_flag = if secure { " Secure;" } else { "" };
    format!("refresh_token=; HttpOnly;{secure_flag} SameSite=Strict; Path=/api/auth; Max-Age=0")
}

/// Check if the request was forwarded over HTTPS.
fn is_secure_request(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|proto| proto.eq_ignore_ascii_case("https"))
}

async fn auth_login(
    State(state): State<AppState>,
    req_headers: axum::http::HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Response, ServerError> {
    let user = auth::find_user_by_username(state.persistence.pool(), &req.username)
        .await?
        .ok_or(ServerError::Unauthorized)?;

    if !auth::verify_password(&req.password, &user.password_hash)? {
        return Err(ServerError::Unauthorized);
    }

    let access_token = auth::create_access_token(&user, &state.jwt_secret)?;

    // Create refresh token
    let refresh_token = auth::generate_refresh_token();
    let token_hash = auth::hash_refresh_token(&refresh_token);
    let expires_at = auth::refresh_token_expiry();
    auth::store_refresh_token(state.persistence.pool(), user.id, &token_hash, expires_at).await?;

    let body = LoginResponse {
        access_token,
        user: UserInfo::from(&user),
    };

    let secure = is_secure_request(&req_headers);
    let mut response = Json(body).into_response();
    let cookie = refresh_cookie(&refresh_token, 7 * 24 * 60 * 60, secure);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(response)
}

async fn auth_refresh(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ServerError> {
    // Extract refresh token from cookie
    let cookie_header = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let refresh_token = cookie_header
        .split(';')
        .filter_map(|c| {
            let c = c.trim();
            c.strip_prefix("refresh_token=")
        })
        .next()
        .ok_or(ServerError::Unauthorized)?;

    let token_hash = auth::hash_refresh_token(refresh_token);

    let user_id = auth::validate_refresh_token(state.persistence.pool(), &token_hash)
        .await?
        .ok_or(ServerError::Unauthorized)?;

    // Revoke old refresh token
    auth::revoke_refresh_token(state.persistence.pool(), &token_hash).await?;

    let user = auth::find_user_by_id(state.persistence.pool(), user_id)
        .await?
        .ok_or(ServerError::Unauthorized)?;

    let access_token = auth::create_access_token(&user, &state.jwt_secret)?;

    // Issue new refresh token (rotation)
    let new_refresh_token = auth::generate_refresh_token();
    let new_token_hash = auth::hash_refresh_token(&new_refresh_token);
    let expires_at = auth::refresh_token_expiry();
    auth::store_refresh_token(
        state.persistence.pool(),
        user.id,
        &new_token_hash,
        expires_at,
    )
    .await?;

    let body = LoginResponse {
        access_token,
        user: UserInfo::from(&user),
    };

    let mut response = Json(body).into_response();
    let secure = is_secure_request(&headers);
    let cookie = refresh_cookie(&new_refresh_token, 7 * 24 * 60 * 60, secure);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(response)
}

async fn auth_logout(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ServerError> {
    let cookie_header = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if let Some(refresh_token) = cookie_header
        .split(';')
        .filter_map(|c| {
            let c = c.trim();
            c.strip_prefix("refresh_token=")
        })
        .next()
    {
        let token_hash = auth::hash_refresh_token(refresh_token);
        auth::revoke_refresh_token(state.persistence.pool(), &token_hash).await?;
    }

    let secure = is_secure_request(&headers);
    let mut response = Json(serde_json::json!({"ok": true})).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&clear_refresh_cookie(secure)).unwrap(),
    );
    Ok(response)
}

async fn auth_me(Extension(user): Extension<AuthUser>) -> Json<UserInfo> {
    Json(UserInfo {
        id: user.id.to_string(),
        username: user.username,
        display_name: user.display_name,
        permission: user.permission,
    })
}

// --- Setup Handlers ---

#[derive(Serialize)]
struct SetupStatus {
    needs_setup: bool,
    registration_enabled: bool,
}

async fn auth_setup_status(
    State(state): State<AppState>,
) -> Result<Json<SetupStatus>, ServerError> {
    let count = auth::user_count(state.persistence.pool()).await?;
    let reg = auth::get_app_setting(state.persistence.pool(), "registration_enabled")
        .await?
        .unwrap_or_else(|| "false".to_string());
    Ok(Json(SetupStatus {
        needs_setup: count == 0,
        registration_enabled: reg == "true",
    }))
}

#[derive(Deserialize)]
struct SetupRequest {
    username: String,
    password: String,
    confirm_password: String,
    display_name: Option<String>,
}

async fn auth_setup(
    State(state): State<AppState>,
    req_headers: axum::http::HeaderMap,
    Json(req): Json<SetupRequest>,
) -> Result<Response, ServerError> {
    // Only allow setup when no users exist
    let count = auth::user_count(state.persistence.pool()).await?;
    if count > 0 {
        return Err(ServerError::InvalidAction(
            "Setup already completed — an admin account exists".to_string(),
        ));
    }

    let username = req.username.trim().to_string();
    if username.is_empty() {
        return Err(ServerError::InvalidAction(
            "Username cannot be empty".to_string(),
        ));
    }
    if req.password.len() < 8 {
        return Err(ServerError::InvalidAction(
            "Password must be at least 8 characters".to_string(),
        ));
    }
    if req.password != req.confirm_password {
        return Err(ServerError::InvalidAction(
            "Passwords do not match".to_string(),
        ));
    }

    let display_name = req
        .display_name
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| username.clone());

    let user = auth::create_user(
        state.persistence.pool(),
        &username,
        &req.password,
        &display_name,
        PermissionLevel::Admin,
    )
    .await?;

    tracing::info!("Setup complete: created admin account '{}'", user.username);

    // Auto-login the new admin
    let access_token = auth::create_access_token(&user, &state.jwt_secret)?;
    let refresh_token = auth::generate_refresh_token();
    let token_hash = auth::hash_refresh_token(&refresh_token);
    let expires_at = auth::refresh_token_expiry();
    auth::store_refresh_token(state.persistence.pool(), user.id, &token_hash, expires_at).await?;

    let body = LoginResponse {
        access_token,
        user: UserInfo::from(&user),
    };

    let secure = is_secure_request(&req_headers);
    let mut response = Json(body).into_response();
    let cookie = refresh_cookie(&refresh_token, 7 * 24 * 60 * 60, secure);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(response)
}

#[derive(Deserialize)]
struct RegisterRequest {
    username: String,
    password: String,
    confirm_password: String,
    display_name: Option<String>,
}

async fn auth_register(
    State(state): State<AppState>,
    req_headers: axum::http::HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Result<Response, ServerError> {
    // Check if registration is enabled
    let reg = auth::get_app_setting(state.persistence.pool(), "registration_enabled")
        .await?
        .unwrap_or_else(|| "false".to_string());
    if reg != "true" {
        return Err(ServerError::Forbidden);
    }

    let username = req.username.trim().to_string();
    if username.is_empty() {
        return Err(ServerError::InvalidAction(
            "Username cannot be empty".to_string(),
        ));
    }
    if req.password.len() < 8 {
        return Err(ServerError::InvalidAction(
            "Password must be at least 8 characters".to_string(),
        ));
    }
    if req.password != req.confirm_password {
        return Err(ServerError::InvalidAction(
            "Passwords do not match".to_string(),
        ));
    }

    let display_name = req.display_name.unwrap_or_else(|| username.clone());

    let user = auth::create_user(
        state.persistence.pool(),
        &username,
        &req.password,
        &display_name,
        PermissionLevel::User,
    )
    .await?;

    tracing::info!("New user registered: '{}'", user.username);

    // Auto-login the new user
    let access_token = auth::create_access_token(&user, &state.jwt_secret)?;
    let refresh_token = auth::generate_refresh_token();
    let token_hash = auth::hash_refresh_token(&refresh_token);
    let expires_at = auth::refresh_token_expiry();
    auth::store_refresh_token(state.persistence.pool(), user.id, &token_hash, expires_at).await?;

    let body = LoginResponse {
        access_token,
        user: UserInfo::from(&user),
    };

    let secure = is_secure_request(&req_headers);
    let mut response = Json(body).into_response();
    let cookie = refresh_cookie(&refresh_token, 7 * 24 * 60 * 60, secure);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    Ok(response)
}

// --- Admin Handlers ---

#[derive(Serialize)]
struct AdminUserInfo {
    id: String,
    username: String,
    display_name: String,
    permission: PermissionLevel,
    created_at: String,
}

async fn admin_list_users(
    State(state): State<AppState>,
) -> Result<Json<Vec<AdminUserInfo>>, ServerError> {
    let users = auth::list_all_users(state.persistence.pool()).await?;
    let infos: Vec<AdminUserInfo> = users
        .iter()
        .map(|u| AdminUserInfo {
            id: u.id.to_string(),
            username: u.username.clone(),
            display_name: u.display_name.clone(),
            permission: u.permission_level,
            created_at: u.created_at.to_rfc3339(),
        })
        .collect();
    Ok(Json(infos))
}

#[derive(Deserialize)]
struct CreateUserRequest {
    username: String,
    display_name: Option<String>,
    permission: Option<PermissionLevel>,
}

#[derive(Serialize)]
struct CreateUserResponse {
    user: AdminUserInfo,
    password: String,
}

async fn admin_create_user(
    State(state): State<AppState>,
    Json(req): Json<CreateUserRequest>,
) -> Result<Json<CreateUserResponse>, ServerError> {
    let username = req.username.trim().to_string();
    if username.is_empty() {
        return Err(ServerError::InvalidAction(
            "Username cannot be empty".to_string(),
        ));
    }

    let password = auth::generate_random_password();
    let display_name = req
        .display_name
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| username.clone());
    if display_name.len() > 32 {
        return Err(ServerError::InvalidAction(
            "Display name must be 32 characters or fewer".to_string(),
        ));
    }
    let permission = req.permission.unwrap_or(PermissionLevel::User);

    let user = auth::create_user(
        state.persistence.pool(),
        &username,
        &password,
        &display_name,
        permission,
    )
    .await?;

    Ok(Json(CreateUserResponse {
        user: AdminUserInfo {
            id: user.id.to_string(),
            username: user.username,
            display_name: user.display_name,
            permission: user.permission_level,
            created_at: user.created_at.to_rfc3339(),
        },
        password,
    }))
}

#[derive(Deserialize)]
struct UpdatePermissionRequest {
    permission: PermissionLevel,
}

async fn admin_update_permission(
    State(state): State<AppState>,
    Extension(admin): Extension<AuthUser>,
    Path(user_id): Path<uuid::Uuid>,
    Json(req): Json<UpdatePermissionRequest>,
) -> Result<Json<serde_json::Value>, ServerError> {
    if admin.id == user_id {
        return Err(ServerError::InvalidAction(
            "Cannot change your own permissions".to_string(),
        ));
    }

    auth::update_user_permission(state.persistence.pool(), user_id, req.permission).await?;

    Ok(Json(serde_json::json!({"ok": true})))
}

async fn admin_delete_user(
    State(state): State<AppState>,
    Extension(admin): Extension<AuthUser>,
    Path(user_id): Path<uuid::Uuid>,
) -> Result<Json<serde_json::Value>, ServerError> {
    if admin.id == user_id {
        return Err(ServerError::InvalidAction(
            "Cannot delete your own account".to_string(),
        ));
    }

    // Revoke all their tokens first
    auth::revoke_all_user_tokens(state.persistence.pool(), user_id).await?;
    auth::delete_user(state.persistence.pool(), user_id).await?;

    Ok(Json(serde_json::json!({"deleted": user_id.to_string()})))
}

#[derive(Serialize)]
struct AppSettings {
    registration_enabled: bool,
}

async fn admin_get_settings(
    State(state): State<AppState>,
) -> Result<Json<AppSettings>, ServerError> {
    let reg = auth::get_app_setting(state.persistence.pool(), "registration_enabled")
        .await?
        .unwrap_or_else(|| "false".to_string());

    Ok(Json(AppSettings {
        registration_enabled: reg == "true",
    }))
}

#[derive(Deserialize)]
struct UpdateSettingsRequest {
    registration_enabled: Option<bool>,
}

async fn admin_update_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> Result<Json<AppSettings>, ServerError> {
    if let Some(reg) = req.registration_enabled {
        auth::set_app_setting(
            state.persistence.pool(),
            "registration_enabled",
            if reg { "true" } else { "false" },
        )
        .await?;
    }

    let reg = auth::get_app_setting(state.persistence.pool(), "registration_enabled")
        .await?
        .unwrap_or_else(|| "false".to_string());

    Ok(Json(AppSettings {
        registration_enabled: reg == "true",
    }))
}

// --- User Self-Service Handlers ---

#[derive(Deserialize)]
struct UpdatePasswordRequest {
    current_password: String,
    new_password: String,
    confirm_password: String,
}

async fn update_my_password(
    State(state): State<AppState>,
    Extension(auth_user): Extension<AuthUser>,
    Json(req): Json<UpdatePasswordRequest>,
) -> Result<Json<serde_json::Value>, ServerError> {
    let user = auth::find_user_by_id(state.persistence.pool(), auth_user.id)
        .await?
        .ok_or(ServerError::Unauthorized)?;

    if !auth::verify_password(&req.current_password, &user.password_hash)? {
        return Err(ServerError::InvalidAction(
            "Current password is incorrect".to_string(),
        ));
    }

    if req.new_password.len() < 8 {
        return Err(ServerError::InvalidAction(
            "New password must be at least 8 characters".to_string(),
        ));
    }
    if req.new_password != req.confirm_password {
        return Err(ServerError::InvalidAction(
            "Passwords do not match".to_string(),
        ));
    }

    let new_hash = auth::hash_password(&req.new_password)?;
    auth::update_user_password(state.persistence.pool(), auth_user.id, &new_hash).await?;

    // Revoke all refresh tokens (force re-login)
    auth::revoke_all_user_tokens(state.persistence.pool(), auth_user.id).await?;

    Ok(Json(serde_json::json!({"ok": true})))
}

#[derive(Deserialize)]
struct UpdateDisplayNameRequest {
    display_name: String,
}

async fn update_my_display_name(
    State(state): State<AppState>,
    Extension(auth_user): Extension<AuthUser>,
    Json(req): Json<UpdateDisplayNameRequest>,
) -> Result<Json<serde_json::Value>, ServerError> {
    let display_name = req.display_name.trim().to_string();
    if display_name.is_empty() {
        return Err(ServerError::InvalidAction(
            "Display name cannot be empty".to_string(),
        ));
    }
    if display_name.len() > 32 {
        return Err(ServerError::InvalidAction(
            "Display name must be 32 characters or fewer".to_string(),
        ));
    }

    auth::update_user_display_name(state.persistence.pool(), auth_user.id, &display_name).await?;

    Ok(Json(
        serde_json::json!({"ok": true, "display_name": display_name}),
    ))
}
