//! One application-owned session slot. Public preferences never contain its
//! bearer or optional login secret; callers hold both only in process memory.
use serde::{Deserialize, Serialize};
use tauri::{Manager, Runtime};
use tokio::sync::{mpsc, oneshot};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(test, target_os = "linux"))]
mod linux_tests;
#[cfg(windows)]
mod windows;

const INVALID: &str = "vault_invalid_record";
const CORRUPT: &str = "vault_corrupt";
const UNAVAILABLE: &str = "vault_unavailable";
const IO: &str = "vault_io";
const MAX_RECORD_BYTES: usize = 1024;
const MAX_USERNAME_BYTES: usize = 32;
const MAX_PASSWORD_BYTES: usize = 1024;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

// Intentionally no Debug: neither a native error nor a test failure may dump a
// session. The fixed schema excludes account profiles and all room tickets.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredDockerCredential {
    pub schema: u8,
    pub server_url: String,
    pub token: String,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl StoredDockerCredential {
    pub fn validate(&self) -> Result<(), String> {
        let login_secret_valid = match (self.schema, &self.username, &self.password) {
            (1, None, None) => true,
            (2, Some(username), Some(password)) => {
                !username.is_empty()
                    && username.len() <= MAX_USERNAME_BYTES
                    && username.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
                    })
                    && password.len() >= 4
                    && password.len() <= MAX_PASSWORD_BYTES
                    && !password.chars().any(char::is_control)
            }
            _ => false,
        };
        if !login_secret_valid
            || self.server_url.len() > 256
            || self.token.is_empty()
            || self.token.len() > 512
            || !self.token.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
            || self.expires_at == 0
            || self.expires_at > MAX_SAFE_INTEGER
        {
            return Err(INVALID.into());
        }
        let url = url::Url::parse(&self.server_url).map_err(|_| INVALID)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.authority().contains('@')
            || url.query().is_some()
            || url.fragment().is_some()
            || url.as_str().trim_end_matches('/') != self.server_url
        {
            return Err(INVALID.into());
        }
        let bytes = serde_json::to_vec(self).map_err(|_| INVALID)?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(INVALID.into());
        }
        Ok(())
    }

    pub fn validate_for_write(&self) -> Result<(), String> {
        self.validate()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| INVALID)?
            .as_millis();
        if u128::from(self.expires_at) <= now {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct CredentialRead {
    supported: bool,
    credential: Option<StoredDockerCredential>,
}

enum Action {
    Read,
    Write(StoredDockerCredential),
    Delete,
}
enum Reply {
    Read(CredentialRead),
    Done,
}
struct Request {
    action: Action,
    reply: oneshot::Sender<Result<Reply, String>>,
}
struct VaultQueue(mpsc::Sender<Request>);

async fn run_queue<F, Fut>(mut requests: mpsc::Receiver<Request>, mut backend: F)
where
    F: FnMut(Action) -> Fut,
    Fut: std::future::Future<Output = Result<Reply, String>>,
{
    while let Some(request) = requests.recv().await {
        // An accepted request owns its operation. Losing the IPC receiver does
        // not cancel a native write and let a later Delete race past it.
        let result = backend(request.action).await;
        let _ = request.reply.send(result);
    }
}

pub fn init<R: Runtime>(app: &tauri::AppHandle<R>) {
    let (sender, receiver) = mpsc::channel(32);
    app.manage(VaultQueue(sender));
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        run_queue(receiver, move |action| {
            let app = app.clone();
            async move { perform(&app, action).await }
        })
        .await;
    });
}

async fn perform<R: Runtime>(app: &tauri::AppHandle<R>, action: Action) -> Result<Reply, String> {
    match action {
        Action::Read => {
            if !cfg!(any(windows, target_os = "android", target_os = "linux")) {
                return Ok(Reply::Read(CredentialRead {
                    supported: false,
                    credential: None,
                }));
            }
            let credential = platform_read(app).await?;
            if let Some(record) = &credential {
                record.validate().map_err(|_| CORRUPT)?;
            }
            Ok(Reply::Read(CredentialRead {
                supported: true,
                credential,
            }))
        }
        Action::Write(record) => {
            record.validate_for_write()?;
            platform_write(app, record).await?;
            Ok(Reply::Done)
        }
        Action::Delete => {
            platform_delete(app).await?;
            Ok(Reply::Done)
        }
    }
}

async fn platform_read<R: Runtime>(
    _app: &tauri::AppHandle<R>,
) -> Result<Option<StoredDockerCredential>, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(|| windows::read(windows::TARGET))
            .await
            .map_err(|_| IO.to_string())?
    }
    #[cfg(target_os = "android")]
    {
        crate::mobile::read_docker_credential(_app).await
    }
    #[cfg(target_os = "linux")]
    {
        linux::read(linux::TARGET).await
    }
    #[cfg(not(any(windows, target_os = "android", target_os = "linux")))]
    Err(UNAVAILABLE.into())
}

