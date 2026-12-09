//! Opt-in native tests. The checked fixture script owns the bus, HOME and daemon;
//! these ignored tests must never read a developer's existing desktop keyring.
use super::{
    linux, run_queue, Action, Reply, Request, StoredDockerCredential, CORRUPT, UNAVAILABLE,
};
use secret_service::{EncryptionType, SecretService};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{mpsc, oneshot, Notify};

fn assert_private_fixture(with_daemon: bool) {
    let fixture = PathBuf::from(
        std::env::var_os("LANVOX_VAULT_TEST_FIXTURE").expect("Use scripts/test-linux-vault.sh"),
    );
    assert!(fixture.is_absolute());
    assert!(fixture
        .parent()
        .is_some_and(|parent| parent.ends_with(".packaging/linux-vault-tests")));
    assert!(fixture
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("fixture-")));
    assert!(fixture.canonicalize().is_ok_and(|path| path == fixture));
    assert!(std::fs::read_to_string(fixture.join("fixture-marker"))
        .is_ok_and(|value| value == "LanVox isolated vault test fixture v1\n"));
    assert!(
        std::env::var_os("HOME").is_some_and(|home| PathBuf::from(home) == fixture.join("home"))
    );
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("Missing private bus");
    let expected = format!("unix:path={}", fixture.join("bus").display());
    assert!(address == expected || address.starts_with(&format!("{expected},guid=")));
    if with_daemon {
        let daemon = std::env::var("LANVOX_VAULT_TEST_DAEMON_PID")
            .expect("Use the script-owned keyring daemon");
        assert!(daemon.parse::<u32>().is_ok_and(|pid| pid > 1));
        assert!(PathBuf::from(format!("/proc/{daemon}/exe")).exists());
    }
}

fn slot(suffix: &str) -> String {
    format!(
        "LanVoxVerification/{}/{}/{suffix}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("Clock before epoch")
            .as_nanos()
    )
}

fn record() -> StoredDockerCredential {
    StoredDockerCredential {
        schema: 1,
        server_url: "https://[2001:db8::1]:8443/api".into(),
        token: "synthetic-native-vault-verification".into(),
        expires_at: 4_102_444_800_000,
        username: None,
        password: None,
    }
}

#[tokio::test]
#[ignore = "Requires scripts/test-linux-vault.sh private bus with no activated services"]
async fn native_missing_service_is_unavailable() {
    assert_private_fixture(false);
    assert!(
        matches!(linux::read(&slot("absent-service")).await, Err(error) if error == UNAVAILABLE)
    );
}

