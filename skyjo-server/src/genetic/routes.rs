//! The network of the Genetic bot, and training it (off unless `SKYJO_GENETIC_TRAINING` is set).

use std::net::SocketAddr;

use axum::Router;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{delete, get, post};
use serde::Deserialize;

use crate::AppState;
use crate::error::ServerError;
use crate::features::{self, Features};
use crate::genetic;
use crate::visitor::Visitor;

pub fn routes(app_state: &AppState, features: Features) -> Router<AppState> {
    // Genetic mutation routes (require moderator+ auth)
    let genetic_mutation_routes = Router::new()
        .route("/genetic/train", post(genetic_train))
        .route("/genetic/stop", post(genetic_stop))
        .route("/genetic/reset", post(genetic_reset))
        .route("/genetic/load", post(genetic_load))
        .route("/genetic/saved", post(genetic_save))
        .route("/genetic/saved/import", post(genetic_import))
        .route("/genetic/saved/{name}", delete(genetic_saved_delete))
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            crate::auth::middleware::require_moderator_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            (features.genetic_training, ServerError::TrainingOff),
            features::gone_unless,
        ));
    // Pages from before ask for the newest network, or for a saved one by its name.
    let genetic_saved_model = if features.genetic_training {
        get(genetic_saved_model)
    } else {
        get(genetic_model)
    };

    Router::new()
        .route("/genetic/model", get(genetic_model))
        .route("/genetic/status", get(genetic_status))
        .route("/genetic/saved", get(genetic_saved_list))
        .route("/genetic/saved/{name}/model", genetic_saved_model)
        .merge(genetic_mutation_routes)
}

async fn genetic_model(State(state): State<AppState>) -> Json<genetic::GeneticModelData> {
    let s = state.genetic.lock().await;
    Json(s.model_data())
}

#[derive(Deserialize)]
#[serde(tag = "mode")]
enum TrainRequest {
    #[serde(rename = "generations")]
    ForGenerations {
        generations: usize,
        #[serde(default)]
        unlimited: bool,
    },
    #[serde(rename = "until_generation")]
    UntilGeneration {
        target_generation: usize,
        #[serde(default)]
        unlimited: bool,
    },
    #[serde(rename = "until_fitness")]
    UntilFitness {
        target_fitness: f64,
        max_generations: Option<usize>,
        #[serde(default)]
        unlimited: bool,
    },
}

async fn genetic_train(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Visitor(ip): Visitor,
    Json(req): Json<TrainRequest>,
) -> Result<Json<genetic::TrainingStatus>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    if s.is_training {
        return Ok(Json(s.status()));
    }

    // Only allow unlimited training from localhost
    let is_local = addr.ip().is_loopback() && ip.is_loopback();

    let (generations, mode, target_fitness) = match req {
        TrainRequest::ForGenerations {
            generations,
            unlimited,
        } => {
            let gens = if unlimited && is_local {
                generations.min(10_000_000)
            } else {
                generations.min(50_000)
            };
            (gens, "generations".to_string(), 0.0)
        }
        TrainRequest::UntilGeneration {
            target_generation,
            unlimited,
        } => {
            let current = s.generation;
            if target_generation <= current {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Target generation {target_generation} must be greater than current generation {current}"
                    ),
                ));
            }
            let gens = if unlimited && is_local {
                (target_generation - current).min(10_000_000)
            } else {
                (target_generation - current).min(50_000)
            };
            (gens, "until_generation".to_string(), 0.0)
        }
        TrainRequest::UntilFitness {
            target_fitness,
            max_generations,
            unlimited,
        } => {
            let allow_unlimited = unlimited && is_local;
            let default_cap = if allow_unlimited { 10_000_000 } else { 50_000 };
            let max_cap = if allow_unlimited { 10_000_000 } else { 50_000 };
            let cap = max_generations.unwrap_or(default_cap).min(max_cap);
            (cap, "until_fitness".to_string(), target_fitness)
        }
    };

    s.is_training = true;
    s.training_start_generation = s.generation;
    s.training_target_generation = s.generation.saturating_add(generations);
    s.training_mode = mode;
    s.training_target_fitness = target_fitness;
    s.training_start_fitness = if s.best_fitness.is_finite() {
        s.best_fitness
    } else {
        0.0
    };
    s.training_started_at = Some(std::time::Instant::now());
    s.training_last_gen_elapsed_ms = 0;
    let status = s.status();
    drop(s);

    let genetic = state.genetic.clone();
    tokio::spawn(async move {
        genetic::train_generations(genetic, generations).await;
    });

    Ok(Json(status))
}

async fn genetic_stop(State(state): State<AppState>) -> Json<genetic::TrainingStatus> {
    let mut s = state.genetic.lock().await;
    if s.is_training {
        s.is_training = false;
        // training_started_at is cleared by the training loop when it detects is_training=false
    }
    Json(s.status())
}

async fn genetic_reset(
    State(state): State<AppState>,
) -> Result<Json<genetic::TrainingStatus>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    if s.is_training {
        return Err((
            StatusCode::CONFLICT,
            "Cannot reset while training is in progress. Stop training first.".to_string(),
        ));
    }
    s.reset();
    Ok(Json(s.status()))
}

async fn genetic_load(
    State(state): State<AppState>,
    Json(req): Json<SaveRequest>,
) -> Result<Json<genetic::TrainingStatus>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    if s.is_training {
        return Err((
            StatusCode::CONFLICT,
            "Cannot load while training is in progress. Stop training first.".to_string(),
        ));
    }
    let name = req
        .name
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "name is required".to_string()))?;
    s.load_saved(&name)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(s.status()))
}

async fn genetic_saved_list(
    State(state): State<AppState>,
) -> Json<Vec<genetic::SavedGenerationInfo>> {
    let s = state.genetic.lock().await;
    Json(s.list_saved_generations())
}

#[derive(Deserialize)]
struct SaveRequest {
    name: Option<String>,
}

async fn genetic_save(
    State(state): State<AppState>,
    Json(req): Json<SaveRequest>,
) -> Result<Json<genetic::SavedGenerationInfo>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    s.save_generation(req.name)
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

async fn genetic_saved_delete(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    s.delete_saved_generation(&name)
        .map(|()| Json(serde_json::json!({ "deleted": name })))
        .map_err(|e| (StatusCode::NOT_FOUND, e))
}

#[derive(Deserialize)]
struct ImportRequest {
    name: String,
    genome: Vec<f32>,
    generation: Option<usize>,
    total_games_trained: Option<usize>,
    best_fitness: Option<f64>,
    lineage_hash: Option<String>,
    architecture_version: Option<u32>,
}

async fn genetic_import(
    State(state): State<AppState>,
    Json(req): Json<ImportRequest>,
) -> Result<Json<genetic::SavedGenerationInfo>, (StatusCode, String)> {
    let mut s = state.genetic.lock().await;
    s.import_generation(
        req.name,
        req.genome,
        req.generation.unwrap_or(0),
        req.total_games_trained.unwrap_or(0),
        req.best_fitness.unwrap_or(0.0),
        req.lineage_hash,
        req.architecture_version,
    )
    .map(Json)
    .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

async fn genetic_saved_model(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<genetic::GeneticModelData>, (StatusCode, String)> {
    let s = state.genetic.lock().await;
    s.get_saved_generation_model(&name)
        .map(Json)
        .map_err(|e| (StatusCode::NOT_FOUND, e))
}

pub async fn genetic_status(State(state): State<AppState>) -> Json<genetic::TrainingStatus> {
    let s = state.genetic.lock().await;
    Json(s.status())
}