async fn platform_write<R: Runtime>(
    _app: &tauri::AppHandle<R>,
    _record: StoredDockerCredential,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || windows::write(windows::TARGET, &_record))
            .await
            .map_err(|_| IO.to_string())?
    }
    #[cfg(target_os = "android")]
    {
        crate::mobile::write_docker_credential(_app, &_record).await
    }
    #[cfg(target_os = "linux")]
    {
        linux::write(linux::TARGET, &_record).await
    }
    #[cfg(not(any(windows, target_os = "android", target_os = "linux")))]
    Err(UNAVAILABLE.into())
}

async fn platform_delete<R: Runtime>(_app: &tauri::AppHandle<R>) -> Result<(), String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(|| windows::delete(windows::TARGET))
            .await
            .map_err(|_| IO.to_string())?
    }
    #[cfg(target_os = "android")]
    {
        crate::mobile::delete_docker_credential(_app).await
    }
    #[cfg(target_os = "linux")]
    {
        linux::delete(linux::TARGET).await
    }
    #[cfg(not(any(windows, target_os = "android", target_os = "linux")))]
    Err(UNAVAILABLE.into())
}

fn allowed_window(label: &str, url: &url::Url, dev: Option<&url::Url>) -> bool {
    label == "main"
        && (url.scheme() == "tauri" && url.host_str() == Some("localhost") && url.port().is_none()
            || matches!(url.scheme(), "http" | "https")
                && url.host_str() == Some("tauri.localhost")
                && url.port().is_none()
            || dev.is_some_and(|dev| dev.origin() == url.origin()))
        && url.username().is_empty()
        && !url.authority().contains('@')
}

/// Additional current-window check for application commands with native
/// authority. Tauri's runtime ACL still validates the actual invoke origin.
pub(crate) fn authorize_main_window<R: Runtime>(
    window: &tauri::WebviewWindow<R>,
) -> Result<(), String> {
    // Tauri 2.13 rejects a remote InvokeRequest.url without an ACL before
    // dispatching custom app commands (also without an AppManifest). That
    // runtime check supplies the actual request-origin boundary; window.url()
    // below is only an additional main-window/current-origin restriction.
    let current = window.url().map_err(|_| UNAVAILABLE)?;
    #[cfg(debug_assertions)]
    let dev = window.app_handle().config().build.dev_url.as_ref();
    #[cfg(not(debug_assertions))]
    let dev = None;
    if !allowed_window(window.label(), &current, dev) {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

async fn request<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    action: Action,
) -> Result<Reply, String> {
    authorize_main_window(&window)?;
    let sender = window.state::<VaultQueue>().0.clone();
    let (reply, response) = oneshot::channel();
    // No per-command timeout: a mobile IPC timeout cannot roll back a write.
    sender
        .send(Request { action, reply })
        .await
        .map_err(|_| UNAVAILABLE)?;
    response.await.map_err(|_| UNAVAILABLE)?
}

#[tauri::command]
pub async fn load_docker_credential<R: Runtime>(
    window: tauri::WebviewWindow<R>,
) -> Result<CredentialRead, String> {
    match request(window, Action::Read).await? {
        Reply::Read(read) => Ok(read),
        Reply::Done => Err(IO.into()),
    }
}

#[tauri::command]
pub async fn save_docker_credential<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    credential: serde_json::Value,
) -> Result<(), String> {
    // Parse inside the command so serde's rich errors cannot echo a malformed
    // credential field back through Tauri's automatic argument error formatter.
    let credential: StoredDockerCredential =
        serde_json::from_value(credential).map_err(|_| INVALID)?;
    credential.validate_for_write()?;
    match request(window, Action::Write(credential)).await? {
        Reply::Done => Ok(()),
        Reply::Read(_) => Err(IO.into()),
    }
}

