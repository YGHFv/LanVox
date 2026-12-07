use axum::{
    extract::{rejection::JsonRejection, DefaultBodyLimit, Path, Request, State},
    http::{header, HeaderValue, Method, StatusCode, Uri},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use lanvox_proto::NetworkMode;
use serde::Deserialize;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::{
    auth::Authenticated,
    error::ApiError,
    models::{LobbyRoom, ServerHealth, ServerSession},
    state::ServerState,
};

/// Build the actual HTTP application, also used by port-based integration tests.
pub fn router(state: ServerState) -> Router {
    let additional_origins = state.allowed_origins();
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin, _| {
            allowed_local_origin(origin)
                || origin
                    .to_str()
                    .is_ok_and(|value| additional_origins.iter().any(|allowed| allowed == value))
        }))
        .allow_methods([Method::GET, Method::POST, Method::DELETE])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        .max_age(std::time::Duration::from_secs(600));
    // No cookies or credentialed CORS: clients explicitly provide Bearer tokens.
    Router::new()
        .route("/healthz", get(health))
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/rooms", get(rooms).post(create_room))
        .route(
            "/api/v1/rooms/{room_id}",
            axum::routing::delete(delete_room),
        )
        .route("/api/v1/rooms/{room_id}/presence", post(presence))
        .route("/api/v1/rooms/{room_id}/invite", post(invite))
        .fallback(|| async { ApiError::not_found("API endpoint not found.") })
        .method_not_allowed_fallback(|| async {
            ApiError::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "HTTP method not allowed.",
            )
        })
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn(no_store))
        .layer(cors)
        .with_state(state)
}

fn allowed_local_origin(origin: &HeaderValue) -> bool {
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if origin == "tauri://localhost" {
        return true;
    }
    let Ok(uri) = origin.parse::<Uri>() else {
        return false;
    };
    matches!(uri.scheme_str(), Some("http" | "https"))
        && matches!(
            uri.host(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1" | "tauri.localhost")
        )
}

async fn no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn payload<T>(json: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    json.map(|Json(value)| value)
        .map_err(|error| ApiError::new(error.status(), "invalid_request", error.body_text()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegisterRequest {
    username: String,
    password: String,
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateRoomRequest {
    room_name: String,
    #[serde(default = "default_mode")]
    mode: NetworkMode,
    #[serde(default = "default_max_members")]
    max_members: u16,
}

fn default_mode() -> NetworkMode {
    NetworkMode::EasyTier
}

fn default_max_members() -> u16 {
    12
}

#[derive(Deserialize)]
struct PresenceRequest {
    online: bool,
}

#[derive(Deserialize)]
struct InviteRequest {
    username: String,
}

async fn register(
    State(state): State<ServerState>,
    json: Result<Json<RegisterRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ServerSession>), ApiError> {
    let request = payload(json)?;
    let session = state
        .register(request.username, request.password, request.display_name)
        .await?;
    Ok((StatusCode::CREATED, Json(session)))
}

async fn login(
    State(state): State<ServerState>,
    json: Result<Json<LoginRequest>, JsonRejection>,
) -> Result<Json<ServerSession>, ApiError> {
    let request = payload(json)?;
    Ok(Json(state.login(request.username, request.password).await?))
}

async fn me(State(state): State<ServerState>, auth: Authenticated) -> Json<ServerSession> {
    Json(state.me(auth).await)
}

async fn rooms(State(state): State<ServerState>, _auth: Authenticated) -> Json<Vec<LobbyRoom>> {
    Json(state.rooms().await)
}

async fn create_room(
    State(state): State<ServerState>,
    auth: Authenticated,
    json: Result<Json<CreateRoomRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<LobbyRoom>), ApiError> {
    let request = payload(json)?;
    Ok((
        StatusCode::CREATED,
        Json(
            state
                .create_room(auth, request.room_name, request.mode, request.max_members)
                .await?,
        ),
    ))
}

async fn delete_room(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path(room_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.delete_room(auth, &room_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn presence(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path(room_id): Path<String>,
    json: Result<Json<PresenceRequest>, JsonRejection>,
) -> Result<Json<LobbyRoom>, ApiError> {
    Ok(Json(
        state
            .presence(auth, &room_id, payload(json)?.online)
            .await?,
    ))
}

async fn invite(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path(room_id): Path<String>,
    json: Result<Json<InviteRequest>, JsonRejection>,
) -> Result<Json<LobbyRoom>, ApiError> {
    Ok(Json(
        state
            .invite(auth, &room_id, &payload(json)?.username)
            .await?,
    ))
}

async fn health(State(state): State<ServerState>) -> Json<ServerHealth> {
    Json(state.health().await)
}
