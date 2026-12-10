//! Opt-in native tests. The checked fixture script owns the bus, HOME and daemon;
//! these ignored tests must never read a developer's existing desktop keyring.
use super::{
    linux, run_queue, Action, Reply, Request, StoredDockerCredential, CORRUPT, UNAVAILABLE,
};
use secret_service::{EncryptionType, SecretService};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, oneshot, Notify};

fn proc_starttime(stat: &str, pid: u32) -> Option<u64> {
    // comm is parenthesized and can itself contain ')' and whitespace.
    let (head, fields) = stat.rsplit_once(") ")?;
    if !head.starts_with(&format!("{pid} (")) {
        return None;
    }
    let starttime = fields.split_whitespace().nth(19)?.parse().ok()?;
    (starttime > 0).then_some(starttime)
}

#[test]
fn fixture_starttime_parses_parenthesized_comm_and_rejects_invalid_identity() {
    let fields = format!("S {}12345 0 0\n", "0 ".repeat(18));
    let stat = format!("123 (fixture ) nested ( comm)) {fields}");
    assert_eq!(proc_starttime(&stat, 123), Some(12345));
    assert_eq!(proc_starttime(&stat, 124), None);
    assert_eq!(proc_starttime("123 (short) S 0", 123), None);
    assert_eq!(proc_starttime(&stat.replace("12345", "0"), 123), None);
    assert_eq!(
        proc_starttime(&stat.replace("12345", "overflow"), 123),
        None
    );
}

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
    let expected_home = fixture.join("home");
    assert!(
        std::env::var_os("HOME").is_some_and(|home| Path::new(&home) == expected_home.as_path())
    );
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("Missing private bus");
    let expected = format!("unix:path={}", fixture.join("bus").display());
    assert!(address == expected || address.starts_with(&format!("{expected},guid=")));
    if with_daemon {
        let daemon = std::env::var("LANVOX_VAULT_TEST_DAEMON_PID")
            .expect("Use the script-owned keyring daemon");
        let pid = daemon.parse::<u32>().expect("Invalid fixture daemon PID");
        assert!(pid > 1);
        let expected = std::env::var("LANVOX_VAULT_TEST_DAEMON_STARTTIME")
            .expect("Missing fixture daemon starttime")
            .parse::<u64>()
            .expect("Invalid fixture daemon starttime");
        assert!(expected > 0);
        let stat =
            std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("Fixture daemon exited");
        assert_eq!(proc_starttime(&stat, pid), Some(expected));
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
    assert_eq!(linux::write(&target, &expected).await, Ok(()));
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
        .search_items(linux::search_attributes(&target))
        .await
        .unwrap_or_else(|_| panic!("Search failed"));
    let matched_count = matches.unlocked.len();
    assert!(matches.locked.is_empty() && matched_count == 1);
    let saved_attributes = matches.unlocked[0]
        .get_attributes()
        .await
        .unwrap_or_else(|_| panic!("Cannot inspect owned fixture attributes"));
    // Inspect the provider's real result independently of the production
    // ownership helper; never print the attribute map or its slot value.
    assert!(saved_attributes.len() == 4);
    assert!(saved_attributes.get("application").map(String::as_str) == Some("com.ygvlive.lanvox"));
    assert!(saved_attributes.get("service").map(String::as_str) == Some("docker-session"));
    assert!(saved_attributes.get("slot").map(String::as_str) == Some(target.as_str()));
    assert!(
        saved_attributes.get("xdg:schema").map(String::as_str)
            == Some("com.ygvlive.lanvox.DockerSession.v1")
    );

    // GNOME 40's file tracker compares st_mtime in whole seconds. Observe only
    // metadata in the already checked fixture's XDG data directory; do not read
    // keyring contents, alter timestamps, or restart the service.
    let fixture = PathBuf::from(
        std::env::var_os("LANVOX_VAULT_TEST_FIXTURE").expect("Missing private fixture"),
    );
    let data = fixture.join("data");
    assert!(
        std::env::var_os("XDG_DATA_HOME").is_some_and(|value| Path::new(&value) == data.as_path())
    );
    let keyrings = data.join("keyrings");
    assert!(keyrings.canonicalize().is_ok_and(|path| path == keyrings));
    let mut keyring_files = Vec::new();
    for entry in std::fs::read_dir(&keyrings).expect("Missing private keyring directory") {
        let path = entry.expect("Cannot inspect private keyring entry").path();
        if path
            .extension()
            .is_some_and(|extension| extension == "keyring")
        {
            assert!(path.canonicalize().is_ok_and(|resolved| resolved == path));
            assert!(std::fs::symlink_metadata(&path)
                .is_ok_and(|metadata| metadata.file_type().is_file()));
            keyring_files.push(path);
        }
    }
    // This fixture creates one persistent default collection; the session
    // collection is in memory. Refuse an ambiguous backing-file observation.
    assert!(keyring_files.len() == 1);
    let keyring_file = &keyring_files[0];
    let before_mtime = std::fs::metadata(keyring_file)
        .expect("Cannot stat private keyring")
        .mtime();
    assert!(before_mtime > 0);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("Clock before epoch")
                .as_secs();
            if now > before_mtime as u64 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("Private keyring mtime second boundary did not arrive");
    // Exactly one production write after the boundary, with a different token.
    // Fail immediately on operation error: the clock wait is not a write retry.
    let prior_token = expected.token.clone();
    expected.token = "synthetic-after-keyring-mtime-boundary".into();
    assert!(expected.token != prior_token);
    assert_eq!(linux::write(&target, &expected).await, Ok(()));
    let after_mtime = std::fs::metadata(keyring_file)
        .expect("Cannot stat updated private keyring")
        .mtime();
    assert!(after_mtime > before_mtime);

    // A fresh service connection and broad search exercise token search after
    // the observed file change. Internal reload is not directly observable.
    let refreshed_service = SecretService::connect(EncryptionType::Dh)
        .await
        .unwrap_or_else(|_| panic!("Cannot reconnect to private Secret Service"));
    let refreshed = refreshed_service
        .search_items(linux::search_attributes(&target))
        .await
        .unwrap_or_else(|_| panic!("Private search after mtime change failed"));
    assert!(refreshed.locked.is_empty() && refreshed.unlocked.len() == 1);
    assert!(refreshed.unlocked[0].item_path == matches.unlocked[0].item_path);
    let refreshed_attributes = refreshed.unlocked[0]
        .get_attributes()
        .await
        .unwrap_or_else(|_| panic!("Cannot inspect attributes after mtime change"));
    assert!(refreshed_attributes.len() == 4);
    assert!(
        refreshed_attributes.get("application").map(String::as_str) == Some("com.ygvlive.lanvox")
    );
    assert!(refreshed_attributes.get("service").map(String::as_str) == Some("docker-session"));
    assert!(refreshed_attributes.get("slot").map(String::as_str) == Some(target.as_str()));
    assert!(
        refreshed_attributes.get("xdg:schema").map(String::as_str)
            == Some("com.ygvlive.lanvox.DockerSession.v1")
    );
    let persisted_bytes = serde_json::to_vec(&expected).expect("Cannot encode synthetic record");
    assert!(refreshed.unlocked[0]
        .get_secret()
        .await
        .is_ok_and(|value| value == persisted_bytes));
    assert!(
        linux::read(&target).await.ok().flatten().is_some_and(
            |item| item.token == expected.token && item.server_url == expected.server_url
        )
    );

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

    let rejected_write = record();
    assert!(rejected_write.token != expected.token);
    for schema in [
        None,
        Some("org.freedesktop.Secret.Generic"),
        Some("com.example.LanVoxFixture.Unknown"),
    ] {
        let rejected_target = slot("rejected-schema");
        let mut rejected_attributes = linux::search_attributes(&rejected_target);
        if let Some(schema) = schema {
            rejected_attributes.insert("xdg:schema", schema);
        }
        let rejected_item = collection
            .create_item(
                "Rejected schema fixture item",
                rejected_attributes,
                &bytes,
                false,
                "application/json",
            )
            .await
            .unwrap_or_else(|_| panic!("Cannot seed rejected schema fixture"));
        let actual = rejected_item
            .get_attributes()
            .await
            .unwrap_or_else(|_| panic!("Cannot inspect rejected schema fixture"));
        assert!(actual.get("application").map(String::as_str) == Some("com.ygvlive.lanvox"));
        assert!(actual.get("service").map(String::as_str) == Some("docker-session"));
        assert!(actual.get("slot").map(String::as_str) == Some(rejected_target.as_str()));
        let observed_schema = actual.get("xdg:schema").map(String::as_str);
        if let Some(schema) = schema {
            assert!(actual.len() == 4 && observed_schema == Some(schema));
        } else {
            // GNOME may reload the schema-less seed from disk before this
            // inspection and expose its compatibility Generic schema. Both
            // representations must remain unowned; pure three-key matching is
            // also covered deterministically by the ownership unit tests.
            assert!(
                (actual.len() == 3 && observed_schema.is_none())
                    || (actual.len() == 4
                        && observed_schema == Some("org.freedesktop.Secret.Generic"))
            );
        }
        assert!(matches!(linux::read(&rejected_target).await, Err(error) if error == CORRUPT));
        assert!(rejected_item
            .get_secret()
            .await
            .is_ok_and(|value| value == bytes));
        assert_eq!(
            linux::write(&rejected_target, &rejected_write).await,
            Err(CORRUPT.into())
        );
        assert!(rejected_item
            .get_secret()
            .await
            .is_ok_and(|value| value == bytes));
        assert_eq!(linux::delete(&rejected_target).await, Err(CORRUPT.into()));
        assert!(rejected_item
            .get_secret()
            .await
            .is_ok_and(|value| value == bytes));
        // The application must refuse deletion. Cleanup uses only the exact
        // Item created by this isolated fixture, without a broader search.
        assert!(rejected_item.delete().await.is_ok());
    }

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
                        assert_eq!(linux::write(&target, &record).await, Ok(()));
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
