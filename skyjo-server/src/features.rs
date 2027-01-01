//! Features that are being removed (decided 2026-12-31). They are off by default, and each can be
//! turned on again with one setting until a later release removes the code. Nothing that is stored
//! depends on them: turning one off neither changes nor deletes anything.

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Json, Response};
use clap::Args;
use clap::builder::FalseyValueParser;
use serde::{Deserialize, Serialize};

use crate::error::ServerError;

/// As environment variables, `1` turns one on; empty, `0` and `false` leave it off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Args, Serialize, Deserialize)]
pub struct Features {
    /// Skyjo's own login, registration, settings and admin page. Shared accounts replaced them, and
    /// while those are on, its login answers 410 even with this.
    #[arg(long, env = "SKYJO_LEGACY_LOGIN", value_parser = FalseyValueParser::new())]
    pub legacy_login: bool,

    /// Training the Genetic bot, and its saved networks. Games use the fixed network either way.
    #[arg(long, env = "SKYJO_GENETIC_TRAINING", value_parser = FalseyValueParser::new())]
    pub genetic_training: bool,

    /// The list of everyone's online games. Off, people are only ever shown their own, and score
    /// sheets and replays open from their links as before.
    #[arg(long, env = "SKYJO_GAME_LIST", value_parser = FalseyValueParser::new())]
    pub game_list: bool,
}

/// `GET /api/features`: tells the pages of these features whether to show what was there.
pub async fn features(State(features): State<Features>) -> Json<Features> {
    Json(features)
}

/// For routes that answer 410 while their feature is off, before anyone's sign-in is looked at.
pub async fn gone_unless(
    State((on, answer)): State<(bool, ServerError)>,
    request: Request,
    next: Next,
) -> Response {
    if on {
        next.run(request).await
    } else {
        answer.into_response()
    }
}
