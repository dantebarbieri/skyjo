//! `game-admin legacy-sync` apply step (design §14) against a real database:
//! map rows, `game_players.account_id` backfill, roles, idempotency.
//! Skipped without `DATABASE_URL`.

use skyjo_server::legacy_sync::{Mapping, apply};
use skyjo_server::persistence::Persistence;
use uuid::Uuid;

#[tokio::test]
async fn legacy_sync_apply_is_idempotent() {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!("Skipping test: DATABASE_URL not set");
        return;
    };
    let store = Persistence::connect(&database_url).await.unwrap();
    let pool = store.pool();

    let tag = Uuid::new_v4().simple().to_string();
    let mut users = Vec::new();
    for (name, level) in [("plain", 1), ("mod", 2)] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (username, password_hash, display_name, permission_level_id)
             VALUES ($1, '$argon2id$v=19$m=19456,t=2,p=1$x$y', $1, $2) RETURNING id",
        )
        .bind(format!("ls_{name}_{tag}"))
        .bind(level)
        .fetch_one(pool)
        .await
        .unwrap();
        users.push(id);
    }
    let game_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO games (id, room_code, rules_name, seed, game_state_id)
         VALUES ($1, 'LSYNC1', 'Standard', 1, (SELECT id FROM game_states WHERE name = 'in_progress'))",
    )
    .bind(game_id)
    .execute(pool)
    .await
    .unwrap();
    for (idx, user) in users.iter().enumerate() {
        sqlx::query(
            "INSERT INTO game_players (game_id, player_index, player_name, user_id)
             VALUES ($1, $2, 'p', $3)",
        )
        .bind(game_id)
        .bind(idx as i32)
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    }

    let accounts = [Uuid::new_v4(), Uuid::new_v4()];
    let mappings = vec![
        Mapping {
            legacy_user_id: users[0],
            account_id: accounts[0],
        },
        Mapping {
            legacy_user_id: users[1],
            account_id: accounts[1],
        },
        Mapping {
            legacy_user_id: Uuid::new_v4(),
            account_id: Uuid::new_v4(),
        },
    ];

    let first = apply(pool, &mappings).await.unwrap();
    assert_eq!(first.fetched, 3);
    assert_eq!(first.mapped, 2);
    assert_eq!(first.unknown_legacy_user, 1);
    assert_eq!(first.conflicts, 0);
    assert_eq!(first.game_players_backfilled, 2);
    assert_eq!(first.roles_granted, 1);

    let bound: Vec<Option<Uuid>> = sqlx::query_scalar(
        "SELECT account_id FROM game_players WHERE game_id = $1 ORDER BY player_index",
    )
    .bind(game_id)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(bound, vec![Some(accounts[0]), Some(accounts[1])]);
    let roles: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT account_id, permission_level_id FROM skyjo_roles WHERE account_id = ANY($1)",
    )
    .bind(accounts)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(roles, vec![(accounts[1], 2)]);

    // Rerun: nothing new.
    let second = apply(pool, &mappings).await.unwrap();
    assert_eq!(second.mapped, 0);
    assert_eq!(second.already_mapped, 2);
    assert_eq!(second.game_players_backfilled, 0);
    assert_eq!(second.roles_granted, 0);

    // A different account for an already-mapped user is a conflict, not an overwrite.
    let conflict = apply(
        pool,
        &[Mapping {
            legacy_user_id: users[0],
            account_id: Uuid::new_v4(),
        }],
    )
    .await
    .unwrap();
    assert_eq!(conflict.conflicts, 1);

    // password_hash is never touched.
    let hashes: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = ANY($1) AND password_hash <> ''")
            .bind(&users)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(hashes, 2);
}
