use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// Server error type replacing String errors throughout the codebase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", content = "detail")]
pub enum ServerError {
    // Room errors
    RoomNotFound,
    RoomFull,
    RoomCodeInvalid,
    MaxRoomsReached,
    PartyLinkInvalid,

    // User errors
    UserNotFound,

    // Game/leaderboard errors
    GameNotFound,
    /// A shared replay is there, but this version cannot read it.
    ReplayUnreadable,

    // Slot/player errors
    InvalidSlot(usize),
    SlotEmpty,
    SlotOccupied,
    CannotModifyCreator,
    CannotBanSameIp,

    // Game state errors
    NotInLobby,
    NotInGame,
    NotYourTurn,
    GameNotStarted,
    GameAlreadyStarted,
    NotAllSlotsFilled,
    NotAllReady,

    // Action errors
    InvalidAction(String),
    InvalidPosition(usize),

    // Permission errors
    NotHost,
    Unauthorized,
    Forbidden,
    Banned,

    // Rate limiting
    RateLimited,

    // Validation errors
    PlayerNameTooLong,
    PlayerNameEmpty,
    InvalidTurnTimer,
    InvalidDisconnectTimeout,
    InvalidNumPlayers,
    InvalidStrategy(String),
    InvalidRules(String),

    // Internal
    InternalError(String),

    // Deploy quiesce (§8.5): retry after the given number of milliseconds.
    Paused(u64),
    Updating,
    /// The caller's sign-in can't be checked while the connection to accounts
    /// is down, which says nothing about the caller.
    AccountsUnreachable,
    /// `game-admin drain on`: no new games until the pending deploy lands.
    Draining,

    /// Legacy local accounts are retired once shared accounts are enabled.
    Gone,
    /// The Genetic bot has a fixed network now (`features::Features::genetic_training`).
    TrainingOff,

    /// Matchmade rooms (design §10.2) are reserved and cannot be reconfigured.
    MatchmadeRoom,
}

impl ServerError {
    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::Paused(_) | Self::Updating | Self::AccountsUnreachable | Self::Draining => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            Self::Gone | Self::TrainingOff => StatusCode::GONE,
            Self::RoomNotFound => StatusCode::NOT_FOUND,
            Self::UserNotFound => StatusCode::NOT_FOUND,
            Self::GameNotFound => StatusCode::NOT_FOUND,
            Self::ReplayUnreadable => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Banned | Self::Forbidden => StatusCode::FORBIDDEN,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::InternalError(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::RoomFull | Self::MaxRoomsReached => StatusCode::CONFLICT,
            _ => StatusCode::BAD_REQUEST,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::RoomNotFound => "Room not found".into(),
            Self::UserNotFound => "User not found".into(),
            Self::GameNotFound => "Game not found".into(),
            Self::ReplayUnreadable => {
                "This replay was recorded by another version of the game".into()
            }
            Self::RoomFull => "Room is full".into(),
            Self::RoomCodeInvalid => "Invalid room code format".into(),
            Self::MaxRoomsReached => "Maximum number of rooms reached".into(),
            Self::PartyLinkInvalid => "This party link is not valid".into(),
            Self::InvalidSlot(s) => format!("Invalid slot: {s}"),
            Self::SlotEmpty => "Slot is already empty".into(),
            Self::SlotOccupied => "Slot is occupied".into(),
            Self::CannotModifyCreator => "Cannot modify the room creator".into(),
            Self::CannotBanSameIp => "Cannot ban this player — they share your IP address".into(),
            Self::NotInLobby => "Cannot perform this action during game".into(),
            Self::NotInGame => "No game in progress".into(),
            Self::NotYourTurn => "Not your turn".into(),
            Self::GameNotStarted => "Game has not started".into(),
            Self::GameAlreadyStarted => "Game has already started".into(),
            Self::NotAllSlotsFilled => "Not all player slots are filled".into(),
            Self::NotAllReady => "All players must be ready to start".into(),
            Self::InvalidAction(msg) => format!("Invalid action: {msg}"),
            Self::InvalidPosition(p) => format!("Invalid position: {p}"),
            Self::NotHost => "Only the host can perform this action".into(),
            Self::Unauthorized => "Unauthorized".into(),
            Self::Forbidden => "Forbidden — insufficient permissions".into(),
            Self::Banned => "You are banned from this room".into(),
            Self::RateLimited => "Too many requests, please slow down".into(),
            Self::PlayerNameTooLong => "Player name must be 32 characters or fewer".into(),
            Self::PlayerNameEmpty => "Player name cannot be empty".into(),
            Self::InvalidTurnTimer => "Turn timer must be between 10 and 300 seconds".into(),
            Self::InvalidDisconnectTimeout => {
                "Disconnect timeout must be between 10 and 300 seconds".into()
            }
            Self::InvalidNumPlayers => "Number of players must be between 2 and 8".into(),
            Self::InvalidStrategy(s) => format!("Unknown strategy: {s}"),
            Self::InvalidRules(r) => format!("Unknown rules: {r}"),
            Self::InternalError(msg) => format!("Internal error: {msg}"),
            Self::Paused(_) => "Server is updating; your move will be retried".into(),
            Self::Updating => "Server is updating, please try again shortly".into(),
            Self::AccountsUnreachable => "Accounts is reconnecting. Try again in a moment.".into(),
            Self::Draining => {
                "New games are paused for a server update; games in progress continue".into()
            }
            Self::Gone => "Skyjo accounts moved to the shared account service".into(),
            Self::TrainingOff => "Genetic has finished learning and is not trained any more".into(),
            Self::MatchmadeRoom => "This room was created by matchmaking and is reserved".into(),
        }
    }
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for ServerError {}

impl IntoResponse for ServerError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let code = match &self {
            Self::Paused(_) => "Paused".to_string(),
            other => format!("{other:?}"),
        };
        let mut body = serde_json::json!({
            "error": {
                "code": code,
                "message": self.message(),
            }
        });
        if let Self::Paused(ms) = self {
            body["error"]["retry_after_ms"] = ms.into();
        }
        (status, axum::Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_to_http_status_codes() {
        assert_eq!(
            ServerError::RoomNotFound.status_code(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ServerError::Unauthorized.status_code(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(ServerError::Banned.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(
            ServerError::RateLimited.status_code(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            ServerError::InternalError("test".into()).status_code(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(ServerError::RoomFull.status_code(), StatusCode::CONFLICT);
        assert_eq!(
            ServerError::InvalidSlot(5).status_code(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ServerError::NotYourTurn.status_code(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ServerError::GameNotFound.status_code(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ServerError::NotAllReady.status_code(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn error_messages_not_empty() {
        let errors = vec![
            ServerError::RoomNotFound,
            ServerError::RoomFull,
            ServerError::InvalidSlot(0),
            ServerError::NotYourTurn,
            ServerError::Unauthorized,
            ServerError::RateLimited,
            ServerError::PlayerNameTooLong,
            ServerError::InvalidAction("test".into()),
            ServerError::NotAllReady,
            ServerError::NotAllSlotsFilled,
        ];
        for err in errors {
            assert!(!err.message().is_empty(), "Empty message for {:?}", err);
        }
    }

    #[test]
    fn error_display_matches_message() {
        let err = ServerError::RoomNotFound;
        assert_eq!(format!("{err}"), err.message());
    }

    #[test]
    fn not_all_ready_error_has_descriptive_message() {
        let err = ServerError::NotAllReady;
        assert!(err.message().contains("ready"));
        assert_eq!(format!("{err}"), err.message());
    }
}
