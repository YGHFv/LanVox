use std::{fs, path::Path, process::Command, time::Duration};

use lanvox_proto::{NetworkMode, RoomTicket};
use lanvox_server::{router, ServerConfig, ServerState};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};

const PASSWORD: &str = "a-real-test-password";

struct HttpServer {
    url: String,
    client: Client,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl HttpServer {
    async fn start(directory: &Path, config: ServerConfig) -> Self {
        let state = ServerState::open(directory, config)
            .await
            .expect("open state");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (shutdown, receiver) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, router(state))
                .with_graceful_shutdown(async {
                    let _ = receiver.await;
                })
                .await
                .unwrap();
        });
        Self {
            url,
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
            shutdown: Some(shutdown),
            task: Some(task),
        }
    }

    fn request(&self, method: Method, path: &str, token: Option<&str>) -> RequestBuilder {
        let request = self.client.request(method, format!("{}{path}", self.url));
        match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    async fn register(&self, username: &str) -> Value {
        body(self.request(Method::POST, "/api/v1/auth/register", None)
            .json(&json!({"username": username, "password": PASSWORD, "displayName": format!("Display {username}"), "role": "owner"}))
            .send().await.unwrap(), StatusCode::CREATED).await
    }

    async fn login(&self, username: &str) -> Value {
        body(
            self.request(Method::POST, "/api/v1/auth/login", None)
                .json(&json!({"username": username, "password": PASSWORD}))
                .send()
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await
    }

    async fn create_room(&self, token: &str, name: &str, mode: &str) -> Value {
        body(
            self.request(Method::POST, "/api/v1/rooms", Some(token))
                .json(&json!({"roomName": name, "mode": mode, "maxMembers": 6}))
                .send()
                .await
                .unwrap(),
            StatusCode::CREATED,
        )
        .await
    }

    async fn rooms(&self, token: &str) -> Vec<Value> {
        body(
            self.request(Method::GET, "/api/v1/rooms", Some(token))
                .send()
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await
        .as_array()
        .unwrap()
        .clone()
    }

    async fn presence(&self, token: &str, room_id: &str, online: bool) -> Value {
        body(
            self.request(
                Method::POST,
                &format!("/api/v1/rooms/{room_id}/presence"),
                Some(token),
            )
            .json(&json!({"online": online}))
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await
    }

    async fn invite(&self, token: &str, room_id: &str, username: &str) -> Value {
        body(
            self.request(
                Method::POST,
                &format!("/api/v1/rooms/{room_id}/invite"),
                Some(token),
            )
            .json(&json!({"username": username}))
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await
    }

    async fn announcements(&self, token: &str, room_id: &str) -> Value {
        body(
            self.request(
                Method::GET,
                &format!("/api/v1/rooms/{room_id}/announcements"),
                Some(token),
            )
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await
    }

    async fn announce(&self, token: &str, room_id: &str, peer_id: &str, payload: Value) -> Value {
        body(
            self.request(
                Method::POST,
                &format!("/api/v1/rooms/{room_id}/announcements"),
                Some(token),
            )
            .json(&json!({"peerId": peer_id, "payload": payload}))
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await
    }

    async fn ipv6_assist(&self, token: &str, room_id: &str) -> Value {
        body(
            self.request(
                Method::GET,
                &format!("/api/v1/rooms/{room_id}/ipv6-assist"),
                Some(token),
            )
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await
    }

    async fn assist(&self, token: &str, room_id: &str, peer_id: &str, urls: &[&str]) -> Value {
        body(
            self.request(
                Method::POST,
                &format!("/api/v1/rooms/{room_id}/ipv6-assist"),
                Some(token),
            )
            .json(&json!({"peerId": peer_id, "ipv6Urls": urls}))
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await
    }

    async fn withdraw_ipv6_assist(&self, token: &str, room_id: &str) -> Value {
        body(
            self.request(
                Method::DELETE,
                &format!("/api/v1/rooms/{room_id}/ipv6-assist"),
                Some(token),
            )
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await
    }

    async fn stop(mut self) {
        self.shutdown.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.task.take().unwrap())
            .await
            .unwrap()
            .unwrap();
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct EventStream {
    response: Response,
    buffered: Vec<u8>,
}

impl EventStream {
    async fn open(request: RequestBuilder) -> Self {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["cache-control"], "no-store");
        Self {
            response,
            buffered: Vec::new(),
        }
    }

    async fn next(&mut self) -> Value {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(end) = self.buffered.windows(2).position(|pair| pair == b"\n\n") {
                    let frame: Vec<_> = self.buffered.drain(..end + 2).collect();
                    let frame = std::str::from_utf8(&frame).expect("UTF-8 SSE frame");
                    let event = frame.lines().find_map(|line| line.strip_prefix("event: "));
                    let data = frame.lines().find_map(|line| line.strip_prefix("data: "));
                    if let Some(data) = data {
                        let value: Value = serde_json::from_str(data).expect("JSON SSE data");
                        assert_eq!(event, value["type"].as_str());
                        return value;
                    }
                    continue; // Ignore keep-alive comments.
                }
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .expect("read SSE chunk")
                    .expect("SSE stream ended before the expected event");
                self.buffered.extend_from_slice(&chunk);
                assert!(self.buffered.len() < 64 * 1024, "Unbounded SSE frame");
            }
        })
        .await
        .expect("timed out waiting for SSE event")
    }

    async fn expect_announcements(&mut self, revision: u64, room_id: &str) {
        assert_eq!(
            self.next().await,
            json!({"type": "announcements_updated", "revision": revision, "roomId": room_id})
        );
    }

    async fn expect_ipv6_assist(&mut self, revision: u64, room_id: &str) {
        assert_eq!(
            self.next().await,
            json!({"type": "ipv6_assist_updated", "revision": revision, "roomId": room_id})
        );
    }

    async fn expect_update(&mut self, revision: u64, room_id: Option<&str>) {
        let mut expected = json!({"type": "rooms_updated", "revision": revision});
        if let Some(room_id) = room_id {
            expected["roomId"] = json!(room_id);
        }
        assert_eq!(self.next().await, expected);
    }
}

async fn body(response: Response, expected: StatusCode) -> Value {
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, expected, "Unexpected HTTP response: {text}");
    serde_json::from_str(&text).expect("JSON response")
}

fn token(session: &Value) -> &str {
    session["token"].as_str().unwrap()
}
fn room_id(room: &Value) -> &str {
    room["roomId"].as_str().unwrap()
}
fn member<'a>(room: &'a Value, username: &str) -> &'a Value {
    room["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["username"] == username)
        .expect("remembered member")
}

#[tokio::test]
async fn registration_login_and_me_match_the_frontend_contract() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("Alice").await;
    assert_eq!(alice["account"]["username"], "alice");
    assert_eq!(alice["account"]["displayName"], "Display Alice");
    assert_eq!(alice["account"]["role"], "owner");
    assert!(alice["account"]["userId"]
        .as_str()
        .unwrap()
        .starts_with("usr-"));
    assert!(alice["account"]["loggedInAt"].as_u64().unwrap() > 1_700_000_000_000);
    assert_eq!(
        alice["expiresAt"].as_u64().unwrap() - alice["account"]["loggedInAt"].as_u64().unwrap(),
        3_600_000
    );
    assert_eq!(token(&alice).len(), 64);
    assert_eq!(alice["tokenType"], "Bearer");
    assert_eq!(alice["simulated"], false);
    assert_eq!(alice["lobbyRooms"], json!([]));
    assert_eq!(alice["assistEasyTierRelay"], "");
    assert_eq!(alice["assistTailscaleControlUrl"], "");
    assert_eq!(alice["sfuEndpoint"], "");
    let bob = server.register("bob").await;
    assert_eq!(
        bob["account"]["role"], "member",
        "Client-supplied role must be ignored"
    );
    let me_response = server
        .request(Method::GET, "/api/v1/auth/me", Some(token(&alice)))
        .send()
        .await
        .unwrap();
    assert_eq!(me_response.headers()["cache-control"], "no-store");
    let me = body(me_response, StatusCode::OK).await;
    assert_eq!(me["account"], alice["account"]);
    assert!(
        me.get("token").is_none(),
        "/me must not issue or renew tokens"
    );
    assert_eq!(me["expiresAt"], alice["expiresAt"]);
    let duplicate = body(
        server
            .request(Method::POST, "/api/v1/auth/register", None)
            .json(&json!({"username": " ALICE ", "password": PASSWORD}))
            .send()
            .await
            .unwrap(),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(duplicate["error"], "conflict");
    for (username, password) in [
        ("alice", "wrong-password"),
        ("alice", "no"),
        ("unknown", PASSWORD),
    ] {
        let response = server
            .request(Method::POST, "/api/v1/auth/login", None)
            .json(&json!({"username": username, "password": password}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
        body(response, StatusCode::UNAUTHORIZED).await;
    }
    let login = server.login("@ALICE").await;
    assert_eq!(login["account"]["userId"], alice["account"]["userId"]);
    assert_ne!(token(&login), token(&alice));
    let stored = fs::read_to_string(directory.path().join("state.json")).unwrap();
    assert!(!stored.contains(PASSWORD));
    assert!(!stored.contains(token(&alice)));
    let stored: Value = serde_json::from_str(&stored).unwrap();
    let hashes: Vec<_> = stored["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["passwordHash"].as_str().unwrap())
        .collect();
    assert!(hashes
        .iter()
        .all(|hash| hash.starts_with("$argon2id$v=19$")));
    assert_ne!(
        hashes[0], hashes[1],
        "Identical passwords must have unique salts"
    );
    assert!(alice["account"].get("passwordHash").is_none());
    server.stop().await;
}

#[tokio::test]
async fn logout_revokes_only_the_calling_session_and_returns_an_empty_body() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let first = server.register("alice").await;
    let second = server.login("alice").await;
    let response = server
        .request(Method::POST, "/api/v1/auth/logout", Some(token(&first)))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await.unwrap().is_empty());
    for (method, path) in [
        (Method::GET, "/api/v1/auth/me"),
        (Method::GET, "/api/v1/rooms"),
        (Method::POST, "/api/v1/auth/logout"),
        (Method::PATCH, "/api/v1/auth/profile"),
        (Method::GET, "/api/v1/events"),
    ] {
        body(
            server
                .request(method, path, Some(token(&first)))
                .json(&json!({"displayName": "Revoked"}))
                .send()
                .await
                .unwrap(),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    let current = body(
        server
            .request(Method::GET, "/api/v1/auth/me", Some(token(&second)))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(current["account"], second["account"]);
    assert_eq!(current["expiresAt"], second["expiresAt"]);
    server.stop().await;
}

#[tokio::test]
async fn profile_updates_return_a_session_propagate_memberships_and_survive_restart() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), assisted_config()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let another_session = server.login("alice").await;
    let owned = server.create_room(token(&alice), "Owned", "easytier").await;
    let joined = server.create_room(token(&bob), "Joined", "docker").await;
    server.invite(token(&bob), room_id(&joined), "alice").await;
    let before = server.rooms(token(&alice)).await;
    for display_name in [
        "".to_owned(),
        "   ".into(),
        "x".repeat(65),
        "bad\nname".into(),
        "bad\0name".into(),
    ] {
        body(
            server
                .request(Method::PATCH, "/api/v1/auth/profile", Some(token(&alice)))
                .json(&json!({"displayName": display_name}))
                .send()
                .await
                .unwrap(),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    assert_eq!(server.rooms(token(&alice)).await, before);
    let updated = body(
        server
            .request(Method::PATCH, "/api/v1/auth/profile", Some(token(&alice)))
            .json(&json!({"displayName": "  新しい Alice  "}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(updated["account"]["displayName"], "新しい Alice");
    for key in ["userId", "username", "role", "loggedInAt"] {
        assert_eq!(updated["account"][key], alice["account"][key]);
    }
    for key in [
        "expiresAt",
        "tokenType",
        "serverUrl",
        "assistEasyTierRelay",
        "assistTailscaleControlUrl",
        "sfuEndpoint",
        "simulated",
    ] {
        assert_eq!(updated[key], alice[key]);
    }
    assert!(
        updated.get("token").is_none(),
        "Profile changes must not renew credentials"
    );
    let rooms = server.rooms(token(&alice)).await;
    assert_eq!(updated["lobbyRooms"], json!(rooms));
    for (previous, room) in before.iter().zip(&rooms) {
        let mut expected = previous.clone();
        let membership = expected["members"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|member| member["username"] == "alice")
            .unwrap();
        membership["displayName"] = json!("新しい Alice");
        if room_id(room) == room_id(&owned) {
            expected["hostName"] = json!("新しい Alice");
        }
        assert_eq!(
            *room, expected,
            "Only the matching profile fields should change"
        );
    }
    for session in [&alice, &another_session] {
        let me = body(
            server
                .request(Method::GET, "/api/v1/auth/me", Some(token(session)))
                .send()
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert_eq!(me["account"]["displayName"], "新しい Alice");
        assert_eq!(
            me["account"]["loggedInAt"],
            session["account"]["loggedInAt"]
        );
        if token(session) == token(&alice) {
            assert_eq!(
                me, updated,
                "Profile and /me must return the same session shape"
            );
        }
    }
    server.stop().await;
    let restarted = HttpServer::start(directory.path(), assisted_config()).await;
    let login = restarted.login("alice").await;
    assert_eq!(login["account"]["displayName"], "新しい Alice");
    assert_eq!(restarted.rooms(token(&login)).await, rooms);
    restarted.stop().await;
}

#[tokio::test]
async fn remembered_members_can_leave_and_room_owners_can_kick_durably() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let admin = server.register("admin").await;
    let owner = server.register("owner").await;
    let alice = server.register("alice").await;
    server.register("bob").await;
    let outsider = server.register("outsider").await;
    let room = server
        .create_room(token(&owner), "Membership", "easytier")
        .await;
    let id = room_id(&room);
    for username in ["admin", "alice", "bob"] {
        server.invite(token(&owner), id, username).await;
    }
    server.presence(token(&alice), id, true).await;
    for caller in [&admin, &alice, &outsider] {
        body(
            server
                .request(
                    Method::DELETE,
                    &format!("/api/v1/rooms/{id}/members/bob"),
                    Some(token(caller)),
                )
                .send()
                .await
                .unwrap(),
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    let error = body(
        server
            .request(
                Method::DELETE,
                &format!("/api/v1/rooms/{id}/members/owner"),
                Some(token(&owner)),
            )
            .send()
            .await
            .unwrap(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert!(error["message"]
        .as_str()
        .unwrap()
        .contains("delete the room"));
    let left = body(
        server
            .request(
                Method::DELETE,
                &format!("/api/v1/rooms/{id}/members/alice"),
                Some(token(&alice)),
            )
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert!(!left["members"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["username"] == "alice"));
    assert_eq!(member(&left, "owner")["role"], "owner");
    let kicked = body(
        server
            .request(
                Method::DELETE,
                &format!("/api/v1/rooms/{id}/members/@BOB"),
                Some(token(&owner)),
            )
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(kicked["members"].as_array().unwrap().len(), 2);
    assert!(!kicked["members"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["username"] == "bob"));
    assert_eq!(server.rooms(token(&owner)).await, vec![kicked.clone()]);
    server.stop().await;
    let restarted = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let login = restarted.login("owner").await;
    assert_eq!(restarted.rooms(token(&login)).await, vec![kicked]);
    restarted.stop().await;
}

#[tokio::test]
async fn events_authenticate_two_bearer_clients_and_publish_committed_updates() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let mut bearer =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    let mut second_bearer =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&bob)))).await;
    for stream in [&mut bearer, &mut second_bearer] {
        assert_eq!(
            stream.next().await,
            json!({"type": "connected", "revision": 0})
        );
    }
    let room = server
        .create_room(token(&alice), "Live room", "easytier")
        .await;
    let id = room_id(&room);
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_update(1, Some(id)).await;
    }
    server.invite(token(&alice), id, "bob").await;
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_update(2, Some(id)).await;
    }
    server.presence(token(&bob), id, true).await;
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_update(3, Some(id)).await;
    }
    body(
        server
            .request(Method::PATCH, "/api/v1/auth/profile", Some(token(&bob)))
            .json(&json!({"displayName": "Live Bob"}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_update(4, None).await;
    }
    body(
        server
            .request(
                Method::DELETE,
                &format!("/api/v1/rooms/{id}/members/bob"),
                Some(token(&alice)),
            )
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_update(5, Some(id)).await;
    }
    let response = server
        .request(
            Method::DELETE,
            &format!("/api/v1/rooms/{id}"),
            Some(token(&alice)),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_update(6, Some(id)).await;
    }
    drop(bearer);
    drop(second_bearer);
    server.stop().await;
    let restarted = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let login = restarted.login("alice").await;
    let mut stream =
        EventStream::open(restarted.request(Method::GET, "/api/v1/events", Some(token(&login))))
            .await;
    assert_eq!(
        stream.next().await,
        json!({"type": "connected", "revision": 6})
    );
    let room = restarted
        .create_room(token(&login), "After restart", "docker")
        .await;
    stream.expect_update(7, Some(room_id(&room))).await;
    drop(stream);
    restarted.stop().await;
}

#[tokio::test]
async fn events_reject_missing_invalid_duplicate_and_revoked_credentials() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    for request in [
        server.request(Method::GET, "/api/v1/events", None),
        server.request(Method::GET, "/api/v1/events?token=", None),
        server.request(Method::GET, "/api/v1/events?token=invalid", None),
        server
            .request(Method::GET, "/api/v1/events", None)
            .query(&[("token", token(&alice))]),
        server
            .request(Method::GET, "/api/v1/events", Some(token(&alice)))
            .query(&[("token", token(&alice))]),
        server.request(
            Method::GET,
            "/api/v1/events?unused=value",
            Some(token(&alice)),
        ),
        server.request(
            Method::GET,
            "/api/v1/events?%74oken=invalid",
            Some(token(&alice)),
        ),
        server.request(Method::GET, "/api/v1/events", Some(&"f".repeat(64))),
        server
            .request(Method::GET, "/api/v1/events", Some("invalid"))
            .query(&[("token", token(&alice))]),
        server
            .request(Method::GET, "/api/v1/events", Some(token(&alice)))
            .header("authorization", "Bearer duplicate"),
        server
            .request(Method::GET, "/api/v1/events", None)
            .query(&[("token", token(&alice)), ("token", token(&alice))]),
        server
            .request(Method::GET, "/api/v1/auth/me", None)
            .query(&[("token", token(&alice))]),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
        assert_eq!(response.headers()["cache-control"], "no-store");
        let rejection = body(response, StatusCode::UNAUTHORIZED).await;
        assert_eq!(rejection["error"], "unauthorized");
        assert!(!rejection.to_string().contains(token(&alice)));
    }
    let mut stream =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    stream.next().await;
    let bob = server.register("bob").await;
    let response = server
        .request(Method::POST, "/api/v1/auth/logout", Some(token(&alice)))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    server
        .create_room(token(&bob), "Revocation wakeup", "docker")
        .await;
    let chunk = tokio::time::timeout(Duration::from_secs(5), stream.response.chunk())
        .await
        .unwrap()
        .unwrap();
    assert!(
        chunk.is_none(),
        "A revoked stream must not receive room invalidations"
    );
    drop(stream);
    body(
        server
            .request(Method::GET, "/api/v1/events", Some(token(&alice)))
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    body(
        server
            .request(Method::GET, "/api/v1/events", None)
            .query(&[("token", token(&alice))])
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    server.stop().await;
}

#[tokio::test]
async fn expired_bearer_cannot_reconnect_or_receive_a_committed_sse_update() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(
        directory.path(),
        ServerConfig {
            token_ttl: Duration::from_secs(1),
            ..Default::default()
        },
    )
    .await;
    let alice = server.register("alice").await;
    let mut stream =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    assert_eq!(
        stream.next().await,
        json!({"type":"connected", "revision":0})
    );
    // Real production expiry, bounded by the configured one-second TTL. A
    // later committed event wakes the stream without a 15-second idle wait.
    let expires_at = alice["expiresAt"].as_u64().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    tokio::time::sleep(Duration::from_millis(
        expires_at.saturating_sub(now).saturating_add(5),
    ))
    .await;
    for path in ["/api/v1/events", "/api/v1/auth/me"] {
        let response = server
            .request(Method::GET, path, Some(token(&alice)))
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
        let rejection = body(response, StatusCode::UNAUTHORIZED).await;
        assert!(!rejection.to_string().contains(token(&alice)));
    }
    let bob = server.register("bob").await;
    server
        .create_room(token(&bob), "Expiry wakeup", "easytier")
        .await;
    assert!(
        tokio::time::timeout(Duration::from_secs(3), stream.response.chunk())
            .await
            .unwrap()
            .unwrap()
            .is_none(),
        "An expired SSE stream must end before forwarding the next committed update"
    );
    drop(stream);
    server.stop().await;
}

#[tokio::test]
async fn announcements_require_bearer_auth_and_remembered_membership_without_an_admin_bypass() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let admin = server.register("admin").await;
    let alice = server.register("alice").await;
    let outsider = server.register("outsider").await;
    let room = server
        .create_room(token(&alice), "Private bindings", "easytier")
        .await;
    let path = format!("/api/v1/rooms/{}/announcements", room_id(&room));
    assert_eq!(admin["account"]["role"], "owner");

    for method in [Method::GET, Method::POST] {
        for request in [
            server.request(method.clone(), &path, None),
            server.request(method.clone(), &path, Some("invalid")),
            server.request(method.clone(), &path, Some(&"f".repeat(64))),
            server
                .request(method.clone(), &path, None)
                .query(&[("token", token(&alice))]),
            server
                .request(method.clone(), &path, Some(token(&alice)))
                .header("authorization", "Bearer duplicate"),
        ] {
            let response = request
                .json(&json!({"peerId": "peer", "payload": {}}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.headers()["www-authenticate"], "Bearer");
            body(response, StatusCode::UNAUTHORIZED).await;
        }
        for caller in [&admin, &outsider] {
            body(
                server
                    .request(method.clone(), &path, Some(token(caller)))
                    .json(&json!({"peerId": "peer", "payload": {}}))
                    .send()
                    .await
                    .unwrap(),
                StatusCode::FORBIDDEN,
            )
            .await;
        }
        for caller in [&alice, &admin, &outsider] {
            body(
                server
                    .request(
                        method.clone(),
                        "/api/v1/rooms/missing/announcements",
                        Some(token(caller)),
                    )
                    .json(&json!({"peerId": "peer", "payload": {}}))
                    .send()
                    .await
                    .unwrap(),
                StatusCode::NOT_FOUND,
            )
            .await;
        }
    }

    assert_eq!(
        server
            .request(Method::POST, "/api/v1/auth/logout", Some(token(&alice)))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    for method in [Method::GET, Method::POST] {
        body(
            server
                .request(method, &path, Some(token(&alice)))
                .json(&json!({"peerId": "peer", "payload": {}}))
                .send()
                .await
                .unwrap(),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    server.stop().await;
}

#[tokio::test]
async fn offline_members_exchange_opaque_announcements_with_authenticated_identity_and_ordered_events(
) {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let room = server
        .create_room(token(&alice), "Voice bindings", "easytier")
        .await;
    let id = room_id(&room);
    let invited = server.invite(token(&alice), id, "bob").await;
    assert!(invited["members"]
        .as_array()
        .unwrap()
        .iter()
        .all(|member| member["online"] == false));
    let empty = json!({"roomId": id, "announcements": []});
    assert_eq!(server.announcements(token(&alice), id).await, empty);
    assert_eq!(server.announcements(token(&bob), id).await, empty);
    let mut events =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&bob)))).await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 2})
    );

    // Authentication binds the publisher, while clients validate these opaque claims.
    let opaque = json!({"peer_id": "client-bound-id", "fingerprint": [3, 1, 4],
        "issued_at_ms": 1, "mac": [9, 2, 6], "nested": {"extensions": [true, null, "语音"]}});
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let published = body(
        server
            .request(
                Method::POST,
                &format!("/api/v1/rooms/{id}/announcements"),
                Some(token(&alice)),
            )
            .json(&json!({"peerId": "shared-id", "payload": opaque,
            "username": "bob", "displayName": "Forged", "updatedAt": 0}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let updated_at = published["announcements"][0]["updatedAt"].as_u64().unwrap();
    assert!(updated_at >= started);
    assert!(
        updated_at
            <= std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64
    );
    assert_eq!(
        published,
        json!({"roomId": id, "announcements": [{
            "username": "alice", "displayName": "Display alice", "peerId": "shared-id",
            "payload": opaque, "updatedAt": updated_at
        }]})
    );
    events.expect_announcements(3, id).await;

    // A peer ID is not a storage key: two members may claim the same opaque ID.
    let both = server
        .announce(token(&bob), id, "shared-id", json!(["bob", 42]))
        .await;
    assert_eq!(both["announcements"].as_array().unwrap().len(), 2);
    assert_eq!(both["announcements"][0], published["announcements"][0]);
    assert_eq!(both["announcements"][1]["username"], "bob");
    assert_eq!(both["announcements"][1]["displayName"], "Display bob");
    events.expect_announcements(4, id).await;
    let second_session = server.login("bob").await;
    let replaced = server
        .announce(
            token(&second_session),
            id,
            "bob-new-peer",
            json!({"replacement": true}),
        )
        .await;
    assert_eq!(replaced["announcements"].as_array().unwrap().len(), 2);
    assert_eq!(replaced["announcements"][0], published["announcements"][0]);
    assert_eq!(replaced["announcements"][1]["peerId"], "bob-new-peer");
    assert_eq!(
        replaced["announcements"][1]["payload"],
        json!({"replacement": true})
    );
    assert!(
        replaced["announcements"][1]["updatedAt"].as_u64().unwrap()
            >= both["announcements"][1]["updatedAt"].as_u64().unwrap()
    );
    events.expect_announcements(5, id).await;
    assert_eq!(server.announcements(token(&alice), id).await, replaced);

    body(
        server
            .request(Method::PATCH, "/api/v1/auth/profile", Some(token(&bob)))
            .json(&json!({"displayName": "Renamed Bob"}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    events.expect_update(6, None).await;
    let refreshed = server.announcements(token(&alice), id).await;
    assert_eq!(refreshed["announcements"][1]["displayName"], "Renamed Bob");
    assert_eq!(
        refreshed["announcements"][1]["updatedAt"],
        replaced["announcements"][1]["updatedAt"]
    );

    let other = server
        .create_room(token(&alice), "Other bindings", "docker")
        .await;
    events.expect_update(7, Some(room_id(&other))).await;
    assert_eq!(
        server.announcements(token(&alice), room_id(&other)).await,
        json!({"roomId": room_id(&other), "announcements": []})
    );
    assert_eq!(server.announcements(token(&alice), id).await, refreshed);
    drop(events);
    server.stop().await;
}

#[tokio::test]
async fn announcement_payload_and_peer_id_limits_are_byte_exact_and_fail_without_updates() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let room = server
        .create_room(token(&alice), "Bounded", "easytier")
        .await;
    let id = room_id(&room);
    let path = format!("/api/v1/rooms/{id}/announcements");
    let mut events =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 1})
    );
    for invalid in [
        json!({"peerId": "", "payload": {}}),
        json!({"peerId": "p".repeat(257), "payload": {}}),
        json!({"peerId": "é".repeat(129), "payload": {}}),
        json!({"payload": {}}),
        json!({"peerId": 12, "payload": {}}),
    ] {
        let response = server
            .request(Method::POST, &path, Some(token(&alice)))
            .json(&invalid)
            .send()
            .await
            .unwrap();
        assert!(matches!(
            response.status(),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        ));
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"],
            "invalid_request"
        );
    }
    body(
        server
            .request(Method::POST, &path, Some(token(&alice)))
            .header("content-type", "application/json")
            .body("{bad-json")
            .send()
            .await
            .unwrap(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let boundary = json!("x".repeat(4094)); // Includes the JSON string's two quotes.
    assert_eq!(serde_json::to_vec(&boundary).unwrap().len(), 4096);
    let accepted = server
        .announce(token(&alice), id, &"é".repeat(128), boundary.clone())
        .await;
    assert_eq!(accepted["announcements"][0]["payload"], boundary);
    assert_eq!(
        accepted["announcements"][0]["peerId"]
            .as_str()
            .unwrap()
            .len(),
        256
    );
    events.expect_announcements(2, id).await;
    for oversized in [json!("x".repeat(4095)), json!("声".repeat(1365))] {
        assert_eq!(serde_json::to_vec(&oversized).unwrap().len(), 4097);
        let error = body(
            server
                .request(Method::POST, &path, Some(token(&alice)))
                .json(&json!({"peerId": "replacement", "payload": oversized}))
                .send()
                .await
                .unwrap(),
            StatusCode::PAYLOAD_TOO_LARGE,
        )
        .await;
        assert_eq!(error["error"], "payload_too_large");
    }
    body(
        server
            .request(Method::POST, &path, Some(token(&alice)))
            .json(&json!({"peerId": "replacement", "payload": "x".repeat(17 * 1024)}))
            .send()
            .await
            .unwrap(),
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await;
    assert_eq!(server.announcements(token(&alice), id).await, accepted);
    let final_value = server.announce(token(&alice), id, "p", Value::Null).await;
    assert_eq!(final_value["announcements"][0]["payload"], Value::Null);
    events.expect_announcements(3, id).await; // Rejections did not publish or consume revisions.
    drop(events);
    server.stop().await;
}

#[tokio::test]
async fn announcements_are_removed_on_leave_kick_deletion_and_restart_and_never_persist_payloads() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let room = server
        .create_room(token(&alice), "Ephemeral bindings", "easytier")
        .await;
    let id = room_id(&room);
    let path = format!("/api/v1/rooms/{id}/announcements");
    server.invite(token(&alice), id, "bob").await;
    let alice_only = server
        .announce(
            token(&alice),
            id,
            "ephemeral-alice-peer",
            json!({"private": "never-persist-this-binding"}),
        )
        .await;
    server
        .announce(
            token(&bob),
            id,
            "ephemeral-bob-peer",
            json!({"private": true}),
        )
        .await;
    let mut events =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 4})
    );
    for (remover, removal_revision) in [(&bob, 5), (&alice, 9)] {
        body(
            server
                .request(
                    Method::DELETE,
                    &format!("/api/v1/rooms/{id}/members/bob"),
                    Some(token(remover)),
                )
                .send()
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        events.expect_update(removal_revision, Some(id)).await;
        events.expect_announcements(removal_revision, id).await;
        assert_eq!(server.announcements(token(&alice), id).await, alice_only);
        for method in [Method::GET, Method::POST] {
            body(
                server
                    .request(method, &path, Some(token(&bob)))
                    .json(&json!({"peerId": "forbidden", "payload": {}}))
                    .send()
                    .await
                    .unwrap(),
                StatusCode::FORBIDDEN,
            )
            .await;
        }
        server.invite(token(&alice), id, "bob").await;
        events.expect_update(removal_revision + 1, Some(id)).await;
        assert_eq!(server.announcements(token(&bob), id).await, alice_only);
        server
            .announce(token(&bob), id, "fresh-bob-peer", json!({"fresh": true}))
            .await;
        events.expect_announcements(removal_revision + 2, id).await;
        // Offline presence changes do not remove a remembered member's announcement.
        server.presence(token(&bob), id, false).await;
        events.expect_update(removal_revision + 3, Some(id)).await;
        assert_eq!(
            server.announcements(token(&alice), id).await["announcements"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    let persisted = fs::read_to_string(directory.path().join("state.json")).unwrap();
    let persisted_json: Value = serde_json::from_str(&persisted).unwrap();
    assert!(persisted_json.get("announcements").is_none());
    assert!(!persisted.contains("never-persist-this-binding"));
    assert!(!persisted.contains("ephemeral-alice-peer"));
    assert!(!persisted.contains("fresh-bob-peer"));
    drop(events);
    server.stop().await;

    let restarted = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = restarted.login("alice").await;
    let bob = restarted.login("bob").await;
    let empty = json!({"roomId": id, "announcements": []});
    assert_eq!(restarted.announcements(token(&alice), id).await, empty);
    assert_eq!(restarted.announcements(token(&bob), id).await, empty);
    let mut events =
        EventStream::open(restarted.request(Method::GET, "/api/v1/events", Some(token(&alice))))
            .await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 12})
    );
    restarted
        .announce(token(&alice), id, "post-restart-peer", json!({}))
        .await;
    events.expect_announcements(13, id).await;
    assert_eq!(
        restarted
            .request(
                Method::DELETE,
                &format!("/api/v1/rooms/{id}"),
                Some(token(&alice))
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    events.expect_update(14, Some(id)).await;
    events.expect_announcements(14, id).await;
    for method in [Method::GET, Method::POST] {
        body(
            restarted
                .request(method, &path, Some(token(&alice)))
                .json(&json!({"peerId": "deleted", "payload": {}}))
                .send()
                .await
                .unwrap(),
            StatusCode::NOT_FOUND,
        )
        .await;
    }
    let new_room = restarted
        .create_room(token(&alice), "Fresh room", "docker")
        .await;
    events.expect_update(15, Some(room_id(&new_room))).await;
    assert_eq!(
        restarted
            .announcements(token(&alice), room_id(&new_room))
            .await,
        json!({"roomId": room_id(&new_room), "announcements": []})
    );
    drop(events);
    restarted.stop().await;
}

#[tokio::test]
async fn ipv6_assist_requires_bearer_auth_and_remembered_membership_without_an_admin_bypass() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let admin = server.register("admin").await;
    let alice = server.register("alice").await;
    let outsider = server.register("outsider").await;
    let room = server
        .create_room(token(&alice), "Member IPv6 helpers", "easytier")
        .await;
    let path = format!("/api/v1/rooms/{}/ipv6-assist", room_id(&room));
    let publication = json!({"peerId": "peer", "ipv6Urls": ["udp://[240e::1]:11010"]});
    assert_eq!(admin["account"]["role"], "owner");

    for method in [Method::GET, Method::POST, Method::DELETE] {
        for request in [
            server.request(method.clone(), &path, None),
            server.request(method.clone(), &path, Some("invalid")),
            server.request(method.clone(), &path, Some(&"f".repeat(64))),
            server
                .request(method.clone(), &path, None)
                .query(&[("token", token(&alice))]),
            server
                .request(method.clone(), &path, Some(token(&alice)))
                .header("authorization", "Bearer duplicate"),
        ] {
            let response = request.json(&publication).send().await.unwrap();
            assert_eq!(response.headers()["www-authenticate"], "Bearer");
            let error = body(response, StatusCode::UNAUTHORIZED).await;
            assert_eq!(error["error"], "unauthorized");
        }
        for caller in [&admin, &outsider] {
            let error = body(
                server
                    .request(method.clone(), &path, Some(token(caller)))
                    .json(&publication)
                    .send()
                    .await
                    .unwrap(),
                StatusCode::FORBIDDEN,
            )
            .await;
            assert_eq!(error["error"], "forbidden");
        }
        for caller in [&alice, &admin, &outsider] {
            let error = body(
                server
                    .request(
                        method.clone(),
                        "/api/v1/rooms/missing/ipv6-assist",
                        Some(token(caller)),
                    )
                    .json(&publication)
                    .send()
                    .await
                    .unwrap(),
                StatusCode::NOT_FOUND,
            )
            .await;
            assert_eq!(error["error"], "not_found");
        }
    }
    assert_eq!(
        server
            .request(Method::POST, "/api/v1/auth/logout", Some(token(&alice)))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    for method in [Method::GET, Method::POST, Method::DELETE] {
        body(
            server
                .request(method, &path, Some(token(&alice)))
                .json(&publication)
                .send()
                .await
                .unwrap(),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    server.stop().await;
}

#[tokio::test]
async fn offline_members_upsert_canonical_ipv6_helpers_and_withdraw_with_ordered_sse() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let room = server
        .create_room(token(&alice), "IPv6 teammates", "easytier")
        .await;
    let id = room_id(&room);
    let invited = server.invite(token(&alice), id, "bob").await;
    assert!(invited["members"]
        .as_array()
        .unwrap()
        .iter()
        .all(|member| member["online"] == false));
    let empty = json!({"roomId": id, "helpers": []});
    assert_eq!(server.ipv6_assist(token(&alice), id).await, empty);
    assert_eq!(server.ipv6_assist(token(&bob), id).await, empty);
    let mut bearer =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    let mut second_bearer =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&bob)))).await;
    for stream in [&mut bearer, &mut second_bearer] {
        assert_eq!(
            stream.next().await,
            json!({"type": "connected", "revision": 2})
        );
    }
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let published = body(
        server
            .request(
                Method::POST,
                &format!("/api/v1/rooms/{id}/ipv6-assist"),
                Some(token(&alice)),
            )
            .json(&json!({
                "peerId": "  shared-peer  ",
                "ipv6Urls": [
                    "udp://[240E:0000:0000:0000:0000:0000:0000:0001]:011010",
                    "udp://[240e::1]:11010",
                    "tcp://[2606:4700:0000:0000:0000:0000:0000:1111]:11010",
                    "tcp://[2606:4700::1111]:11010"
                ],
                "username": "bob", "displayName": "Forged", "updatedAt": 0
            }))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let updated_at = published["helpers"][0]["updatedAt"].as_u64().unwrap();
    assert!(updated_at >= started);
    assert!(
        updated_at
            <= std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64
    );
    assert_eq!(
        published,
        json!({"roomId": id, "helpers": [{
            "username": "alice", "displayName": "Display alice", "peerId": "shared-peer",
            "ipv6Urls": ["udp://[240e::1]:11010", "tcp://[2606:4700::1111]:11010"],
            "relayCapable": true, "updatedAt": updated_at
        }]})
    );
    // The public models round-trip the exact camelCase HTTP contract.
    let typed: lanvox_server::models::RoomIpv6AssistPool =
        serde_json::from_value(published.clone()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), published);
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_ipv6_assist(3, id).await;
    }
    let both = server
        .assist(token(&bob), id, "shared-peer", &["udp://[240e::2]:11010"])
        .await;
    assert_eq!(both["helpers"].as_array().unwrap().len(), 2);
    assert_eq!(both["helpers"][0], published["helpers"][0]);
    assert_eq!(both["helpers"][1]["username"], "bob");
    assert_eq!(both["helpers"][1]["relayCapable"], true);
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_ipv6_assist(4, id).await;
    }
    // Upserts are keyed by authenticated username, not peer ID or session token.
    let second_session = server.login("bob").await;
    let replaced = body(
        server
            .request(
                Method::POST,
                &format!("/api/v1/rooms/{id}/ipv6-assist"),
                Some(token(&second_session)),
            )
            .json(&json!({"peerId": "bob-new-peer", "relayCapable": false,
                "ipv6Urls": ["tcp://[2606:4700::1001]:65535", "udp://[240e::3]:1"]}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(replaced["helpers"].as_array().unwrap().len(), 2);
    assert_eq!(replaced["helpers"][0], published["helpers"][0]);
    assert_eq!(replaced["helpers"][1]["peerId"], "bob-new-peer");
    assert_eq!(replaced["helpers"][1]["displayName"], "Display bob");
    assert_eq!(replaced["helpers"][1]["relayCapable"], false);
    assert_eq!(
        replaced["helpers"][1]["ipv6Urls"],
        json!(["tcp://[2606:4700::1001]:65535", "udp://[240e::3]:1"])
    );
    assert!(
        replaced["helpers"][1]["updatedAt"].as_u64().unwrap()
            >= both["helpers"][1]["updatedAt"].as_u64().unwrap()
    );
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_ipv6_assist(5, id).await;
    }
    assert_eq!(server.ipv6_assist(token(&alice), id).await, replaced);
    let bob_only = json!({"roomId": id, "helpers": [replaced["helpers"][1]]});
    assert_eq!(
        server.withdraw_ipv6_assist(token(&alice), id).await,
        bob_only
    );
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_ipv6_assist(6, id).await;
    }
    assert_eq!(
        server.withdraw_ipv6_assist(token(&alice), id).await,
        bob_only
    );
    assert_eq!(server.withdraw_ipv6_assist(token(&bob), id).await, empty);
    for stream in [&mut bearer, &mut second_bearer] {
        stream.expect_ipv6_assist(7, id).await;
    }
    assert_eq!(server.withdraw_ipv6_assist(token(&bob), id).await, empty);
    let republished = server
        .assist(
            token(&bob),
            id,
            "new-advertisement",
            &["udp://[240e::4]:11010"],
        )
        .await;
    assert_eq!(republished["helpers"].as_array().unwrap().len(), 1);
    for stream in [&mut bearer, &mut second_bearer] {
        // Idempotent DELETEs neither emit events nor consume revisions.
        stream.expect_ipv6_assist(8, id).await;
    }
    drop(bearer);
    drop(second_bearer);
    server.stop().await;
}

#[tokio::test]
async fn ipv6_assist_validates_every_url_and_peer_id_atomically_without_events() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let room = server
        .create_room(token(&alice), "Strict IPv6 URLs", "easytier")
        .await;
    let id = room_id(&room);
    let path = format!("/api/v1/rooms/{id}/ipv6-assist");
    let mut events =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 1})
    );
    let accepted = server
        .assist(
            token(&alice),
            id,
            &format!("  {}  ", "é".repeat(64)),
            &["udp://[240e::1]:11010"],
        )
        .await;
    assert_eq!(accepted["helpers"][0]["peerId"], "é".repeat(64));
    assert_eq!(
        accepted["helpers"][0]["peerId"].as_str().unwrap().len(),
        128
    );
    events.expect_ipv6_assist(2, id).await;

    for invalid_url in [
        "",
        "udp://127.0.0.1:11010",
        "tcp://8.8.8.8:11010",
        "udp://[192.0.2.1]:11010",
        "udp://helper.example:11010",
        "udp://240e::1:11010",
        "udp://[::]:11010",
        "udp://[::1]:11010",
        "udp://[fe80::1]:11010",
        "udp://[febf:ffff::1]:11010",
        "udp://[fc00::1]:11010",
        "udp://[fd00::1]:11010",
        "udp://[ff02::1]:11010",
        "udp://[2001:db8::1]:11010",
        "udp://[2001:0000::1]:11010",
        "udp://[2001:0002::1]:11010",
        "udp://[2001:0010::1]:11010",
        "udp://[2001:001f:ffff::1]:11010",
        "udp://[2001:0020::1]:11010",
        "udp://[2001:002f:ffff::1]:11010",
        "udp://[2002::1]:11010",
        "udp://[::ffff:8.8.8.8]:11010",
        "udp://[1fff:ffff::1]:11010",
        "udp://[4000::1]:11010",
        "udp://[3fff::1]:11010",
        "udp://[240e::1]:0",
        "udp://[240e::1]:00000",
        "udp://[240e::1]:65536",
        "udp://[240e::1]:-1",
        "udp://[240e::1]:+11010",
        "udp://[240e::1]:",
        "udp://[240e::1]",
        "udp://[240e::1]:11010/",
        "udp://[240e::1]:11010/path",
        "udp://[240e::1]:11010?peer=evil",
        "tcp://[240e::1]:11010#fragment",
        "tcp://user:password@[240e::1]:11010",
        "tcp://[240e::1]@evil.example:11010",
        "udp://[240e::1%eth0]:11010",
        "udp://[240e::1%25eth0]:11010",
        "udp://[%32%34%30%65::1]:11010",
        "udp://[240e::1]:11010%2fpath",
        " UDP://[240e::1]:11010",
        "UDP://[240e::1]:11010",
        "http://[240e::1]:11010",
        "quic://[240e::1]:11010",
        " udp://[240e::1]:11010",
        "udp://[240e::1]:11010 ",
        "udp://[240e::1]:11010\n",
        "udp://[240e::1]:11010\\path",
        "udp://[240e::1]:11010:1234",
        "udp://[not-ipv6]:11010",
    ] {
        let error = body(
            server.request(Method::POST, &path, Some(token(&alice)))
                // A valid first item must not be partially committed when the next fails.
                .json(&json!({"peerId": "must-not-replace", "ipv6Urls": ["tcp://[2606:4700::1111]:11010", invalid_url]}))
                .send().await.unwrap(),
            StatusCode::BAD_REQUEST,
        ).await;
        assert_eq!(error["error"], "invalid_request", "URL: {invalid_url:?}");
        assert!(error["message"].as_str().unwrap().contains("ipv6Urls[1]"));
        assert_eq!(server.ipv6_assist(token(&alice), id).await, accepted);
    }
    for urls in [json!([]), json!(vec!["udp://[240e::1]:11010"; 5])] {
        let error = body(
            server
                .request(Method::POST, &path, Some(token(&alice)))
                .json(&json!({"peerId": "must-not-replace", "ipv6Urls": urls}))
                .send()
                .await
                .unwrap(),
            StatusCode::BAD_REQUEST,
        )
        .await;
        assert_eq!(error["error"], "invalid_request");
        assert!(error["message"].as_str().unwrap().contains("ipv6Urls"));
    }
    for peer_id in [
        "".to_owned(),
        " \t\n ".into(),
        "p".repeat(129),
        "é".repeat(65),
        "bad\npeer".into(),
    ] {
        let error = body(
            server
                .request(Method::POST, &path, Some(token(&alice)))
                .json(&json!({"peerId": peer_id, "ipv6Urls": ["udp://[240e::1]:11010"]}))
                .send()
                .await
                .unwrap(),
            StatusCode::BAD_REQUEST,
        )
        .await;
        assert_eq!(error["error"], "invalid_request");
        assert!(error["message"].as_str().unwrap().contains("peerId"));
    }
    for invalid in [
        json!({"ipv6Urls": ["udp://[240e::1]:11010"]}),
        json!({"peerId": "peer"}),
        json!({"peerId": 12, "ipv6Urls": ["udp://[240e::1]:11010"]}),
        json!({"peerId": "peer", "ipv6Urls": "udp://[240e::1]:11010"}),
        json!({"peerId": "peer", "ipv6Urls": [null]}),
        json!({"peerId": "peer", "ipv6Urls": ["udp://[240e::1]:11010"], "relayCapable": null}),
        json!({"peerId": "peer", "ipv6Urls": ["udp://[240e::1]:11010"], "relayCapable": "true"}),
    ] {
        let error = body(
            server
                .request(Method::POST, &path, Some(token(&alice)))
                .json(&invalid)
                .send()
                .await
                .unwrap(),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert_eq!(error["error"], "invalid_request");
    }
    body(
        server
            .request(Method::POST, &path, Some(token(&alice)))
            .header("content-type", "application/json")
            .body("{bad-json")
            .send()
            .await
            .unwrap(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(server.ipv6_assist(token(&alice), id).await, accepted);
    let four_urls = [
        "udp://[240e::1]:11010",
        "tcp://[240e::1]:11010",
        "udp://[2606:4700::1111]:11010",
        "tcp://[2606:4700::1111]:11010",
    ];
    let final_pool = server
        .assist(token(&alice), id, &"p".repeat(128), &four_urls)
        .await;
    assert_eq!(final_pool["helpers"][0]["ipv6Urls"], json!(four_urls));
    events.expect_ipv6_assist(3, id).await; // Rejections did not consume revisions or emit events.
    drop(events);
    server.stop().await;
}

#[tokio::test]
async fn profile_changes_propagate_to_each_active_ipv6_pool_without_republishing_urls() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let first = server
        .create_room(token(&alice), "First helpers", "easytier")
        .await;
    let second = server
        .create_room(token(&bob), "Second helpers", "easytier")
        .await;
    let unrelated = server
        .create_room(token(&alice), "No helpers", "easytier")
        .await;
    server.invite(token(&alice), room_id(&first), "bob").await;
    server.invite(token(&bob), room_id(&second), "alice").await;
    server
        .assist(
            token(&alice),
            room_id(&first),
            "alice-first",
            &["udp://[240e::1]:11010"],
        )
        .await;
    let second_before = server
        .assist(
            token(&alice),
            room_id(&second),
            "alice-second",
            &["tcp://[2606:4700::1111]:11010"],
        )
        .await;
    let first_before = server
        .assist(
            token(&bob),
            room_id(&first),
            "bob-first",
            &["udp://[240e::2]:11010"],
        )
        .await;
    let mut events =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&bob)))).await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 8})
    );
    body(
        server
            .request(Method::PATCH, "/api/v1/auth/profile", Some(token(&alice)))
            .json(&json!({"displayName": "  IPv6 Alice  "}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    events.expect_update(9, None).await;
    events.expect_ipv6_assist(9, room_id(&first)).await;
    events.expect_ipv6_assist(9, room_id(&second)).await;
    for (room, mut expected) in [(&first, first_before), (&second, second_before)] {
        for helper in expected["helpers"].as_array_mut().unwrap() {
            if helper["username"] == "alice" {
                helper["displayName"] = json!("IPv6 Alice");
            }
        }
        assert_eq!(
            server.ipv6_assist(token(&bob), room_id(room)).await,
            expected
        );
    }
    assert_eq!(
        server.ipv6_assist(token(&alice), room_id(&unrelated)).await,
        json!({"roomId": room_id(&unrelated), "helpers": []})
    );
    body(
        server
            .request(Method::PATCH, "/api/v1/auth/profile", Some(token(&alice)))
            .json(&json!({"displayName": "IPv6 Alice"}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    events.expect_update(10, None).await;
    let republished = server
        .assist(
            token(&alice),
            room_id(&first),
            "new-peer",
            &["udp://[240e::3]:11010"],
        )
        .await;
    assert_eq!(republished["helpers"][0]["displayName"], "IPv6 Alice");
    events.expect_ipv6_assist(11, room_id(&first)).await;
    drop(events);
    server.stop().await;
}

#[tokio::test]
async fn ipv6_helpers_are_cleaned_on_leave_kick_deletion_and_restart_but_not_logout_or_presence() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let room = server
        .create_room(token(&alice), "Ephemeral IPv6 helpers", "easytier")
        .await;
    let id = room_id(&room);
    let path = format!("/api/v1/rooms/{id}/ipv6-assist");
    server.invite(token(&alice), id, "bob").await;
    let alice_only = server
        .assist(
            token(&alice),
            id,
            "ephemeral-alice-ipv6-peer",
            &["udp://[240e::1]:11010"],
        )
        .await;
    server
        .assist(
            token(&bob),
            id,
            "ephemeral-bob-ipv6-peer",
            &["tcp://[2606:4700::1111]:11010"],
        )
        .await;
    let mut events =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 4})
    );
    for (remover, revision) in [(&bob, 5), (&alice, 9)] {
        body(
            server
                .request(
                    Method::DELETE,
                    &format!("/api/v1/rooms/{id}/members/bob"),
                    Some(token(remover)),
                )
                .send()
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        events.expect_update(revision, Some(id)).await;
        events.expect_ipv6_assist(revision, id).await;
        assert_eq!(server.ipv6_assist(token(&alice), id).await, alice_only);
        for method in [Method::GET, Method::POST, Method::DELETE] {
            body(
                server
                    .request(method, &path, Some(token(&bob)))
                    .json(&json!({"peerId": "forbidden", "ipv6Urls": ["udp://[240e::2]:11010"]}))
                    .send()
                    .await
                    .unwrap(),
                StatusCode::FORBIDDEN,
            )
            .await;
        }
        server.invite(token(&alice), id, "bob").await;
        events.expect_update(revision + 1, Some(id)).await;
        assert_eq!(server.ipv6_assist(token(&bob), id).await, alice_only);
        server
            .assist(
                token(&bob),
                id,
                "fresh-bob-ipv6-peer",
                &["udp://[240e::2]:11010"],
            )
            .await;
        events.expect_ipv6_assist(revision + 2, id).await;
        server.presence(token(&bob), id, false).await;
        events.expect_update(revision + 3, Some(id)).await;
        assert_eq!(
            server.ipv6_assist(token(&alice), id).await["helpers"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    let before_logout = server.ipv6_assist(token(&alice), id).await;
    assert_eq!(
        server
            .request(Method::POST, "/api/v1/auth/logout", Some(token(&bob)))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        server.ipv6_assist(token(&alice), id).await,
        before_logout,
        "Even the last session's logout is not an explicit helper withdrawal"
    );
    let bob_login = server.login("bob").await;
    assert_eq!(
        server.ipv6_assist(token(&bob_login), id).await,
        before_logout
    );
    let persisted = fs::read_to_string(directory.path().join("state.json")).unwrap();
    let stored: Value = serde_json::from_str(&persisted).unwrap();
    assert!(stored.get("ipv6Assist").is_none());
    for private in [
        "ephemeral-alice-ipv6-peer",
        "fresh-bob-ipv6-peer",
        "240e::1",
        "240e::2",
        "2606:4700::1111",
    ] {
        assert!(
            !persisted.contains(private),
            "Helper data leaked to disk: {private}"
        );
    }
    drop(events);
    server.stop().await;

    let restarted = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = restarted.login("alice").await;
    let bob = restarted.login("bob").await;
    let empty = json!({"roomId": id, "helpers": []});
    assert_eq!(restarted.ipv6_assist(token(&alice), id).await, empty);
    assert_eq!(restarted.ipv6_assist(token(&bob), id).await, empty);
    let mut events =
        EventStream::open(restarted.request(Method::GET, "/api/v1/events", Some(token(&alice))))
            .await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 12})
    );
    restarted
        .assist(
            token(&alice),
            id,
            "post-restart-helper",
            &["udp://[240e::3]:11010"],
        )
        .await;
    events.expect_ipv6_assist(13, id).await;
    restarted
        .announce(token(&alice), id, "coexisting-voice-binding", json!({}))
        .await;
    events.expect_announcements(14, id).await;
    assert_eq!(
        restarted
            .request(
                Method::DELETE,
                &format!("/api/v1/rooms/{id}"),
                Some(token(&alice))
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    events.expect_update(15, Some(id)).await;
    events.expect_announcements(15, id).await;
    events.expect_ipv6_assist(15, id).await;
    for method in [Method::GET, Method::POST, Method::DELETE] {
        body(
            restarted
                .request(method, &path, Some(token(&alice)))
                .json(&json!({"peerId": "deleted", "ipv6Urls": ["udp://[240e::3]:11010"]}))
                .send()
                .await
                .unwrap(),
            StatusCode::NOT_FOUND,
        )
        .await;
    }
    let fresh = restarted
        .create_room(token(&alice), "Fresh helper pool", "easytier")
        .await;
    events.expect_update(16, Some(room_id(&fresh))).await;
    assert_eq!(
        restarted.ipv6_assist(token(&alice), room_id(&fresh)).await,
        json!({"roomId": room_id(&fresh), "helpers": []})
    );
    drop(events);
    restarted.stop().await;
}

#[tokio::test]
async fn ipv6_assist_failed_commits_preserve_helpers_membership_and_profile_without_events() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let room = server
        .create_room(token(&alice), "Atomic IPv6 helpers", "easytier")
        .await;
    let id = room_id(&room);
    let path = format!("/api/v1/rooms/{id}/ipv6-assist");
    let original_room = server.invite(token(&alice), id, "bob").await;
    let original_pool = server
        .assist(
            token(&bob),
            id,
            "committed-helper",
            &["udp://[240e::1]:11010"],
        )
        .await;
    let mut events =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 3})
    );
    let state_path = directory.path().join("state.json");
    let backup = directory.path().join("state.backup");
    fs::rename(&state_path, &backup).unwrap();
    fs::create_dir(&state_path).unwrap();
    for request in [
        server.request(Method::POST, &path, Some(token(&alice)))
            .json(&json!({"peerId": "must-not-appear", "ipv6Urls": ["tcp://[2606:4700::1111]:11010"]})),
        server.request(Method::POST, &path, Some(token(&bob)))
            .json(&json!({"peerId": "must-not-replace", "ipv6Urls": ["tcp://[2606:4700::1111]:11010"]})),
        server.request(Method::DELETE, &path, Some(token(&bob))),
        server.request(Method::DELETE, &format!("/api/v1/rooms/{id}/members/bob"), Some(token(&alice))),
        server.request(Method::DELETE, &format!("/api/v1/rooms/{id}"), Some(token(&alice))),
        server.request(Method::PATCH, "/api/v1/auth/profile", Some(token(&bob)))
            .json(&json!({"displayName": "Must not replace helper name"})),
    ] {
        let error = body(request.send().await.unwrap(), StatusCode::INTERNAL_SERVER_ERROR).await;
        assert_eq!(error["error"], "internal_error");
        assert!(!error.to_string().contains(directory.path().to_str().unwrap()));
        assert_eq!(server.ipv6_assist(token(&alice), id).await, original_pool);
        assert_eq!(server.rooms(token(&alice)).await, vec![original_room.clone()]);
    }
    // An idempotent withdrawal must not require a disk write or emit an event.
    assert_eq!(
        server.withdraw_ipv6_assist(token(&alice), id).await,
        original_pool
    );
    fs::remove_dir(&state_path).unwrap();
    fs::rename(&backup, &state_path).unwrap();
    let replaced = server
        .assist(
            token(&bob),
            id,
            "retried-helper",
            &["tcp://[2606:4700::1111]:11010"],
        )
        .await;
    assert_eq!(replaced["helpers"][0]["displayName"], "Display bob");
    events.expect_ipv6_assist(4, id).await;
    assert_eq!(
        server.withdraw_ipv6_assist(token(&bob), id).await,
        json!({"roomId": id, "helpers": []})
    );
    events.expect_ipv6_assist(5, id).await;
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    drop(events);
    server.stop().await;
}

