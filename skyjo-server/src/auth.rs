pub mod middleware;
pub mod routes;

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString, rand_core::OsRng},
};
use chrono::{Duration, Utc};
use jsonwebtoken::{DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::ServerError;

// --- Permission Levels ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionLevel {
    Admin,
    Moderator,
    User,
}

impl PermissionLevel {
    /// Map from the lookup table ID to the enum.
    pub fn from_id(id: i32) -> Self {
        match id {
            3 => Self::Admin,
            2 => Self::Moderator,
            _ => Self::User, // id 1 = user (default)
        }
    }

    /// Map to the lookup table ID.
    pub fn to_id(self) -> i32 {
        match self {
            Self::Admin => 3,
            Self::Moderator => 2,
            Self::User => 1,
        }
    }
}

impl std::fmt::Display for PermissionLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Admin => write!(f, "admin"),
            Self::Moderator => write!(f, "moderator"),
            Self::User => write!(f, "user"),
        }
    }
}

// --- User Model ---

/// Raw DB row — maps directly to the `users` table columns.
#[derive(Debug, Clone, sqlx::FromRow)]
struct UserRow {
    pub id: Uuid,
    pub username: String,
    pub password_hash: String,
    pub display_name: String,
    pub permission_level_id: i32,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub password_hash: String,
    pub display_name: String,
    pub permission_level: PermissionLevel,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id,
            username: row.username,
            password_hash: row.password_hash,
            display_name: row.display_name,
            permission_level: PermissionLevel::from_id(row.permission_level_id),
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

// --- JWT Claims ---

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String, // user ID
    pub username: String,
    pub display_name: String,
    pub permission: PermissionLevel,
    pub exp: i64,
    pub iat: i64,
}

/// Authenticated user info extracted from JWT.
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub permission: PermissionLevel,
}

// --- Password Hashing ---

pub fn hash_password(password: &str) -> Result<String, ServerError> {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| ServerError::InternalError(format!("password hash error: {e}")))
}

pub fn verify_password(password: &str, hash: &str) -> Result<bool, ServerError> {
    let parsed = PasswordHash::new(hash)
        .map_err(|e| ServerError::InternalError(format!("invalid password hash: {e}")))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

// --- JWT Token Operations ---

const ACCESS_TOKEN_EXPIRY_MINUTES: i64 = 15;
const REFRESH_TOKEN_EXPIRY_DAYS: i64 = 7;

pub fn create_access_token(user: &User, secret: &str) -> Result<String, ServerError> {
    let now = Utc::now();
    let claims = Claims {
        sub: user.id.to_string(),
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        permission: user.permission_level,
        iat: now.timestamp(),
        exp: (now + Duration::minutes(ACCESS_TOKEN_EXPIRY_MINUTES)).timestamp(),
    };

    let key = EncodingKey::from_secret(secret.as_bytes())
        .map_err(|e| ServerError::InternalError(format!("JWT key error: {e}")))?;
    jsonwebtoken::encode(&Header::default(), &claims, &key)
        .map_err(|e| ServerError::InternalError(format!("JWT encode error: {e}")))
}

pub fn validate_access_token(token: &str, secret: &str) -> Result<AuthUser, ServerError> {
    let key = DecodingKey::from_secret(secret.as_bytes()).map_err(|_| ServerError::Unauthorized)?;
    let data = jsonwebtoken::decode::<Claims>(token, &key, &Validation::default())
        .map_err(|_| ServerError::Unauthorized)?;

    let user_id = Uuid::parse_str(&data.claims.sub).map_err(|_| ServerError::Unauthorized)?;

    Ok(AuthUser {
        id: user_id,
        username: data.claims.username,
        display_name: data.claims.display_name,
        permission: data.claims.permission,
    })
}

// --- Refresh Token Operations ---

pub fn generate_refresh_token() -> String {
    Uuid::new_v4().to_string()
}

pub fn hash_refresh_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn refresh_token_expiry() -> chrono::DateTime<Utc> {
    Utc::now() + Duration::days(REFRESH_TOKEN_EXPIRY_DAYS)
}

// --- Database Operations ---

pub async fn find_user_by_username(
    pool: &PgPool,
    username: &str,
) -> Result<Option<User>, ServerError> {
    let row: Option<UserRow> = sqlx::query_as(
        r#"SELECT id, username, password_hash, display_name,
                  permission_level_id, created_at, updated_at
           FROM users WHERE username = $1"#,
    )
    .bind(username)
    .fetch_optional(pool)
    .await
    .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(row.map(User::from))
}

pub async fn find_user_by_id(pool: &PgPool, id: Uuid) -> Result<Option<User>, ServerError> {
    let row: Option<UserRow> = sqlx::query_as(
        r#"SELECT id, username, password_hash, display_name,
                  permission_level_id, created_at, updated_at
           FROM users WHERE id = $1"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(row.map(User::from))
}

pub async fn create_user(
    pool: &PgPool,
    username: &str,
    password: &str,
    display_name: &str,
    permission: PermissionLevel,
) -> Result<User, ServerError> {
    let password_hash = hash_password(password)?;
    let id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, permission_level_id, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(username)
    .bind(&password_hash)
    .bind(display_name)
    .bind(permission.to_id())
    .bind(now)
    .bind(now)
    .execute(pool)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.constraint() == Some("users_username_key")
        {
            return ServerError::InvalidAction("Username already exists".to_string());
        }
        ServerError::InternalError(format!("database error: {e}"))
    })?;

    Ok(User {
        id,
        username: username.to_string(),
        password_hash,
        display_name: display_name.to_string(),
        permission_level: permission,
        created_at: now,
        updated_at: now,
    })
}