#[tokio::test]
#[ignore = "Requires scripts/test-linux-vault.sh private bus and owned GNOME keyring"]
async fn native_private_keyring_roundtrip_and_boundaries() {
    assert_private_fixture(true);
    let service = SecretService::connect(EncryptionType::Dh)
        .await
        .unwrap_or_else(|_| panic!("Private Secret Service connection failed"));
    let collection = service
        .get_default_collection()
        .await
        .unwrap_or_else(|_| panic!("Private default collection missing"));
    assert!(collection.is_locked().await.is_ok_and(|locked| !locked));
    let target = slot("roundtrip");
    assert!(linux::read(&target).await.is_ok_and(|item| item.is_none()));
    assert!(linux::delete(&target).await.is_ok());

    // Search is subset matching in Secret Service. An extra attribute makes
    // ownership ambiguous: fail closed and preserve the existing item.
    let mut unrelated_attributes = linux::attributes(&target);
    unrelated_attributes.insert("unrelated-fixture-owner", "preserve");
    let unrelated = collection
        .create_item(
            "Unrelated fixture item",
            unrelated_attributes,
            b"synthetic-unrelated-secret",
            false,
            "application/json",
        )
        .await
        .unwrap_or_else(|_| panic!("Cannot seed unrelated fixture item"));
    let mut expected = record();
    assert!(matches!(linux::read(&target).await, Err(error) if error == CORRUPT));
    assert!(matches!(linux::write(&target, &expected).await, Err(error) if error == CORRUPT));
    assert!(matches!(linux::delete(&target).await, Err(error) if error == CORRUPT));
    assert!(unrelated
        .get_secret()
        .await
        .is_ok_and(|value| value == b"synthetic-unrelated-secret"));
    assert!(unrelated.delete().await.is_ok());
    assert!(linux::write(&target, &expected).await.is_ok());
    let restored = linux::read(&target)
        .await
        .ok()
        .flatten()
        .expect("Missing saved record");
    assert!(restored.token == expected.token && restored.server_url == expected.server_url);
    expected.token = "synthetic-native-vault-replacement".into();
    assert!(linux::write(&target, &expected).await.is_ok());
    assert!(linux::read(&target)
        .await
        .ok()
        .flatten()
        .is_some_and(|item| item.token == expected.token));

    let matches = service
        .search_items(linux::attributes(&target))
        .await
        .unwrap_or_else(|_| panic!("Search failed"));
    let matched_count = matches.unlocked.len();
    assert!(matches.locked.is_empty() && matched_count == 1);
    // Explicitly replace=false creates a cross-process duplicate, which reads
    // and writes must reject rather than pick an arbitrary token.
    let bytes = serde_json::to_vec(&expected).expect("Cannot encode synthetic record");
    collection
        .create_item(
            "Duplicate fixture item",
            linux::attributes(&target),
            &bytes,
            false,
            "application/json",
        )
        .await
        .unwrap_or_else(|_| panic!("Cannot seed duplicate"));
    assert!(matches!(linux::read(&target).await, Err(error) if error == CORRUPT));
    assert!(matches!(linux::write(&target, &expected).await, Err(error) if error == CORRUPT));
    assert!(linux::delete(&target).await.is_ok());
    assert!(linux::read(&target).await.is_ok_and(|item| item.is_none()));

    for malformed in [b"invalid-json".to_vec(), vec![b'x'; 1025]] {
        collection
            .create_item(
                "Corrupt fixture item",
                linux::attributes(&target),
                &malformed,
                false,
                "application/json",
            )
            .await
            .unwrap_or_else(|_| panic!("Cannot seed corrupt item"));
        assert!(matches!(linux::read(&target).await, Err(error) if error == CORRUPT));
        assert!(linux::delete(&target).await.is_ok());
    }

    // A valid JSON item in a session-only collection must never be reported as
    // persistent account memory. Explicit cleanup still removes the owned slot.
    let session = service
        .get_collection_by_alias("session")
        .await
        .unwrap_or_else(|_| panic!("Private session collection missing"));
    let ephemeral_target = slot("ephemeral");
    session
        .create_item(
            "Ephemeral fixture item",
            linux::attributes(&ephemeral_target),
            &bytes,
            false,
            "application/json",
        )
        .await
        .unwrap_or_else(|_| panic!("Cannot seed ephemeral item"));
    assert!(matches!(linux::read(&ephemeral_target).await, Err(error) if error == UNAVAILABLE));
    assert!(
        matches!(linux::write(&ephemeral_target, &expected).await, Err(error) if error == UNAVAILABLE)
    );
    assert!(linux::delete(&ephemeral_target).await.is_ok());

    real_write_remains_owned_after_receiver_cancels().await;

    // Lock is last: no unlock prompt is allowed in this fixture or passive
    // startup read. The disposable HOME is removed by the owning script.
    assert!(linux::write(&target, &expected).await.is_ok());
    assert!(collection.lock().await.is_ok());
    assert!(matches!(linux::read(&target).await, Err(error) if error == UNAVAILABLE));
    assert!(matches!(linux::write(&target, &expected).await, Err(error) if error == UNAVAILABLE));
    assert!(matches!(linux::delete(&target).await, Err(error) if error == UNAVAILABLE));
}

async fn real_write_remains_owned_after_receiver_cancels() {
    let target = Arc::new(slot("queue"));
    let written = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (sender, receiver) = mpsc::channel(4);
    let worker_target = target.clone();
    let worker_written = written.clone();
    let worker_release = release.clone();
    let worker = tokio::spawn(async move {
        run_queue(receiver, move |action| {
            let target = worker_target.clone();
            let written = worker_written.clone();
            let release = worker_release.clone();
            async move {
                match action {
                    Action::Write(record) => {
                        // Hold the accepted operation before its actual DBus
                        // write while the receiver cancels and Delete queues.
                        written.notify_one();
                        release.notified().await;
                        assert!(linux::write(&target, &record).await.is_ok());
                        assert!(linux::read(&target).await.is_ok_and(|item| item.is_some()));
                        Ok(Reply::Done)
                    }
                    Action::Delete => {
                        linux::delete(&target).await?;
                        Ok(Reply::Done)
                    }
                    Action::Read => unreachable!(),
                }
            }
        })
        .await;
    });
    let (reply, response) = oneshot::channel();
    assert!(sender
        .send(Request {
            action: Action::Write(record()),
            reply
        })
        .await
        .is_ok());
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(30), written.notified())
            .await
            .is_ok()
    );
    drop(response);
    let (reply, response) = oneshot::channel();
    assert!(sender
        .send(Request {
            action: Action::Delete,
            reply
        })
        .await
        .is_ok());
    assert!(linux::read(&target).await.is_ok_and(|item| item.is_none()));
    release.notify_one();
    assert!(matches!(response.await, Ok(Ok(Reply::Done))));
    drop(sender);
    assert!(worker.await.is_ok());
    assert!(linux::read(&target).await.is_ok_and(|item| item.is_none()));
}