#[tokio::test]
async fn concurrent_ipv6_publications_and_membership_removal_never_lose_or_resurrect_helpers() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let room = server
        .create_room(token(&alice), "Concurrent IPv6 helpers", "easytier")
        .await;
    let id = room_id(&room);
    let path = format!("/api/v1/rooms/{id}/ipv6-assist");
    server.invite(token(&alice), id, "bob").await;
    tokio::join!(
        server.assist(
            token(&alice),
            id,
            "alice-helper",
            &["udp://[240e::1]:11010"]
        ),
        server.assist(token(&bob), id, "bob-helper", &["udp://[240e::2]:11010"])
    );
    let both = server.ipv6_assist(token(&alice), id).await;
    assert_eq!(both["helpers"].as_array().unwrap().len(), 2);
    assert_eq!(both["helpers"][0]["username"], "alice");
    assert_eq!(both["helpers"][1]["username"], "bob");
    for _ in 0..4 {
        let publication = server
            .request(Method::POST, &path, Some(token(&bob)))
            .json(&json!({"peerId": "racing-bob", "ipv6Urls": ["udp://[240e::3]:11010"]}));
        let removal = server.request(
            Method::DELETE,
            &format!("/api/v1/rooms/{id}/members/bob"),
            Some(token(&alice)),
        );
        let (publication, removal) = tokio::join!(publication.send(), removal.send());
        let publication = publication.unwrap();
        assert!(matches!(
            publication.status(),
            StatusCode::OK | StatusCode::FORBIDDEN
        ));
        body(removal.unwrap(), StatusCode::OK).await;
        let alice_only = json!({"roomId": id, "helpers": [both["helpers"][0]]});
        assert_eq!(server.ipv6_assist(token(&alice), id).await, alice_only);
        server.invite(token(&alice), id, "bob").await;
        assert_eq!(server.ipv6_assist(token(&bob), id).await, alice_only);
        server
            .assist(token(&bob), id, "bob-helper", &["udp://[240e::2]:11010"])
            .await;
    }
    server.stop().await;
}

