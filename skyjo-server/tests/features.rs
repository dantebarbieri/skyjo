//! The real server with the features that are being removed off, as they are by default, and on.

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use skyjo_core::genetic_nn;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Server {
    process: Child,
    address: String,
    data: std::path::PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

async fn free_address() -> String {
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    probe.local_addr().unwrap().to_string()
}

impl Server {
    async fn start(settings: &[(&str, &str)]) -> Option<Self> {
        let Ok(database) = std::env::var("DATABASE_URL") else {
            eprintln!("Skipping test: DATABASE_URL not set");
            return None;
        };
        let address = free_address().await;
        let data = std::env::temp_dir().join(format!("skyjo-features-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&data).unwrap();
        // A model in the folder must be left alone.
        std::fs::write(data.join("genetic_model.json"), "not a model").unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_skyjo-server"));
        command
            .arg("--port")
            .arg(address.rsplit_once(':').unwrap().1)
            .arg("--data-dir")
            .arg(&data)
            .args(["--admin-addr", &free_address().await])
            .env("DATABASE_URL", database)
            .env("SKYJO_JWT_SECRET", "test-secret")
            .env_remove("SKYJO_ACCOUNTS")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for name in [
            "SKYJO_LEGACY_LOGIN",
            "SKYJO_GENETIC_TRAINING",
            "SKYJO_GAME_LIST",
        ] {
            command.env_remove(name);
        }
        command.envs(settings.iter().copied());
        let server = Self {
            process: command.spawn().unwrap(),
            address,
            data,
        };
        for _ in 0..300 {
            if TcpStream::connect(&server.address).await.is_ok() {
                return Some(server);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the server did not start with {settings:?}");
    }

    async fn ask(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut stream = TcpStream::connect(&self.address).await.unwrap();
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let request = format!(
            "{method} /api{path} HTTP/1.0\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            self.address,
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.ask("GET", path, None).await
    }
}

const LOGIN: [(&str, &str); 12] = [
    ("GET", "/auth/setup-status"),
    ("POST", "/auth/setup"),
    ("POST", "/auth/login"),
    ("POST", "/auth/register"),
    ("POST", "/auth/refresh"),
    ("POST", "/auth/logout"),
    ("GET", "/auth/me"),
    ("PATCH", "/users/me/password"),
    ("PATCH", "/users/me/display-name"),
    ("GET", "/admin/users"),
    ("GET", "/admin/settings"),
    ("PATCH", "/admin/settings"),
];

const TRAINING: [(&str, &str); 7] = [
    ("POST", "/genetic/train"),
    ("POST", "/genetic/stop"),
    ("POST", "/genetic/reset"),
    ("POST", "/genetic/load"),
    ("POST", "/genetic/saved"),
    ("POST", "/genetic/saved/import"),
    ("DELETE", "/genetic/saved/Gen%2050"),
];

#[tokio::test]
async fn removed_features_are_off_by_default() {
    let Some(server) = Server::start(&[("SKYJO_LEGACY_LOGIN", ""), ("SKYJO_GAME_LIST", "0")]).await
    else {
        return;
    };
    assert_eq!(
        server.get("/features").await,
        (
            200,
            json!({ "legacy_login": false, "genetic_training": false, "game_list": false })
        )
    );
    for (method, path) in LOGIN.into_iter().chain(TRAINING) {
        let (status, body) = server.ask(method, path, Some(json!({}))).await;
        assert_eq!(status, 410, "{method} {path}");
        assert!(
            body["error"]["message"].is_string(),
            "{method} {path}: {body}"
        );
    }

    let list = server
        .get("/games?page=1&per_page=25&sort_by=created_at&sort_order=desc")
        .await;
    assert_eq!(
        list,
        (
            200,
            json!({ "games": [], "total": 0, "page": 1, "per_page": 25 })
        )
    );

    // Pages from before ask for the newest network, or for a version they remember.
    for path in ["/genetic/model", "/genetic/saved/Gen%2050/model"] {
        let (status, model) = server.get(path).await;
        assert_eq!(status, 200, "{path}");
        let genome: Vec<f32> = serde_json::from_value(model["best_genome"].clone()).unwrap();
        assert_eq!(genome, genetic_nn::network(), "{path}");
        assert_eq!(
            model["total_games_trained"],
            genetic_nn::NETWORK_GAMES_TRAINED
        );
    }
    assert_eq!(server.get("/genetic/saved").await, (200, json!([])));
    let (status, training) = server.get("/genetic/status").await;
    assert_eq!((status, &training["is_training"]), (200, &json!(false)));
    assert!(training["best_fitness"].is_number(), "{training}");
    assert_eq!(
        std::fs::read_to_string(server.data.join("genetic_model.json")).unwrap(),
        "not a model"
    );
}

#[tokio::test]
async fn each_feature_can_be_turned_on_again() {
    let Some(server) = Server::start(&[
        ("SKYJO_LEGACY_LOGIN", "1"),
        ("SKYJO_GENETIC_TRAINING", "1"),
        ("SKYJO_GAME_LIST", "1"),
    ])
    .await
    else {
        return;
    };
    assert_eq!(
        server.get("/features").await,
        (
            200,
            json!({ "legacy_login": true, "genetic_training": true, "game_list": true })
        )
    );
    assert_eq!(server.get("/auth/setup-status").await.0, 200);
    for (method, path) in LOGIN {
        let (status, _) = server.ask(method, path, Some(json!({}))).await;
        assert_ne!(status, 410, "{method} {path}");
    }
    for (method, path) in TRAINING {
        // Still only for people who may train it.
        let (status, _) = server.ask(method, path, Some(json!({}))).await;
        assert_eq!(status, 401, "{method} {path}");
    }
    assert_eq!(server.get("/genetic/saved/Gen%2050/model").await.0, 404);
    assert_eq!(server.get("/genetic/status").await.1["is_training"], false);
}
