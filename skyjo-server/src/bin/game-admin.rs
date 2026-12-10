//! `game-admin quiesce [--ttl SECS] | release | status`
//!
//! Talks to the server's container-local admin listener (default
//! 127.0.0.1:9090, override with `GAME_ADMIN_ADDR`). Run it inside the
//! container, e.g. `docker exec skyjo game-admin quiesce --ttl 60`.
//! Exits non-zero when the server doesn't answer 2xx.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "usage: game-admin quiesce [--ttl SECS] | release | status";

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