#[tokio::test]
async fn multiple_rooms_accounts_tickets_and_members_survive_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let mut originals = Vec::new();
    for mode in ["easytier", "tailscale", "docker"] {
        let room = server
            .create_room(token(&alice), &format!("常驻 · {mode}"), mode)
            .await;
        let ticket = RoomTicket::from_uri(room["ticketUri"].as_str().unwrap()).unwrap();
        assert_eq!(ticket.room_id_hex(), room_id(&room));
        assert_eq!(ticket.room_name, room["roomName"]);
        assert_eq!(room["persistent"], true);
        assert_eq!(room["hostName"], "Display alice");
        assert_eq!(member(&room, "alice")["role"], "owner");
        assert_eq!(member(&room, "alice")["invitedBy"], Value::Null);
        assert!(member(&room, "alice")["joinedAt"].as_u64().unwrap() > 0);
        originals.push(room);
    }
    assert_ne!(room_id(&originals[0]), room_id(&originals[1]));
    server
        .invite(token(&alice), room_id(&originals[0]), "@bob")
        .await;
    let before = server
        .presence(token(&bob), room_id(&originals[0]), true)
        .await;
    assert_eq!(member(&before, "bob")["online"], true);
    server.stop().await;
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    body(
        server
            .request(Method::GET, "/api/v1/auth/me", Some(token(&alice)))
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    let login = server.login("alice").await;
    assert_eq!(login["account"]["userId"], alice["account"]["userId"]);
    assert_eq!(login["account"]["role"], "owner");
    assert_eq!(
        server.login("bob").await["account"]["userId"],
        bob["account"]["userId"]
    );
    let rooms = server.rooms(token(&login)).await;
    assert_eq!(rooms.len(), 3);
    assert_eq!(login["lobbyRooms"], json!(rooms));
    for (index, room) in rooms.iter().enumerate() {
        assert_eq!(room["roomId"], originals[index]["roomId"]);
        assert_eq!(room["ticketUri"], originals[index]["ticketUri"]);
        assert_eq!(room["mode"], originals[index]["mode"]);
        assert_eq!(member(room, "alice"), member(&originals[index], "alice"));
        assert!(room["members"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["online"] == false));
    }
    assert_eq!(member(&rooms[0], "bob")["invitedBy"], "alice");
    assert_eq!(
        member(&rooms[0], "bob")["joinedAt"],
        member(&before, "bob")["joinedAt"]
    );
    assert_eq!(member(&rooms[0], "bob")["role"], "member");
    let disk: Value =
        serde_json::from_slice(&fs::read(directory.path().join("state.json")).unwrap()).unwrap();
    assert_eq!(disk["rooms"][0]["members"][1]["online"], false);
    server.stop().await;
}

