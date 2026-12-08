use std::time::Duration;

use axum::{
    extract::{rejection::JsonRejection, DefaultBodyLimit, FromRequestParts, Path, Request, State},
    handler::Handler,
    http::{header, request::Parts, HeaderValue, Method, StatusCode, Uri},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive},
        Response, Sse,
    },
    routing::{delete, get, patch, post},
    Json, Router,
};
use futures_util::{stream, Stream};
use lanvox_proto::NetworkMode;
use serde::Deserialize;
use tokio::sync::broadcast;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::{
    admin_ui,
    auth::{Authenticated, EventAuthenticated},
    error::ApiError,
    models::{
        AdminAccountSummary, AdminOverview, EasyTierNodeGroup, LobbyRoom, Role, RoomAnnouncements,
        RoomIpv6AssistPool, ServerEvent, ServerHealth, ServerSession,
    },
    state::{EasyTierGroupInput, EasyTierGroupPatch, ServerState},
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
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        .max_age(std::time::Duration::from_secs(600));
    // No cookies or credentialed CORS: clients explicitly provide Bearer tokens.
    Router::new()
        .route("/", get(admin_ui::index))
        .route("/admin", get(admin_ui::index))
        .route("/admin/", get(admin_ui::index))
        .route("/admin/styles.css", get(admin_ui::styles))
        .route("/admin/app.js", get(admin_ui::app_js))
        .route("/api/v1/admin/overview", get(admin_overview))
        .route(
            "/api/v1/admin/easytier-groups",
            get(admin_easytier_groups)
                .post(admin_create_easytier_group)
                .put(admin_replace_easytier_groups.layer(DefaultBodyLimit::max(64 * 1024))),
        )
        .route(
            "/api/v1/admin/easytier-groups/reset",
            post(admin_reset_easytier_groups),
        )
        .route(
            "/api/v1/admin/easytier-groups/{group_id}",
            patch(admin_patch_easytier_group).delete(admin_delete_easytier_group),
        )
        .route(
            "/api/v1/admin/accounts/{user_id}/role",
            patch(admin_set_account_role),
        )
        .route(
            "/api/v1/admin/accounts/{user_id}",
            delete(admin_delete_account),
        )
        .route("/healthz", get(health))
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/profile", patch(profile))
        .route("/api/v1/events", get(events))
        .route("/api/v1/rooms", get(rooms).post(create_room))
        .route("/api/v1/rooms/{room_id}", delete(delete_room))
        .route(
            "/api/v1/rooms/{room_id}/members/{username}",
            delete(remove_member),
        )
        .route(
            "/api/v1/rooms/{room_id}/announcements",
            get(announcements).post(publish_announcement),
        )
        .route(
            "/api/v1/rooms/{room_id}/ipv6-assist",
            get(ipv6_assist)
                .post(publish_ipv6_assist)
                .delete(withdraw_ipv6_assist),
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
#[serde(rename_all = "camelCase")]
struct AnnouncementRequest {
    peer_id: String,
    payload: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ipv6AssistRequest {
    peer_id: String,
    ipv6_urls: Vec<String>,
    #[serde(default = "default_relay_capable")]
    relay_capable: bool,
}

fn default_relay_capable() -> bool {
    true
}

#[derive(Deserialize)]
struct PresenceRequest {
    online: bool,
}

#[derive(Deserialize)]
struct InviteRequest {
    username: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileRequest {
    display_name: String,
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

async fn me(
    State(state): State<ServerState>,
    auth: Authenticated,
) -> Result<Json<ServerSession>, ApiError> {
    Ok(Json(state.me(auth).await?))
}

async fn logout(
    State(state): State<ServerState>,
    auth: Authenticated,
) -> Result<StatusCode, ApiError> {
    state.logout(auth).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn profile(
    State(state): State<ServerState>,
    auth: Authenticated,
    json: Result<Json<ProfileRequest>, JsonRejection>,
) -> Result<Json<ServerSession>, ApiError> {
    let request = payload(json)?;
    Ok(Json(
        state.update_profile(auth, request.display_name).await?,
    ))
}

async fn events(
    State(state): State<ServerState>,
    EventAuthenticated(auth): EventAuthenticated,
) -> Result<Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>>, ApiError> {
    let (revision, receiver) = state.subscribe_events().await;
    if !state.session_is_active(&auth).await {
        return Err(ApiError::unauthorized());
    }
    let connected = Event::default()
        .event("connected")
        .json_data(ServerEvent::Connected { revision })
        .map_err(ApiError::internal)?;
    let stream = event_stream(state, auth, receiver, connected);
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

fn event_stream(
    state: ServerState,
    auth: Authenticated,
    receiver: broadcast::Receiver<ServerEvent>,
    connected: Event,
) -> impl Stream<Item = Result<Event, std::convert::Infallible>> {
    stream::unfold(
        (state, auth, receiver, Some(connected)),
        |(state, auth, mut receiver, initial)| async move {
            if let Some(event) = initial {
                return Some((Ok(event), (state, auth, receiver, None)));
            }
            loop {
                let received = tokio::time::timeout(Duration::from_secs(15), receiver.recv()).await;
                if !state.session_is_active(&auth).await {
                    return None;
                }
                let update = match received {
                    Ok(Ok(event)) => event,
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                        // A slow client may have missed changes to several rooms.
                        // Replace its backlog with one global invalidation and an
                        // atomic subscription to everything after that revision.
                        let (revision, fresh_receiver) = state.subscribe_events().await;
                        receiver = fresh_receiver;
                        ServerEvent::RoomsUpdated {
                            revision,
                            room_id: None,
                        }
                    }
                    Ok(Err(broadcast::error::RecvError::Closed)) => return None,
                    Err(_) => continue,
                };
                let event = match Event::default()
                    .event(update.event_name())
                    .json_data(update)
                {
                    Ok(event) => event,
                    Err(error) => {
                        tracing::error!(%error, "Could not serialize SSE event");
                        return None;
                    }
                };
                return Some((Ok(event), (state, auth, receiver, None)));
            }
        },
    )
}

async fn rooms(State(state): State<ServerState>, _auth: Authenticated) -> Json<Vec<LobbyRoom>> {
    Json(state.rooms().await)
}

async fn announcements(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path(room_id): Path<String>,
) -> Result<Json<RoomAnnouncements>, ApiError> {
    Ok(Json(state.announcements(auth, &room_id).await?))
}

async fn publish_announcement(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path(room_id): Path<String>,
    json: Result<Json<AnnouncementRequest>, JsonRejection>,
) -> Result<Json<RoomAnnouncements>, ApiError> {
    let request = payload(json)?;
    Ok(Json(
        state
            .publish_announcement(auth, &room_id, request.peer_id, request.payload)
            .await?,
    ))
}

async fn ipv6_assist(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path(room_id): Path<String>,
) -> Result<Json<RoomIpv6AssistPool>, ApiError> {
    Ok(Json(state.ipv6_assist(auth, &room_id).await?))
}

async fn publish_ipv6_assist(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path(room_id): Path<String>,
    json: Result<Json<Ipv6AssistRequest>, JsonRejection>,
) -> Result<Json<RoomIpv6AssistPool>, ApiError> {
    let request = payload(json)?;
    Ok(Json(
        state
            .publish_ipv6_assist(
                auth,
                &room_id,
                request.peer_id,
                request.ipv6_urls,
                request.relay_capable,
            )
            .await?,
    ))
}

async fn withdraw_ipv6_assist(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path(room_id): Path<String>,
) -> Result<Json<RoomIpv6AssistPool>, ApiError> {
    Ok(Json(state.withdraw_ipv6_assist(auth, &room_id).await?))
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

async fn remove_member(
    State(state): State<ServerState>,
    auth: Authenticated,
    Path((room_id, username)): Path<(String, String)>,
) -> Result<Json<LobbyRoom>, ApiError> {
    Ok(Json(state.remove_member(auth, &room_id, &username).await?))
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

/// Reject non-owners before parsing JSON, including malformed mutation payloads.
struct OwnerAuthenticated(Authenticated);

impl FromRequestParts<ServerState> for OwnerAuthenticated {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &ServerState) -> Result<Self, ApiError> {
        let auth = Authenticated::from_request_parts(parts, state).await?;
        if auth.account.role != Role::Owner {
            return Err(ApiError::forbidden(
                "Only server owners can administer this server.",
            ));
        }
        Ok(Self(auth))
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ReplaceEasyTierGroupsRequest {
    Groups(Vec<EasyTierGroupInput>),
    Wrapped { groups: Vec<EasyTierGroupInput> },
}

#[derive(Deserialize)]
struct AccountRoleRequest {
    role: Role,
}

async fn admin_overview(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
) -> Result<Json<AdminOverview>, ApiError> {
    Ok(Json(state.admin_overview(auth).await?))
}

async fn admin_easytier_groups(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
) -> Result<Json<Vec<EasyTierNodeGroup>>, ApiError> {
    Ok(Json(state.admin_easytier_groups(auth).await?))
}

async fn admin_create_easytier_group(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
    json: Result<Json<EasyTierGroupInput>, JsonRejection>,
) -> Result<(StatusCode, Json<EasyTierNodeGroup>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(
            state
                .admin_create_easytier_group(auth, payload(json)?)
                .await?,
        ),
    ))
}

async fn admin_patch_easytier_group(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
    Path(group_id): Path<String>,
    json: Result<Json<EasyTierGroupPatch>, JsonRejection>,
) -> Result<Json<EasyTierNodeGroup>, ApiError> {
    Ok(Json(
        state
            .admin_patch_easytier_group(auth, &group_id, payload(json)?)
            .await?,
    ))
}

async fn admin_delete_easytier_group(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
    Path(group_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.admin_delete_easytier_group(auth, &group_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn admin_replace_easytier_groups(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
    json: Result<Json<ReplaceEasyTierGroupsRequest>, JsonRejection>,
) -> Result<Json<Vec<EasyTierNodeGroup>>, ApiError> {
    let (ReplaceEasyTierGroupsRequest::Groups(groups)
    | ReplaceEasyTierGroupsRequest::Wrapped { groups }) = payload(json)?;
    Ok(Json(
        state.admin_replace_easytier_groups(auth, groups).await?,
    ))
}

async fn admin_reset_easytier_groups(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
) -> Result<Json<Vec<EasyTierNodeGroup>>, ApiError> {
    Ok(Json(state.admin_reset_easytier_groups(auth).await?))
}

async fn admin_set_account_role(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
    Path(user_id): Path<String>,
    json: Result<Json<AccountRoleRequest>, JsonRejection>,
) -> Result<Json<AdminAccountSummary>, ApiError> {
    Ok(Json(
        state
            .admin_set_account_role(auth, &user_id, payload(json)?.role)
            .await?,
    ))
}

async fn admin_delete_account(
    State(state): State<ServerState>,
    OwnerAuthenticated(auth): OwnerAuthenticated,
    Path(user_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.admin_delete_account(auth, &user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn health(State(state): State<ServerState>) -> Json<ServerHealth> {
    Json(state.health().await)
}