pub async fn store_refresh_token(
    pool: &PgPool,
    user_id: Uuid,
    token_hash: &str,
    expires_at: chrono::DateTime<Utc>,
) -> Result<(), ServerError> {
    sqlx::query("INSERT INTO refresh_tokens (user_id, token_hash, expires_at) VALUES ($1, $2, $3)")
        .bind(user_id)
        .bind(token_hash)
        .bind(expires_at)
        .execute(pool)
        .await
        .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(())
}

pub async fn validate_refresh_token(
    pool: &PgPool,
    token_hash: &str,
) -> Result<Option<Uuid>, ServerError> {
    let row: Option<(Uuid,)> = sqlx::query_as(
        "SELECT user_id FROM refresh_tokens
         WHERE token_hash = $1 AND revoked = FALSE AND expires_at > NOW()",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await
    .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(row.map(|(uid,)| uid))
}

pub async fn revoke_refresh_token(pool: &PgPool, token_hash: &str) -> Result<(), ServerError> {
    sqlx::query("UPDATE refresh_tokens SET revoked = TRUE WHERE token_hash = $1")
        .bind(token_hash)
        .execute(pool)
        .await
        .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(())
}

pub async fn revoke_all_user_tokens(pool: &PgPool, user_id: Uuid) -> Result<(), ServerError> {
    sqlx::query("UPDATE refresh_tokens SET revoked = TRUE WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await
        .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(())
}

pub async fn list_all_users(pool: &PgPool) -> Result<Vec<User>, ServerError> {
    let rows: Vec<UserRow> = sqlx::query_as(
        r#"SELECT id, username, password_hash, display_name,
                  permission_level_id, created_at, updated_at
           FROM users ORDER BY created_at ASC"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(rows.into_iter().map(User::from).collect())
}

pub async fn update_user_permission(
    pool: &PgPool,
    user_id: Uuid,
    permission: PermissionLevel,
) -> Result<(), ServerError> {
    let result =
        sqlx::query("UPDATE users SET permission_level_id = $1, updated_at = NOW() WHERE id = $2")
            .bind(permission.to_id())
            .bind(user_id)
            .execute(pool)
            .await
            .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    if result.rows_affected() == 0 {
        return Err(ServerError::UserNotFound); // reusing — user not found
    }
    Ok(())
}

pub async fn delete_user(pool: &PgPool, user_id: Uuid) -> Result<(), ServerError> {
    let result = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(pool)
        .await
        .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    if result.rows_affected() == 0 {
        return Err(ServerError::UserNotFound); // reusing — user not found
    }
    Ok(())
}

pub async fn update_user_password(
    pool: &PgPool,
    user_id: Uuid,
    new_password_hash: &str,
) -> Result<(), ServerError> {
    sqlx::query("UPDATE users SET password_hash = $1, updated_at = NOW() WHERE id = $2")
        .bind(new_password_hash)
        .bind(user_id)
        .execute(pool)
        .await
        .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(())
}

pub async fn update_user_display_name(
    pool: &PgPool,
    user_id: Uuid,
    display_name: &str,
) -> Result<(), ServerError> {
    sqlx::query("UPDATE users SET display_name = $1, updated_at = NOW() WHERE id = $2")
        .bind(display_name)
        .bind(user_id)
        .execute(pool)
        .await
        .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(())
}

pub async fn get_app_setting(pool: &PgPool, key: &str) -> Result<Option<String>, ServerError> {
    let row: Option<(String,)> = sqlx::query_as("SELECT value FROM app_settings WHERE key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await
        .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(row.map(|(v,)| v))
}

pub async fn set_app_setting(pool: &PgPool, key: &str, value: &str) -> Result<(), ServerError> {
    sqlx::query(
        "INSERT INTO app_settings (key, value) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await
    .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(())
}

pub async fn user_count(pool: &PgPool) -> Result<i64, ServerError> {
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await
        .map_err(|e| ServerError::InternalError(format!("database error: {e}")))?;

    Ok(count)
}

/// Generate a random password suitable for admin-created accounts.
pub fn generate_random_password() -> String {
    use rand::RngExt;
    let mut rng = rand::rng();
    let chars: Vec<char> = (0..16)
        .map(|_| {
            let idx = rng.random_range(0..62);
            match idx {
                0..=9 => (b'0' + idx) as char,
                10..=35 => (b'a' + idx - 10) as char,
                _ => (b'A' + idx - 36) as char,
            }
        })
        .collect();
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_token_hash_preserves_stored_lowercase_hex_format() {
        assert_eq!(
            hash_refresh_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn permission_level_from_id_maps_correctly() {
        assert_eq!(PermissionLevel::from_id(1), PermissionLevel::User);
        assert_eq!(PermissionLevel::from_id(2), PermissionLevel::Moderator);
        assert_eq!(PermissionLevel::from_id(3), PermissionLevel::Admin);
        assert_eq!(PermissionLevel::from_id(999), PermissionLevel::User);
        assert_eq!(PermissionLevel::from_id(0), PermissionLevel::User);
        assert_eq!(PermissionLevel::from_id(-1), PermissionLevel::User);
    }

    #[test]
    fn permission_level_to_id_round_trips() {
        for level in [
            PermissionLevel::User,
            PermissionLevel::Moderator,
            PermissionLevel::Admin,
        ] {
            assert_eq!(PermissionLevel::from_id(level.to_id()), level);
        }
    }

    #[test]
    fn permission_level_display() {
        assert_eq!(PermissionLevel::Admin.to_string(), "admin");
        assert_eq!(PermissionLevel::Moderator.to_string(), "moderator");
        assert_eq!(PermissionLevel::User.to_string(), "user");
    }
}