#[tokio::test]
async fn presence_remembers_new_members_and_never_destroys_an_empty_room() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let room = server
        .create_room(token(&alice), "Remember us", "easytier")
        .await;
    let owner_online = server.presence(token(&alice), room_id(&room), true).await;
    assert_eq!(member(&owner_online, "alice")["online"], true);
    let joined = server.presence(token(&bob), room_id(&room), true).await;
    assert_eq!(joined["members"].as_array().unwrap().len(), 2);
    assert_eq!(member(&joined, "bob")["role"], "member");
    assert_eq!(member(&joined, "bob")["online"], true);
    assert_eq!(member(&joined, "bob")["invitedBy"], Value::Null);
    let left = server.presence(token(&bob), room_id(&room), false).await;
    assert_eq!(member(&left, "bob")["online"], false);
    assert_eq!(
        member(&left, "bob")["joinedAt"],
        member(&joined, "bob")["joinedAt"]
    );
    let repeated = server.presence(token(&bob), room_id(&room), false).await;
    assert_eq!(repeated, left);
    let all_offline = server.presence(token(&alice), room_id(&room), false).await;
    assert_eq!(all_offline["members"].as_array().unwrap().len(), 2);
    let rooms = server.rooms(token(&bob)).await;
    assert_eq!(rooms, vec![all_offline]);
    let rejoined = server.presence(token(&bob), room_id(&room), true).await;
    assert_eq!(rejoined["members"].as_array().unwrap().len(), 2);
    assert_eq!(
        member(&rejoined, "bob")["joinedAt"],
        member(&joined, "bob")["joinedAt"]
    );
    server.stop().await;
}

