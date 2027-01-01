//! `game-admin quiesce [--ttl SECS] | release | status | drain on|off`
//!
//! Talks to the server's container-local admin listener (default
//! 127.0.0.1:9090, override with `GAME_ADMIN_ADDR`). Run it inside the
//! container, e.g. `docker exec skyjo game-admin quiesce --ttl 60`.
//! Exits non-zero when the server doesn't answer 2xx.
//!
//! `check-compat` and `export-replays <dir>` (design §8.5) run offline in a
//! candidate image against the live store, opened read-only via
//! `DATABASE_URL`. `check-compat` prints a JSON report and exits 1 if any
//! active game can't be resumed by this build; `export-replays` writes every
//! stored replay bundle (plus one built now for each finished game missing
//! one) and exits 1 if any bundle couldn't be built. Both exit 2 on errors.
//!
//! `check-stored [--ids]` (offline and read-only too) opens everything the
//! store keeps, as this build would, and prints how much there was and what
//! went wrong: counts only, never a name or a room code. With `--ids` it also
//! lists the internal IDs of the affected games on stderr. It needs a store
//! that this build has migrated, so run it on a restored copy, which is what
//! `scripts/restore-test.sh --image` does. Exit 1 if anything is wrong, 2 on
//! errors.
//!
//! `legacy-sync` (design §14) pages the accounts service's legacy Skyjo
//! map (needs `DATABASE_URL` plus the `ACCOUNTS_*` env) and fills
//! `legacy_account_map`, `game_players.account_id` and `skyjo_roles`.
//! Idempotent; prints a JSON summary. Exit 1 on conflicts, 2 on errors.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "usage: game-admin quiesce [--ttl SECS] | release | status | drain on|off
       game-admin check-compat | check-stored [--ids] | export-replays <dir>   (offline; need DATABASE_URL)
       game-admin legacy-sync   (offline; needs DATABASE_URL and ACCOUNTS_*)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (method, path, body) = match args.first().map(String::as_str) {
        Some("quiesce") => {
            let ttl = match args.get(1).map(String::as_str) {
                None => 120,
                Some("--ttl") => match args.get(2).and_then(|s| s.parse::<u64>().ok()) {
                    Some(t) => t,
                    None => {
                        eprintln!("--ttl needs a number of seconds\n{USAGE}");
                        return ExitCode::from(2);
                    }
                },
                Some(other) => {
                    eprintln!("unknown argument {other}\n{USAGE}");
                    return ExitCode::from(2);
                }
            };
            ("POST", "/admin/quiesce", format!("{{\"ttl_secs\":{ttl}}}"))
        }
        Some("release") => ("POST", "/admin/release", String::new()),
        Some("status") => ("GET", "/admin/status", String::new()),
        Some("drain") => match args.get(1).map(String::as_str) {
            Some("on") => ("POST", "/admin/drain", "{\"on\":true}".to_string()),
            Some("off") => ("POST", "/admin/drain", "{\"on\":false}".to_string()),
            _ => {
                eprintln!("drain needs on or off\n{USAGE}");
                return ExitCode::from(2);
            }
        },
        Some(cmd @ ("check-compat" | "check-stored" | "export-replays")) => {
            return offline(cmd, &args[1..]);
        }
        Some("legacy-sync") => return legacy_sync(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    let addr = std::env::var("GAME_ADMIN_ADDR").unwrap_or_else(|_| "127.0.0.1:9090".to_string());
    match request(&addr, method, path, &body) {
        Ok((status, response)) => {
            println!("{response}");
            if (200..300).contains(&status) {
                ExitCode::SUCCESS
            } else {
                eprintln!("game-admin: server answered HTTP {status}");
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("game-admin: {addr}: {e}");
            ExitCode::FAILURE
        }
    }
}

fn offline(cmd: &str, rest: &[String]) -> ExitCode {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!("game-admin {cmd}: DATABASE_URL is not set");
        return ExitCode::from(2);
    };
    let dir = match (cmd, rest.first()) {
        ("export-replays", Some(dir)) => Some(std::path::PathBuf::from(dir)),
        ("export-replays", None) => {
            eprintln!("export-replays needs a directory\n{USAGE}");
            return ExitCode::from(2);
        }
        _ => None,
    };
    let ids = rest.iter().any(|arg| arg == "--ids");
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("game-admin: {e}");
            return ExitCode::from(2);
        }
    };
    runtime.block_on(async move {
        use skyjo_server::admin;
        let store =
            match skyjo_server::persistence::Persistence::connect_read_only(&database_url).await {
                Ok(store) => store,
                Err(e) => {
                    eprintln!("game-admin {cmd}: {e}");
                    return ExitCode::from(2);
                }
            };
        if cmd == "check-stored" {
            return check_stored(&store, ids).await;
        }
        let (json, ok) = match dir {
            None => match admin::check_compat(&store).await {
                Ok(report) => (
                    serde_json::to_string_pretty(&report),
                    report.is_compatible(),
                ),
                Err(e) => {
                    eprintln!("game-admin {cmd}: {e}");
                    return ExitCode::from(2);
                }
            },
            Some(dir) => match admin::export_replays(&store, &dir).await {
                Ok(report) => (
                    serde_json::to_string_pretty(&report),
                    report.failed.is_empty(),
                ),
                Err(e) => {
                    eprintln!("game-admin {cmd}: {e}");
                    return ExitCode::from(2);
                }
            },
        };
        println!("{}", json.unwrap_or_default());
        if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    })
}

