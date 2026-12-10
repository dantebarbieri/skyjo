//! Legacy Skyjo account mapping sync (design §14).
//!
//! The accounts service imports Skyjo's legacy users (`accounts-admin legacy
//! import-skyjo`) but never writes Skyjo's database. This module pages its
//! `GET /internal/v1/legacy/skyjo/map` endpoint and applies the mappings
//! locally: `legacy_account_map`, `game_players.account_id` backfill, and
//! `skyjo_roles` for legacy moderators/admins. Every step is idempotent.

use std::future::Future;

use game_accounts::client::WireResponse;
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

/// Page size requested from the map endpoint (server allows 1..=1000).
pub const PAGE_LIMIT: u32 = 500;
/// Guard against a misbehaving cursor looping forever.
const MAX_PAGES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    pub legacy_user_id: Uuid,
    pub account_id: Uuid,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct SyncSummary {
    /// Mappings returned by the accounts service.
    pub fetched: u64,
    /// New rows in `legacy_account_map`.
    pub mapped: u64,
    /// Mappings already present locally.
    pub already_mapped: u64,
    /// Mappings whose legacy user is not in this database (skipped).
    pub unknown_legacy_user: u64,
    /// Mappings conflicting with an existing row (different account); skipped.
    pub conflicts: u64,
    /// `game_players` rows given an `account_id`.
    pub game_players_backfilled: u64,
    /// New `skyjo_roles` rows from legacy moderator/admin levels.
    pub roles_granted: u64,
}

pub fn map_path(after: Option<Uuid>) -> String {
    match after {
        Some(cursor) => format!("/internal/v1/legacy/skyjo/map?after={cursor}&limit={PAGE_LIMIT}"),
        None => format!("/internal/v1/legacy/skyjo/map?limit={PAGE_LIMIT}"),
    }
}