#[tauri::command]
pub async fn delete_docker_credential<R: Runtime>(
    window: tauri::WebviewWindow<R>,
) -> Result<(), String> {
    match request(window, Action::Delete).await? {
        Reply::Done => Ok(()),
        Reply::Read(_) => Err(IO.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn record() -> StoredDockerCredential {
        StoredDockerCredential {
            schema: 2,
            server_url: "https://[2001:db8::1]:8443/api".into(),
            token: "verification-session".into(),
            expires_at: 4_102_444_800_000,
            username: Some("verification-user".into()),
            password: Some("verification-password".into()),
        }
    }

    #[test]
    fn records_enforce_canonical_namespace_sizes_and_exact_schema_without_logging_bearers() {
        assert!(record().validate_for_write().is_ok());
        for server_url in [
            "HTTPS://Example.com",
            "https://example.com/",
            "https://u:p@example.com",
            "https://example.com?q=secret",
            "https://example.com#fragment",
            "ftp://example.com",
        ] {
            assert!(StoredDockerCredential {
                server_url: server_url.into(),
                ..record()
            }
            .validate()
            .is_err());
        }
        let mut invalid = record();
        invalid.token = "x".repeat(513);
        assert!(invalid.validate().is_err());
        invalid.token = "token\n".into();
        assert!(invalid.validate().is_err());
        invalid = record();
        invalid.expires_at = MAX_SAFE_INTEGER + 1;
        assert!(invalid.validate().is_err());
        invalid.expires_at = 1;
        assert!(invalid.validate().is_ok() && invalid.validate_for_write().is_err());
        let mut value = serde_json::to_value(record()).unwrap();
        assert!(value.get("serverUrl").is_some() && value.get("expiresAt").is_some());
        value["ticketUri"] = serde_json::json!("not-accepted");
        assert!(serde_json::from_value::<StoredDockerCredential>(value).is_err());
    }

    #[test]
    fn legacy_token_records_and_password_records_require_bounded_complete_schema() {
        let legacy = serde_json::json!({
            "schema": 1,
            "serverUrl": "https://[2001:db8::1]:8443/api",
            "token": "legacy-session",
            "expiresAt": 4102444800000_u64,
        });
        let legacy: StoredDockerCredential = serde_json::from_value(legacy).unwrap();
        assert!(legacy.validate().is_ok());
        assert!(legacy.validate_for_write().is_ok());

        let mut invalid = record();
        invalid.username = None;
        assert!(invalid.validate().is_err());
        invalid = record();
        invalid.password = Some("x".repeat(MAX_PASSWORD_BYTES + 1));
        assert!(invalid.validate().is_err());
        invalid = record();
        invalid.password = Some("contains\ncontrol".into());
        assert!(invalid.validate().is_err());
        invalid = record();
        invalid.schema = 1;
        assert!(invalid.validate().is_err());
        invalid = record();
        invalid.password = Some("p".repeat(MAX_PASSWORD_BYTES));
        assert!(
            invalid.validate().is_err(),
            "the full record cap still applies"
        );
    }

    #[test]
    fn only_main_local_origin_can_access_the_fixed_session_slot() {
        let local = url::Url::parse("http://tauri.localhost/index.html").unwrap();
        let dev = url::Url::parse("http://localhost:1420").unwrap();
        assert!(allowed_window("main", &local, None));
        assert!(!allowed_window("screen-viewer", &local, Some(&dev)));
        assert!(!allowed_window("main", &dev, None));
        assert!(allowed_window("main", &dev, Some(&dev)));
        for external in [
            "https://tauri.localhost.evil",
            "https://example.com",
            "http://localhost:1421",
        ] {
            assert!(!allowed_window(
                "main",
                &url::Url::parse(external).unwrap(),
                Some(&dev)
            ));
        }
    }

    #[tokio::test]
    async fn accepted_write_finishes_after_receiver_cancels_before_queued_delete() {
        let (sender, receiver) = mpsc::channel(32);
        let state = Arc::new(Mutex::new(Vec::new()));
        let observed = state.clone();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let started = entered.clone();
        let gate = release.clone();
        let worker = tokio::spawn(async move {
            run_queue(receiver, move |action| {
                let started = started.clone();
                let gate = gate.clone();
                let observed = observed.clone();
                async move {
                    match action {
                        Action::Write(_) => {
                            started.notify_one();
                            gate.notified().await;
                            observed.lock().unwrap().push("write");
                        }
                        Action::Delete => observed.lock().unwrap().push("delete"),
                        Action::Read => unreachable!(),
                    }
                    Ok(Reply::Done)
                }
            })
            .await;
        });
        let (reply, response) = oneshot::channel();
        sender
            .send(Request {
                action: Action::Write(record()),
                reply,
            })
            .await
            .ok()
            .unwrap();
        entered.notified().await;
        drop(response);
        let (reply, response) = oneshot::channel();
        sender
            .send(Request {
                action: Action::Delete,
                reply,
            })
            .await
            .ok()
            .unwrap();
        assert!(state.lock().unwrap().is_empty());
        release.notify_one();
        assert!(matches!(response.await, Ok(Ok(Reply::Done))));
        drop(sender);
        worker.await.unwrap();
        assert_eq!(*state.lock().unwrap(), ["write", "delete"]);
    }
}
