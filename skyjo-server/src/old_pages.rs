//! What pages from before these features were removed still ask for; someone may have one open.
//!
//! The old login, the training of Genetic and the list of everyone's games are gone. Their routes
//! say so, and the network that Genetic always plays with is served as if it came from training.

use axum::Router;
use axum::response::Json;
use axum::routing::{MethodFilter, any, get, on};
use serde::Serialize;
use serde_json::{Value, json};
use skyjo_core::{
    ARCHITECTURE_VERSION, HIDDEN_SIZE, HIDDEN1_SIZE, HIDDEN2_SIZE, INPUT_GROUPS, INPUT_LABELS,
    INPUT_SIZE, OUTPUT_GROUPS, OUTPUT_LABELS, OUTPUT_SIZE, genetic_nn,
};

use crate::AppState;
use crate::error::ServerError;

const LOGIN: [&str; 13] = [
    "/auth/login",
    "/auth/refresh",
    "/auth/logout",
    "/auth/me",
    "/auth/setup-status",
    "/auth/setup",
    "/auth/register",
    "/users/me/password",
    "/users/me/display-name",
    "/admin/users",
    "/admin/users/{id}",
    "/admin/users/{id}/permission",
    "/admin/settings",
];

const TRAINING: [(MethodFilter, &str); 7] = [
    (MethodFilter::POST, "/genetic/train"),
    (MethodFilter::POST, "/genetic/stop"),
    (MethodFilter::POST, "/genetic/reset"),
    (MethodFilter::POST, "/genetic/load"),
    (MethodFilter::POST, "/genetic/saved"),
    (MethodFilter::POST, "/genetic/saved/import"),
    (MethodFilter::DELETE, "/genetic/saved/{name}"),
];

pub fn routes() -> Router<AppState> {
    let mut routes = Router::new()
        .route("/features", get(features))
        .route("/genetic/model", get(network))
        .route("/genetic/saved/{name}/model", get(network))
        .route("/genetic/saved", get(async || Json(json!([]))))
        .route("/genetic/status", get(training));
    for path in LOGIN {
        routes = routes.route(path, any(async || ServerError::Gone));
    }
    for (method, path) in TRAINING {
        routes = routes.route(path, on(method, async || ServerError::TrainingOff));
    }
    routes
}

/// Pages that could still show these features ask whether to.
async fn features() -> Json<Value> {
    Json(json!({ "legacy_login": false, "genetic_training": false, "game_list": false }))
}

/// First 8 hex digits of the network's hash, as its training recorded it.
const LINEAGE: &str = "6fbcd5f8";

type Group = (&'static str, usize, usize);

#[derive(Serialize)]
struct Network {
    best_genome: Vec<f32>,
    input_size: usize,
    hidden_size: usize,
    hidden1_size: usize,
    hidden2_size: usize,
    output_size: usize,
    generation: usize,
    total_games_trained: usize,
    input_labels: &'static [&'static str],
    output_labels: &'static [&'static str],
    input_groups: &'static [Group],
    output_groups: &'static [Group],
    saved_generations: [(); 0],
    lineage_hash: &'static str,
    architecture_version: u32,
}

/// The network of Genetic, also for a version that a page remembers by its name.
async fn network() -> Json<Network> {
    Json(Network {
        best_genome: genetic_nn::network(),
        input_size: INPUT_SIZE,
        hidden_size: HIDDEN_SIZE,
        hidden1_size: HIDDEN1_SIZE,
        hidden2_size: HIDDEN2_SIZE,
        output_size: OUTPUT_SIZE,
        generation: genetic_nn::NETWORK_GENERATION,
        total_games_trained: genetic_nn::NETWORK_GAMES_TRAINED,
        input_labels: INPUT_LABELS,
        output_labels: OUTPUT_LABELS,
        input_groups: INPUT_GROUPS,
        output_groups: OUTPUT_GROUPS,
        saved_generations: [],
        lineage_hash: LINEAGE,
        architecture_version: ARCHITECTURE_VERSION,
    })
}

async fn training() -> Json<Value> {
    Json(json!({
        "is_training": false,
        "generation": genetic_nn::NETWORK_GENERATION,
        "total_games_trained": genetic_nn::NETWORK_GAMES_TRAINED,
        "best_fitness": -80.8625,
        "training_start_generation": 0,
        "training_target_generation": 0,
        "training_elapsed_ms": 0,
        "training_last_gen_elapsed_ms": 0,
        "training_mode": "generations",
        "training_target_fitness": 0.0,
        "training_start_fitness": 0.0,
        "lineage_hash": LINEAGE,
        "current_mutation_rate": 0.05,
        "current_mutation_sigma": 0.3,
        "games_per_eval": 80,
        "individuals_evaluated": 0,
        "population_size": 0,
    }))
}