#[tokio::test]
async fn remembered_members_can_invite_by_username_with_stable_provenance() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    server.register("carol").await;
    let outsider = server.register("outsider").await;
    let room = server
        .create_room(token(&alice), "Invites", "tailscale")
        .await;
    server.invite(token(&alice), room_id(&room), "bob").await;
    let invited = server.invite(token(&bob), room_id(&room), " @CAROL ").await;
    assert_eq!(member(&invited, "carol")["displayName"], "Display carol");
    assert_eq!(member(&invited, "carol")["invitedBy"], "bob");
    assert_eq!(member(&invited, "carol")["online"], false);
    assert_eq!(member(&invited, "carol")["role"], "member");
    assert!(member(&invited, "carol")["joinedAt"].as_u64().unwrap() > 0);
    let again = server.invite(token(&alice), room_id(&room), "carol").await;
    assert_eq!(
        again, invited,
        "Reinviting must not duplicate members or change provenance"
    );
    for (who, username, expected) in [
        (token(&outsider), "carol", StatusCode::FORBIDDEN),
        (token(&bob), "missing", StatusCode::NOT_FOUND),
    ] {
        body(
            server
                .request(
                    Method::POST,
                    &format!("/api/v1/rooms/{}/invite", room_id(&room)),
                    Some(who),
                )
                .json(&json!({"username": username}))
                .send()
                .await
                .unwrap(),
            expected,
        )
        .await;
    }
    server.stop().await;
    let restarted = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let bob = restarted.login("bob").await;
    assert_eq!(restarted.rooms(token(&bob)).await[0], invited);
    restarted.stop().await;
}