/// Parse one map page: `{mappings:[{legacy_user_id, account_id}], next_cursor}`.
pub fn parse_page(response: &WireResponse) -> Result<(Vec<Mapping>, Option<Uuid>), String> {
    if !(200..300).contains(&response.status) {
        return Err(match response.status {
            401 | 403 => format!(
                "legacy map endpoint refused the game credential (HTTP {}); is ACCOUNTS_GAME_ID skyjo?",
                response.status
            ),
            s => format!("legacy map endpoint returned HTTP {s}"),
        });
    }
    let body = &response.body;
    let uuid_field = |v: &serde_json::Value, key: &str| -> Result<Uuid, String> {
        v.get(key)
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("mapping missing `{key}`"))?
            .parse::<Uuid>()
            .map_err(|e| format!("mapping `{key}`: {e}"))
    };
    let mappings = body
        .get("mappings")
        .and_then(|m| m.as_array())
        .ok_or("legacy map response missing `mappings`")?
        .iter()
        .map(|m| {
            Ok(Mapping {
                legacy_user_id: uuid_field(m, "legacy_user_id")?,
                account_id: uuid_field(m, "account_id")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let next_cursor = match body.get("next_cursor") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or("`next_cursor` is not a string")?
                .parse::<Uuid>()
                .map_err(|e| format!("`next_cursor`: {e}"))?,
        ),
    };
    Ok((mappings, next_cursor))
}

/// Page through the whole map. `get` performs one authenticated GET of a
/// path (production: `HttpTransport::request("GET", path, None)`).
pub async fn fetch_all<F, Fut>(mut get: F) -> Result<Vec<Mapping>, String>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<WireResponse, String>>,
{
    let mut all = Vec::new();
    let mut cursor = None;
    for _ in 0..MAX_PAGES {
        let response = get(map_path(cursor)).await?;
        let (page, next) = parse_page(&response)?;
        all.extend(page);
        match next {
            Some(n) if Some(n) == cursor => {
                return Err("legacy map cursor did not advance".into());
            }
            Some(n) => cursor = Some(n),
            None => return Ok(all),
        }
    }
    Err("legacy map paging exceeded the page limit".into())
}

/// Apply mappings to Skyjo's database in one transaction. Idempotent: rerun
/// after every accounts-side import or claim with the same result.
pub async fn apply(pool: &PgPool, mappings: &[Mapping]) -> Result<SyncSummary, sqlx::Error> {
    let mut summary = SyncSummary {
        fetched: mappings.len() as u64,
        ..Default::default()
    };
    let mut tx = pool.begin().await?;
    for m in mappings {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = $1)")
            .bind(m.legacy_user_id)
            .fetch_one(&mut *tx)
            .await?;
        if !exists {
            summary.unknown_legacy_user += 1;
            continue;
        }
        let inserted = sqlx::query(
            "INSERT INTO legacy_account_map (legacy_user_id, account_id) VALUES ($1, $2)
             ON CONFLICT DO NOTHING",
        )
        .bind(m.legacy_user_id)
        .bind(m.account_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 1 {
            summary.mapped += 1;
        } else {
            let current: Option<Uuid> = sqlx::query_scalar(
                "SELECT account_id FROM legacy_account_map WHERE legacy_user_id = $1",
            )
            .bind(m.legacy_user_id)
            .fetch_optional(&mut *tx)
            .await?;
            if current == Some(m.account_id) {
                summary.already_mapped += 1;
            } else {
                tracing::warn!(
                    legacy_user = %m.legacy_user_id,
                    account = %m.account_id,
                    "legacy mapping conflicts with an existing row; skipped"
                );
                summary.conflicts += 1;
            }
        }
    }

    // Backfill and roles derive from the local map, so earlier runs' rows are
    // covered too and reruns are no-ops.
    summary.game_players_backfilled = sqlx::query(
        "UPDATE game_players gp SET account_id = lam.account_id
         FROM legacy_account_map lam
         WHERE gp.user_id = lam.legacy_user_id AND gp.account_id IS NULL",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    summary.roles_granted = sqlx::query(
        "INSERT INTO skyjo_roles (account_id, permission_level_id)
         SELECT lam.account_id, u.permission_level_id
         FROM legacy_account_map lam
         JOIN users u ON u.id = lam.legacy_user_id
         WHERE u.permission_level_id IS NOT NULL AND u.permission_level_id > 1
         ON CONFLICT (account_id) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    tx.commit().await?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ok(body: serde_json::Value) -> WireResponse {
        WireResponse { status: 200, body }
    }

    #[test]
    fn parses_page_and_cursor() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let (m, next) = parse_page(&ok(json!({
            "mappings": [{"legacy_user_id": a, "account_id": b}],
            "next_cursor": a,
        })))
        .unwrap();
        assert_eq!(
            m,
            vec![Mapping {
                legacy_user_id: a,
                account_id: b
            }]
        );
        assert_eq!(next, Some(a));
        let (_, next) = parse_page(&ok(json!({"mappings": [], "next_cursor": null}))).unwrap();
        assert_eq!(next, None);
    }

    #[test]
    fn rejects_errors_and_malformed_pages() {
        let forbidden = WireResponse {
            status: 403,
            body: serde_json::Value::Null,
        };
        assert!(parse_page(&forbidden).unwrap_err().contains("403"));
        assert!(parse_page(&ok(json!({}))).is_err());
        assert!(parse_page(&ok(json!({"mappings": [{"legacy_user_id": "x"}]}))).is_err());
    }

    #[tokio::test]
    async fn fetch_all_follows_cursor() {
        let ids: Vec<Uuid> = (0..3).map(|_| Uuid::new_v4()).collect();
        let pages = [
            json!({"mappings": [{"legacy_user_id": ids[0], "account_id": ids[1]}], "next_cursor": ids[0]}),
            json!({"mappings": [{"legacy_user_id": ids[2], "account_id": ids[0]}], "next_cursor": null}),
        ];
        let mut paths = Vec::new();
        let all = fetch_all(|path| {
            let body = pages[paths.len()].clone();
            paths.push(path);
            async move { Ok(ok(body)) }
        })
        .await
        .unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(paths[0], map_path(None));
        assert_eq!(paths[1], map_path(Some(ids[0])));
        assert!(paths[1].contains("limit=500"));
    }

    #[tokio::test]
    async fn fetch_all_rejects_stuck_cursor() {
        let c = Uuid::new_v4();
        let err =
            fetch_all(|_| async move { Ok(ok(json!({"mappings": [], "next_cursor": c}))) }).await;
        // First page sets the cursor; the second repeats it.
        assert!(err.unwrap_err().contains("did not advance"));
    }
}