async fn check_stored(store: &skyjo_server::persistence::Persistence, ids: bool) -> ExitCode {
    match store.missing_migrations().await {
        Ok(0) => {}
        Ok(n) => {
            eprintln!("game-admin check-stored: {n} migration(s) are missing; use a migrated copy");
            return ExitCode::from(2);
        }
        Err(e) => {
            eprintln!("game-admin check-stored: {e}");
            return ExitCode::from(2);
        }
    }
    let report = match skyjo_server::admin::check_stored(store).await {
        Ok(report) => report,
        Err(e) => {
            eprintln!("game-admin check-stored: {e}");
            return ExitCode::from(2);
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&report).unwrap_or_default()
    );
    if ids {
        for (what, local_ref) in &report.affected {
            eprintln!("{local_ref}: {what}");
        }
    }
    if report.problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn legacy_sync() -> ExitCode {
    use game_accounts::client::{HttpTransport, Transport};
    use skyjo_server::legacy_sync;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
        eprintln!("game-admin legacy-sync: DATABASE_URL is not set");
        return ExitCode::from(2);
    };
    let config = match skyjo_server::accounts::AccountsConfig::from_env() {
        Ok(Some(config)) => config,
        Ok(None) => {
            eprintln!("game-admin legacy-sync: ACCOUNTS_INTERNAL_URL is not set");
            return ExitCode::from(2);
        }
        Err(e) => {
            eprintln!("game-admin legacy-sync: {e}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("game-admin: {e}");
            return ExitCode::from(2);
        }
    };
    runtime.block_on(async move {
        let transport = match HttpTransport::new(&config.internal_url, config.credential.clone()) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("game-admin legacy-sync: accounts transport: {e}");
                return ExitCode::from(2);
            }
        };
        let mappings = match legacy_sync::fetch_all(|path| {
            let transport = &transport;
            async move { transport.request("GET", &path, None).await }
        })
        .await
        {
            Ok(m) => m,
            Err(e) => {
                eprintln!("game-admin legacy-sync: {e}");
                return ExitCode::from(2);
            }
        };
        // No migrations here: the running server owns the schema.
        let pool = match sqlx::PgPool::connect(&database_url).await {
            Ok(pool) => pool,
            Err(e) => {
                eprintln!("game-admin legacy-sync: {e}");
                return ExitCode::from(2);
            }
        };
        match legacy_sync::apply(&pool, &mappings).await {
            Ok(summary) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&summary).unwrap_or_default()
                );
                if summary.conflicts == 0 {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(e) => {
                eprintln!("game-admin legacy-sync: {e}");
                ExitCode::from(2)
            }
        }
    })
}

fn request(addr: &str, method: &str, path: &str, body: &str) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect(addr)?;
    // Quiesce waits for in-flight commits, so allow more than a moment.
    stream.set_read_timeout(Some(Duration::from_secs(150)))?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::other("malformed HTTP response"))?;
    let chunked = head.lines().any(|l| {
        l.to_ascii_lowercase()
            .starts_with("transfer-encoding: chunked")
    });
    let body = if chunked {
        dechunk(rest)
    } else {
        rest.to_string()
    };
    Ok((status, body))
}

fn dechunk(mut s: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = s.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else {
            break;
        };
        if n == 0 || rest.len() < n {
            break;
        }
        out.push_str(&rest[..n]);
        s = rest[n..].trim_start_matches("\r\n");
    }
    out
}