#[tokio::test]
async fn room_deletion_enforces_ownership_and_is_durable() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let admin = server.register("admin").await;
    let bob = server.register("bob").await;
    let carol = server.register("carol").await;
    let admin_room = server
        .create_room(token(&admin), "Admin's", "easytier")
        .await;
    let bob_room = server.create_room(token(&bob), "Bob's", "docker").await;
    server
        .invite(token(&bob), room_id(&bob_room), "carol")
        .await;
    for (who, room) in [(token(&carol), &bob_room), (token(&bob), &admin_room)] {
        body(
            server
                .request(
                    Method::DELETE,
                    &format!("/api/v1/rooms/{}", room_id(room)),
                    Some(who),
                )
                .send()
                .await
                .unwrap(),
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    let response = server
        .request(
            Method::DELETE,
            &format!("/api/v1/rooms/{}", room_id(&bob_room)),
            Some(token(&bob)),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await.unwrap().is_empty());
    let other = server
        .create_room(token(&bob), "Admin can remove", "docker")
        .await;
    assert_eq!(
        server
            .request(
                Method::DELETE,
                &format!("/api/v1/rooms/{}", room_id(&other)),
                Some(token(&admin))
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    body(
        server
            .request(
                Method::DELETE,
                &format!("/api/v1/rooms/{}", room_id(&other)),
                Some(token(&admin)),
            )
            .send()
            .await
            .unwrap(),
        StatusCode::NOT_FOUND,
    )
    .await;
    server.stop().await;
    let restarted = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let login = restarted.login("admin").await;
    assert_eq!(restarted.rooms(token(&login)).await, vec![admin_room]);
    restarted.stop().await;
}

fn assisted_config() -> ServerConfig {
    ServerConfig {
        server_url: "https://guild.example/".into(),
        assist_easytier_relay: "tcp://relay.guild.example:11010".into(),
        assist_tailscale_control_url: "https://headscale.guild.example".into(),
        sfu_endpoint: "media.guild.example:5000".into(),
        relay_v2_endpoint: "relay.guild.example:5001".into(),
        token_ttl: Duration::from_secs(900),
        allowed_origins: vec!["https://guild-ui.example".into()],
    }
}

#[tokio::test]
async fn assistance_configuration_is_real_and_is_embedded_in_room_tickets() {
    let directory = tempfile::tempdir().unwrap();
    let config = assisted_config();
    let server = HttpServer::start(directory.path(), config.clone()).await;
    let health = body(
        server
            .request(Method::GET, "/healthz", None)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(health["status"], "ok");
    assert_eq!(health["roomCount"], 0);
    assert_eq!(health["accountCount"], 0);
    let session = server.register("alice").await;
    assert_eq!(session["serverUrl"], "https://guild.example");
    assert_eq!(
        session["expiresAt"].as_u64().unwrap() - session["account"]["loggedInAt"].as_u64().unwrap(),
        900_000
    );
    for key in [
        "assistEasyTierRelay",
        "assistTailscaleControlUrl",
        "sfuEndpoint",
    ] {
        assert_eq!(session[key], health[key]);
    }
    assert_eq!(session["assistEasyTierRelay"], config.assist_easytier_relay);
    assert_eq!(
        session["assistTailscaleControlUrl"],
        config.assist_tailscale_control_url
    );
    assert_eq!(session["sfuEndpoint"], config.sfu_endpoint);
    assert_eq!(session["relayV2Endpoint"], config.relay_v2_endpoint);
    assert_eq!(health["relayV2Endpoint"], config.relay_v2_endpoint);
    for mode in ["easytier", "tailscale", "docker"] {
        let room = server.create_room(token(&session), mode, mode).await;
        assert_eq!(room["assistedRelay"], true);
        let ticket = RoomTicket::from_uri(room["ticketUri"].as_str().unwrap()).unwrap();
        assert_eq!(
            ticket.sfu_addr.as_deref(),
            Some(if ticket.mode == NetworkMode::Docker {
                config.relay_v2_endpoint.as_str()
            } else {
                config.sfu_endpoint.as_str()
            })
        );
        if ticket.mode == NetworkMode::EasyTier {
            assert_eq!(
                ticket.bootstrap_peers,
                vec![config.assist_easytier_relay.clone()]
            );
        } else {
            assert!(ticket.bootstrap_peers.is_empty());
        }
    }
    let me = body(
        server
            .request(Method::GET, "/api/v1/auth/me", Some(token(&session)))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(me["lobbyRooms"].as_array().unwrap().len(), 3);
    let health = body(
        server
            .request(Method::GET, "/healthz", None)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(health["roomCount"], 3);
    assert_eq!(health["accountCount"], 1);
    assert!(health.get("accounts").is_none());
    assert!(health.get("rooms").is_none());
    server.stop().await;
}

#[tokio::test]
async fn cors_supports_tauri_loopback_and_configured_origins_without_cookies() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), assisted_config()).await;
    for origin in [
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
        "http://localhost:5173",
        "http://127.0.0.1:1420",
        "http://[::1]:5173",
        "https://guild-ui.example",
    ] {
        let response = server
            .request(Method::OPTIONS, "/api/v1/rooms", None)
            .header("origin", origin)
            .header("access-control-request-method", "POST")
            .header(
                "access-control-request-headers",
                "authorization,content-type",
            )
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["access-control-allow-origin"], origin);
        assert!(response.headers()["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .contains("authorization"));
        assert!(response
            .headers()
            .get("access-control-allow-credentials")
            .is_none());
    }
    let patch = server
        .request(Method::OPTIONS, "/api/v1/auth/profile", None)
        .header("origin", "tauri://localhost")
        .header("access-control-request-method", "PATCH")
        .header(
            "access-control-request-headers",
            "authorization,content-type",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(patch.status(), StatusCode::OK);
    assert_eq!(
        patch.headers()["access-control-allow-origin"],
        "tauri://localhost"
    );
    assert!(patch.headers()["access-control-allow-methods"]
        .to_str()
        .unwrap()
        .split(',')
        .any(|method| method.trim() == "PATCH"));
    let blocked = server
        .request(Method::OPTIONS, "/api/v1/rooms", None)
        .header("origin", "https://untrusted.example")
        .header("access-control-request-method", "POST")
        .send()
        .await
        .unwrap();
    assert!(blocked
        .headers()
        .get("access-control-allow-origin")
        .is_none());
    let alice = server.register("sse-cors").await;
    for origin in ["tauri://localhost", "https://guild-ui.example"] {
        let preflight = server
            .request(Method::OPTIONS, "/api/v1/events", None)
            .header("origin", origin)
            .header("access-control-request-method", "GET")
            .header("access-control-request-headers", "authorization")
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), StatusCode::OK);
        assert_eq!(preflight.headers()["access-control-allow-origin"], origin);
        assert!(preflight.headers()["access-control-allow-methods"]
            .to_str()
            .unwrap()
            .split(',')
            .any(|method| method.trim() == "GET"));
        assert!(preflight.headers()["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .contains("authorization"));
        assert!(preflight
            .headers()
            .get("access-control-allow-credentials")
            .is_none());
        let mut stream = EventStream::open(
            server
                .request(Method::GET, "/api/v1/events", Some(token(&alice)))
                .header("origin", origin),
        )
        .await;
        assert_eq!(
            stream.response.headers()["access-control-allow-origin"],
            origin
        );
        assert!(stream
            .response
            .headers()
            .get("access-control-allow-credentials")
            .is_none());
        assert_eq!(
            stream.next().await,
            json!({"type":"connected", "revision":0})
        );
        drop(stream);
        for request in [
            server.request(Method::GET, "/api/v1/events", None),
            server.request(
                Method::GET,
                "/api/v1/events?unused=value",
                Some(token(&alice)),
            ),
        ] {
            let response = request.header("origin", origin).send().await.unwrap();
            assert_eq!(response.headers()["access-control-allow-origin"], origin);
            assert_eq!(response.headers()["www-authenticate"], "Bearer");
            assert!(response
                .headers()
                .get("access-control-allow-credentials")
                .is_none());
            body(response, StatusCode::UNAUTHORIZED).await;
        }
    }
    let denied = server
        .request(Method::OPTIONS, "/api/v1/events", None)
        .header("origin", "https://untrusted.example")
        .header("access-control-request-method", "GET")
        .header("access-control-request-headers", "authorization")
        .send()
        .await
        .unwrap();
    assert!(denied
        .headers()
        .get("access-control-allow-origin")
        .is_none());
    let denied = server
        .request(Method::GET, "/api/v1/events", None)
        .header("origin", "https://untrusted.example")
        .send()
        .await
        .unwrap();
    assert!(denied
        .headers()
        .get("access-control-allow-origin")
        .is_none());
    body(denied, StatusCode::UNAUTHORIZED).await;
    server.stop().await;
}

#[tokio::test]
async fn all_account_and_room_routes_require_a_valid_bearer_token() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    for (method, path, payload) in [
        (Method::GET, "/api/v1/auth/me", json!(null)),
        (Method::POST, "/api/v1/auth/logout", json!(null)),
        (
            Method::PATCH,
            "/api/v1/auth/profile",
            json!({"displayName": "Alice"}),
        ),
        (Method::GET, "/api/v1/events", json!(null)),
        (
            Method::DELETE,
            "/api/v1/rooms/fake/members/alice",
            json!(null),
        ),
        (Method::GET, "/api/v1/rooms", json!(null)),
        (
            Method::POST,
            "/api/v1/rooms",
            json!({"roomName": "private"}),
        ),
        (Method::DELETE, "/api/v1/rooms/fake", json!(null)),
        (
            Method::POST,
            "/api/v1/rooms/fake/presence",
            json!({"online": true}),
        ),
        (
            Method::POST,
            "/api/v1/rooms/fake/invite",
            json!({"username": "alice"}),
        ),
    ] {
        let error = body(
            server
                .request(method, path, None)
                .json(&payload)
                .send()
                .await
                .unwrap(),
            StatusCode::UNAUTHORIZED,
        )
        .await;
        assert_eq!(error["error"], "unauthorized");
    }
    let session = server.register("alice").await;
    for authorization in [
        "Basic invalid".to_owned(),
        "Bearer invalid".to_owned(),
        format!("Bearer {}", "f".repeat(64)),
        format!("Bearer  {}", token(&session)),
    ] {
        body(
            server
                .request(Method::GET, "/api/v1/auth/me", None)
                .header("authorization", authorization)
                .send()
                .await
                .unwrap(),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    body(
        server
            .request(Method::GET, "/api/v1/auth/me", None)
            .header("authorization", format!("Bearer {}", token(&session)))
            .header("authorization", "Bearer duplicate")
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    server.stop().await;
}

#[tokio::test]
async fn invalid_inputs_return_structured_errors_and_do_not_create_data() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    for request in [
        json!({"username": "bad name", "password": PASSWORD}),
        json!({"username": "alice", "password": "123"}),
        json!({"username": "alice", "password": PASSWORD, "displayName": "   "}),
    ] {
        body(
            server
                .request(Method::POST, "/api/v1/auth/register", None)
                .json(&request)
                .send()
                .await
                .unwrap(),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    body(
        server
            .request(Method::POST, "/api/v1/auth/register", None)
            .header("content-type", "application/json")
            .body("{")
            .send()
            .await
            .unwrap(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    body(
        server
            .request(Method::POST, "/api/v1/auth/register", None)
            .json(&json!({}))
            .send()
            .await
            .unwrap(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    body(
        server
            .request(Method::POST, "/api/v1/auth/register", None)
            .body("{}")
            .send()
            .await
            .unwrap(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
    )
    .await;
    let alice = server.register("alice").await;
    for request in [
        json!({"roomName": " "}),
        json!({"roomName": "Room", "maxMembers": 0}),
        json!({"roomName": "Room", "maxMembers": 51}),
    ] {
        body(
            server
                .request(Method::POST, "/api/v1/rooms", Some(token(&alice)))
                .json(&request)
                .send()
                .await
                .unwrap(),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    body(
        server
            .request(Method::POST, "/api/v1/rooms", Some(token(&alice)))
            .json(&json!({"roomName": "Room", "mode": "invalid"}))
            .send()
            .await
            .unwrap(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    body(
        server
            .request(
                Method::POST,
                "/api/v1/rooms/fake/presence",
                Some(token(&alice)),
            )
            .json(&json!({}))
            .send()
            .await
            .unwrap(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    body(
        server
            .request(
                Method::POST,
                "/api/v1/rooms/fake/presence",
                Some(token(&alice)),
            )
            .json(&json!({"online": true}))
            .send()
            .await
            .unwrap(),
        StatusCode::NOT_FOUND,
    )
    .await;
    body(
        server
            .request(Method::POST, "/api/v1/auth/register", None)
            .json(&json!({"username": "oversized", "password": "x".repeat(20_000)}))
            .send()
            .await
            .unwrap(),
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await;
    body(
        server
            .request(Method::GET, "/not-a-route", None)
            .send()
            .await
            .unwrap(),
        StatusCode::NOT_FOUND,
    )
    .await;
    body(
        server
            .request(Method::PUT, "/api/v1/rooms", Some(token(&alice)))
            .send()
            .await
            .unwrap(),
        StatusCode::METHOD_NOT_ALLOWED,
    )
    .await;
    assert!(server.rooms(token(&alice)).await.is_empty());
    server.stop().await;
}

#[tokio::test]
async fn online_capacity_does_not_limit_remembered_offline_members() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    let bob = server.register("bob").await;
    let carol = server.register("carol").await;
    let room = body(
        server
            .request(Method::POST, "/api/v1/rooms", Some(token(&alice)))
            .json(&json!({"roomName": "One seat", "maxMembers": 1}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    server.invite(token(&alice), room_id(&room), "bob").await;
    let invited = server.invite(token(&bob), room_id(&room), "carol").await;
    assert_eq!(invited["members"].as_array().unwrap().len(), 3);
    server.presence(token(&alice), room_id(&room), true).await;
    server.presence(token(&alice), room_id(&room), true).await;
    body(
        server
            .request(
                Method::POST,
                &format!("/api/v1/rooms/{}/presence", room_id(&room)),
                Some(token(&bob)),
            )
            .json(&json!({"online": true}))
            .send()
            .await
            .unwrap(),
        StatusCode::CONFLICT,
    )
    .await;
    server.presence(token(&alice), room_id(&room), false).await;
    let online = server.presence(token(&carol), room_id(&room), true).await;
    assert_eq!(member(&online, "carol")["online"], true);
    assert_eq!(online["members"].as_array().unwrap().len(), 3);
    server.stop().await;
}

#[tokio::test]
async fn concurrent_registrations_room_creation_and_invites_do_not_lose_updates() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let registration = || {
        server
            .request(Method::POST, "/api/v1/auth/register", None)
            .json(&json!({"username": "alice", "password": PASSWORD}))
            .send()
    };
    let (first, second) = tokio::join!(registration(), registration());
    let first = first.unwrap();
    let second = second.unwrap();
    let alice = if first.status() == StatusCode::CREATED {
        body(second, StatusCode::CONFLICT).await;
        body(first, StatusCode::CREATED).await
    } else {
        body(first, StatusCode::CONFLICT).await;
        body(second, StatusCode::CREATED).await
    };
    assert_eq!(alice["account"]["role"], "owner");
    server.register("bob").await;
    server.register("carol").await;
    let (a, b, c) = tokio::join!(
        server.create_room(token(&alice), "A", "easytier"),
        server.create_room(token(&alice), "B", "tailscale"),
        server.create_room(token(&alice), "C", "docker")
    );
    assert_ne!(room_id(&a), room_id(&b));
    assert_ne!(room_id(&b), room_id(&c));
    tokio::join!(
        server.invite(token(&alice), room_id(&a), "bob"),
        server.invite(token(&alice), room_id(&a), "carol")
    );
    let rooms = server.rooms(token(&alice)).await;
    assert_eq!(rooms.len(), 3);
    let updated = rooms
        .iter()
        .find(|room| room_id(room) == room_id(&a))
        .unwrap();
    assert_eq!(updated["members"].as_array().unwrap().len(), 3);
    server.stop().await;
    let restarted = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let login = restarted.login("alice").await;
    assert_eq!(restarted.rooms(token(&login)).await, rooms);
    restarted.stop().await;
}

#[tokio::test]
async fn persistence_failures_leave_live_state_unchanged_and_can_be_retried() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let alice = server.register("alice").await;
    server.register("bob").await;
    let room = server
        .create_room(token(&alice), "Committed", "easytier")
        .await;
    let original = server.invite(token(&alice), room_id(&room), "bob").await;
    let bob = server.login("bob").await;
    let announcements = server
        .announce(
            token(&bob),
            room_id(&room),
            "committed-peer",
            json!({"committed": true}),
        )
        .await;
    let mut events =
        EventStream::open(server.request(Method::GET, "/api/v1/events", Some(token(&alice)))).await;
    assert_eq!(
        events.next().await,
        json!({"type": "connected", "revision": 3})
    );
    let state_path = directory.path().join("state.json");
    let backup = directory.path().join("state.backup");
    fs::rename(&state_path, &backup).unwrap();
    fs::create_dir(&state_path).unwrap(); // Force an atomic replacement error on every platform.
    for request in [
        server
            .request(Method::POST, "/api/v1/rooms", Some(token(&alice)))
            .json(&json!({"roomName": "Must not appear"})),
        server.request(
            Method::DELETE,
            &format!("/api/v1/rooms/{}", room_id(&original)),
            Some(token(&alice)),
        ),
        server
            .request(Method::PATCH, "/api/v1/auth/profile", Some(token(&alice)))
            .json(&json!({"displayName": "Must not persist"})),
        server.request(
            Method::DELETE,
            &format!("/api/v1/rooms/{}/members/bob", room_id(&original)),
            Some(token(&alice)),
        ),
        server
            .request(Method::POST, "/api/v1/auth/register", None)
            .json(&json!({"username": "charlie", "password": PASSWORD})),
        server
            .request(
                Method::POST,
                &format!("/api/v1/rooms/{}/announcements", room_id(&original)),
                Some(token(&alice)),
            )
            .json(&json!({"peerId": "must-not-appear", "payload": {}})),
        server
            .request(
                Method::POST,
                &format!("/api/v1/rooms/{}/announcements", room_id(&original)),
                Some(token(&bob)),
            )
            .json(&json!({"peerId": "must-not-replace", "payload": {}})),
    ] {
        let error = body(
            request.send().await.unwrap(),
            StatusCode::INTERNAL_SERVER_ERROR,
        )
        .await;
        assert!(!error
            .to_string()
            .contains(directory.path().to_str().unwrap()));
    }
    assert_eq!(server.rooms(token(&alice)).await, vec![original.clone()]);
    assert_eq!(
        server
            .announcements(token(&alice), room_id(&original))
            .await,
        announcements
    );
    let health = body(
        server
            .request(Method::GET, "/healthz", None)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(health["accountCount"], 2);
    let me = body(
        server
            .request(Method::GET, "/api/v1/auth/me", Some(token(&alice)))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(me["account"], alice["account"]);
    fs::remove_dir(&state_path).unwrap();
    fs::rename(&backup, &state_path).unwrap();
    let retried = server
        .create_room(token(&alice), "Retried", "easytier")
        .await;
    events.expect_update(4, Some(room_id(&retried))).await;
    drop(events); // Failed commits must neither consume revisions nor publish invalidations.
    assert_eq!(
        fs::read_dir(directory.path()).unwrap().count(),
        1,
        "Failed temporary files must be cleaned up"
    );
    server.stop().await;
    let restarted = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let login = restarted.login("alice").await;
    assert_eq!(
        restarted.rooms(token(&login)).await,
        vec![original, retried]
    );
    restarted.stop().await;
}

#[tokio::test]
async fn corrupted_or_unsupported_storage_is_not_silently_overwritten() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    for bytes in [
        b"not JSON".as_slice(),
        br#"{"schemaVersion":999,"accounts":[],"rooms":[]}"#.as_slice(),
    ] {
        fs::write(&path, bytes).unwrap();
        let error = ServerState::open(directory.path(), ServerConfig::default())
            .await
            .err()
            .expect("must reject bad storage");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    fs::remove_file(&path).unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let session = server.register("alice").await;
    server
        .create_room(token(&session), "Tamper check", "docker")
        .await;
    server.stop().await;
    let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    stored["rooms"][0]["roomId"] = json!("mismatched-ticket-id");
    let bytes = serde_json::to_vec(&stored).unwrap();
    fs::write(&path, &bytes).unwrap();
    assert!(ServerState::open(directory.path(), ServerConfig::default())
        .await
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

struct ServerProcess(std::process::Child);

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn start_process(directory: &Path) -> (ServerProcess, Client, String) {
    let (process, client, url, relay_address) = start_process_with_sfu(directory, None, &[]).await;
    assert!(
        relay_address.is_none(),
        "No UDP listener without an explicit bind"
    );
    (process, client, url)
}

async fn start_process_with_sfu(
    directory: &Path,
    environment_bind: Option<&str>,
    arguments: &[&str],
) -> (ServerProcess, Client, String, Option<std::net::SocketAddr>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lanvox-server"));
    command
        .arg("serve")
        .args(arguments)
        .env("LANVOX_BIND_ADDR", "127.0.0.1:0")
        .env("LANVOX_DATA_DIR", directory)
        .env_remove("LANVOX_SERVER_URL")
        // Do not inherit a developer's non-loopback UDP configuration.
        .env_remove("LANVOX_SFU_BIND")
        .env_remove("LANVOX_RELAY_V2_BIND")
        .env_remove("LANVOX_RELAY_V2_ENDPOINT")
        .env("LANVOX_ASSIST_EASYTIER_RELAY", "tcp://relay.example:11010")
        .env(
            "LANVOX_ASSIST_TAILSCALE_CONTROL_URL",
            "https://headscale.example",
        )
        .env("LANVOX_SFU_ENDPOINT", "media.example:5000")
        .env("LANVOX_ENABLE_EASYTIER_RELAY", "true")
        .env("LANVOX_ENABLE_MEDIA_SFU", "true")
        .env("LANVOX_TOKEN_TTL_SECONDS", "600")
        .env("LANVOX_CORS_ALLOWED_ORIGINS", "https://ui.example")
        .env("RUST_LOG", "lanvox_server=info")
        .env("NO_COLOR", "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    if let Some(address) = environment_bind {
        assert_eq!(address, "127.0.0.1:0");
        command.env("LANVOX_SFU_BIND", address);
    }
    let mut process = ServerProcess(command.spawn().unwrap());
    let stdout = process.0.stdout.take().unwrap();
    // Discover the actual listeners instead of reserving/rebinding a nonzero port.
    let startup = tokio::task::spawn_blocking(move || {
        use std::io::{BufRead, BufReader};
        let mut relay_address = None;
        for line in BufReader::new(stdout).lines() {
            let line = line.expect("read server startup log");
            let http = line.contains("LanVox collaboration HTTP API listening");
            let udp = line.contains("Optional UDP media relay listening");
            if !http && !udp {
                continue;
            }
            let start = line.find("127.0.0.1:").expect("loopback startup address");
            let address: String = line[start..]
                .chars()
                .take_while(|character| {
                    character.is_ascii_digit() || matches!(character, '.' | ':')
                })
                .collect();
            let address: std::net::SocketAddr = address.parse().unwrap();
            assert!(address.ip().is_loopback());
            assert_ne!(address.port(), 0);
            if udp {
                relay_address = Some(address);
            }
            if http {
                return (format!("http://{address}"), relay_address);
            }
        }
        panic!("Server exited without announcing its HTTP listener");
    });
    let (url, relay_address) = tokio::time::timeout(Duration::from_secs(10), startup)
        .await
        .expect("server startup log timeout")
        .unwrap();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = process.0.try_wait().unwrap() {
            panic!("Server exited before listening: {status}");
        }
        if let Ok(response) = client.get(format!("{url}/healthz")).send().await {
            if response.status() == StatusCode::OK {
                break;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "Server did not become healthy"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (process, client, url, relay_address)
}

#[tokio::test]
async fn serve_binary_advertises_explicit_v2_endpoint_in_health_session_and_docker_ticket() {
    let directory = tempfile::tempdir().unwrap();
    let endpoint = "relay-v2.example:29444";
    // Port zero leaves UDP allocation to the production process. The public
    // authority is independent of the local bind and of the legacy v1 endpoint.
    let (process, client, url, legacy_listener) = start_process_with_sfu(
        directory.path(),
        None,
        &[
            "--relay-v2-bind",
            "127.0.0.1:0",
            "--relay-v2-endpoint",
            endpoint,
        ],
    )
    .await;
    assert!(legacy_listener.is_none());
    let health = body(
        client.get(format!("{url}/healthz")).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(health["relayV2Endpoint"], endpoint);
    assert_eq!(health["sfuEndpoint"], "media.example:5000");
    let session = body(
        client
            .post(format!("{url}/api/v1/auth/register"))
            .json(&json!({"username": "alice", "password": PASSWORD}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(session["relayV2Endpoint"], endpoint);
    assert_eq!(session["sfuEndpoint"], "media.example:5000");
    let room = body(
        client
            .post(format!("{url}/api/v1/rooms"))
            .bearer_auth(token(&session))
            .json(&json!({"roomName": "CLI provisioned v2", "mode": "docker", "maxMembers": 4}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(room["assistedRelay"], true);
    let ticket = RoomTicket::from_uri(room["ticketUri"].as_str().unwrap()).unwrap();
    assert_eq!(ticket.mode, NetworkMode::Docker);
    assert_eq!(ticket.sfu_addr.as_deref(), Some(endpoint));
    assert_ne!(ticket.sfu_addr.as_deref(), session["sfuEndpoint"].as_str());
    assert!(ticket.sfu_cert_sha256.is_none());
    assert!(directory.path().join("state.json").is_file());
    drop(process);
}

#[tokio::test]
async fn serve_binary_rejects_unpaired_v2_bind_or_endpoint_before_opening_state() {
    use std::io::Read;

    for arguments in [
        ["--relay-v2-bind", "127.0.0.1:0"],
        ["--relay-v2-endpoint", "relay-v2.example:29444"],
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut process = ServerProcess(
            Command::new(env!("CARGO_BIN_EXE_lanvox-server"))
                .arg("serve")
                .args(arguments)
                .env("LANVOX_BIND_ADDR", "127.0.0.1:0")
                .env("LANVOX_DATA_DIR", directory.path())
                .env_remove("LANVOX_SERVER_URL")
                .env_remove("LANVOX_SFU_BIND")
                .env_remove("LANVOX_SFU_ENDPOINT")
                .env_remove("LANVOX_RELAY_V2_BIND")
                .env_remove("LANVOX_RELAY_V2_ENDPOINT")
                .env("RUST_LOG", "off")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let status = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = process.0.try_wait().unwrap() {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("unpaired v2 configuration exits promptly");
        assert!(!status.success(), "missing v2 configuration half must fail");
        let mut diagnostic = String::new();
        process
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut diagnostic)
            .unwrap();
        assert!(
            diagnostic.contains("LVSF v2 requires both --relay-v2-bind and --relay-v2-endpoint"),
            "expected explicit pairing diagnostic, got {diagnostic}"
        );
        assert!(
            !directory.path().join("state.json").exists(),
            "invalid configuration cannot initialize persistent state"
        );
        drop(process);
    }
}

#[tokio::test]
async fn serve_binary_enables_udp_relay_only_with_an_explicit_environment_or_cli_bind() {
    use lanvox_server::sfu::{SfuPacket, SfuPacketKind};
    use tokio::net::UdpSocket;

    for (environment, arguments, enabled) in [
        (Some("127.0.0.1:0"), vec![], true),
        (None, vec!["--sfu-bind", "127.0.0.1:0"], true),
        (
            Some("127.0.0.1:0"),
            vec!["--enable-media-sfu", "false"],
            false,
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let (process, _client, _url, relay_address) =
            start_process_with_sfu(directory.path(), environment, &arguments).await;
        assert_eq!(relay_address.is_some(), enabled);
        if let Some(address) = relay_address {
            let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let recipient = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            sender.connect(address).await.unwrap();
            recipient.connect(address).await.unwrap();
            let registration = SfuPacket {
                kind: SfuPacketKind::Register,
                room_id: [7; 16],
                sender_tag: 1,
                payload: &[],
            };
            sender.send(&registration.encode().unwrap()).await.unwrap();
            recipient
                .send(
                    &SfuPacket {
                        kind: SfuPacketKind::Keepalive,
                        sender_tag: 2,
                        ..registration
                    }
                    .encode()
                    .unwrap(),
                )
                .await
                .unwrap();
            let media = SfuPacket {
                kind: SfuPacketKind::RelayMedia,
                payload: b"process media",
                ..registration
            }
            .encode()
            .unwrap();
            let mut buffer = [0; 2048];
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    sender.send(&media).await.unwrap();
                    if let Ok(received) =
                        tokio::time::timeout(Duration::from_millis(50), recipient.recv(&mut buffer))
                            .await
                    {
                        let length = received.unwrap();
                        assert_eq!(&buffer[..length], media.as_slice());
                        break;
                    }
                }
            })
            .await
            .expect("configured process relay forwards UDP");
        }
        drop(process);
    }
}

#[tokio::test]
async fn serve_binary_reads_environment_and_persists_across_process_restarts() {
    let directory = tempfile::tempdir().unwrap();
    let (process, client, url) = start_process(directory.path()).await;
    let session = body(
        client
            .post(format!("{url}/api/v1/auth/register"))
            .json(&json!({"username": "alice", "password": PASSWORD}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(session["serverUrl"], url);
    assert_eq!(session["assistEasyTierRelay"], "tcp://relay.example:11010");
    assert_eq!(
        session["assistTailscaleControlUrl"],
        "https://headscale.example"
    );
    assert_eq!(session["sfuEndpoint"], "media.example:5000");
    assert_eq!(
        session["expiresAt"].as_u64().unwrap() - session["account"]["loggedInAt"].as_u64().unwrap(),
        600_000
    );
    let room = body(
        client
            .post(format!("{url}/api/v1/rooms"))
            .bearer_auth(token(&session))
            .json(&json!({"roomName": "Process-persistent room"}))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    assert!(directory.path().join("state.json").is_file());
    drop(process); // Abrupt termination must not lose an acknowledged transaction.
    let (process, client, url) = start_process(directory.path()).await;
    let login = body(
        client
            .post(format!("{url}/api/v1/auth/login"))
            .json(&json!({"username": "alice", "password": PASSWORD}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(login["account"]["userId"], session["account"]["userId"]);
    assert_eq!(login["lobbyRooms"], json!([room]));
    drop(process);
}

#[tokio::test]
async fn cli_invite_and_healthcheck_use_the_real_protocol_and_http_server() {
    let directory = tempfile::tempdir().unwrap();
    let server = HttpServer::start(directory.path(), ServerConfig::default()).await;
    let address = server.url.trim_start_matches("http://").to_owned();
    let healthy_address = address.clone();
    let healthy = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_lanvox-server"))
            .args(["healthcheck", "--bind-addr", &healthy_address])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        healthy.status.success(),
        "{}",
        String::from_utf8_lossy(&healthy.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&healthy.stdout).trim(), "ok");
    let invitation = tokio::task::spawn_blocking(|| {
        Command::new(env!("CARGO_BIN_EXE_lanvox-server"))
            .args([
                "invite",
                "--name",
                "CLI Room",
                "--mode",
                "easytier",
                "--peer",
                "tcp://relay.example:11010",
                "--sfu-addr",
                "media.example:5000",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(invitation.status.success());
    let ticket = RoomTicket::from_uri(String::from_utf8_lossy(&invitation.stdout).trim()).unwrap();
    assert_eq!(ticket.mode, NetworkMode::EasyTier);
    assert_eq!(ticket.room_name, "CLI Room");
    assert_eq!(ticket.bootstrap_peers, vec!["tcp://relay.example:11010"]);
    assert_eq!(ticket.sfu_addr.as_deref(), Some("media.example:5000"));
    server.stop().await;
    let unhealthy = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_lanvox-server"))
            .args(["healthcheck", "--bind-addr", &address])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        !unhealthy.status.success(),
        "An unavailable server must fail the Docker probe"
    );
}
