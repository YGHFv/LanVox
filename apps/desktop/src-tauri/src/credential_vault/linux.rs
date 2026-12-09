//! The desktop user's Secret Service is storage at rest, not an authorization
//! boundary against other programs running as that user. No plaintext fallback.
use super::{StoredDockerCredential, CORRUPT, INVALID, IO, MAX_RECORD_BYTES, UNAVAILABLE};
use secret_service::{Collection, EncryptionType, Item, SecretService};
use std::{
    collections::HashMap,
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub(super) const TARGET: &str = "LanVox/com.ygvlive.lanvox/docker-session/v1";
const SERVICE: &str = "org.freedesktop.secrets";
const OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
// A timed-out mutation may still execute in the daemon. Fail closed for this
// process so a queued logout can never acknowledge deletion ahead of that write.
// There is no detached mutation task and no automatic retry after uncertainty.
static INDETERMINATE: AtomicBool = AtomicBool::new(false);

pub(super) fn attributes(target: &str) -> HashMap<&str, &str> {
    HashMap::from([
        ("application", "com.ygvlive.lanvox"),
        ("service", "docker-session"),
        ("slot", target),
    ])
}

fn available(target: &str) -> Result<(), String> {
    if target.is_empty() || target.len() > 256 {
        return Err(INVALID.into());
    }
    if INDETERMINATE.load(Ordering::Acquire) {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

fn service_error(error: secret_service::Error) -> String {
    // Never format library/D-Bus errors: their messages can contain arguments.
    match error {
        secret_service::Error::Locked
        | secret_service::Error::Unavailable
        | secret_service::Error::NoResult
        | secret_service::Error::Prompt
        | secret_service::Error::PromptDisconnected => UNAVAILABLE.into(),
        secret_service::Error::Crypto(_) => CORRUPT.into(),
        _ => IO.into(),
    }
}

async fn connect() -> Result<(zbus::Connection, SecretService<'static>), String> {
    let connection = zbus::connection::Builder::session()
        .method_timeout(OPERATION_TIMEOUT)
        .build()
        .await
        .map_err(|_| UNAVAILABLE)?;
    let service = SecretService::connect_with_existing(EncryptionType::Dh, connection.clone())
        .await
        .map_err(|_| UNAVAILABLE)?;
    Ok((connection, service))
}

async fn owned_items<'a>(
    service: &'a SecretService<'_>,
    target: &str,
) -> Result<Vec<Item<'a>>, String> {
    let found = service
        .search_items(attributes(target))
        .await
        .map_err(service_error)?;
    let mut owned = Vec::with_capacity(found.unlocked.len() + found.locked.len());
    for item in found.unlocked.into_iter().chain(found.locked) {
        // SearchItems matches subsets. Refuse additional attributes instead of
        // reading/replacing/deleting an item whose ownership is ambiguous.
        let actual = item.get_attributes().await.map_err(service_error)?;
        let expected = attributes(target);
        if actual.len() != expected.len()
            || expected
                .iter()
                .any(|(key, value)| actual.get(*key).map(String::as_str) != Some(*value))
        {
            #[cfg(test)]
            eprintln!(
                "vault ownership rejected attributes_count={} expected_count={}",
                actual.len(),
                expected.len()
            );
            return Err(CORRUPT.into());
        }
        owned.push(item);
    }
    Ok(owned)
}

async fn persistent_collection<'a>(
    service: &'a SecretService<'_>,
) -> Result<Collection<'a>, String> {
    let collection = service
        .get_default_collection()
        .await
        .map_err(service_error)?;
    match service.get_collection_by_alias("session").await {
        Ok(session) if session.collection_path == collection.collection_path => {
            Err(UNAVAILABLE.into())
        }
        Ok(_) | Err(secret_service::Error::NoResult) => Ok(collection),
        Err(error) => Err(service_error(error)),
    }
}

async fn ensure_persistent_item(
    collection: &Collection<'_>,
    item: &Item<'_>,
    target: &str,
) -> Result<(), String> {
    let matches = collection
        .search_items(attributes(target))
        .await
        .map_err(service_error)?;
    if matches
        .iter()
        .any(|candidate| candidate.item_path == item.item_path)
    {
        Ok(())
    } else {
        // Do not promote a pre-existing session/other collection item to a
        // remembered credential. Deletion can still remove an exact owned slot.
        Err(UNAVAILABLE.into())
    }
}

fn decode(bytes: &[u8]) -> Result<StoredDockerCredential, String> {
    if bytes.is_empty() || bytes.len() > MAX_RECORD_BYTES {
        return Err(CORRUPT.into());
    }
    let record: StoredDockerCredential = serde_json::from_slice(bytes).map_err(|_| CORRUPT)?;
    record.validate().map_err(|_| CORRUPT)?;
    Ok(record)
}

pub(super) async fn read(target: &str) -> Result<Option<StoredDockerCredential>, String> {
    available(target)?;
    tokio::time::timeout(OPERATION_TIMEOUT, async {
        let (_, service) = connect().await?;
        let items = owned_items(&service, target).await?;
        if items.len() > 1 {
            return Err(CORRUPT.into());
        }
        let collection = persistent_collection(&service).await?;
        collection.ensure_unlocked().await.map_err(service_error)?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        ensure_persistent_item(&collection, item, target).await?;
        // Passive startup must not invoke Unlock or Prompt.
        item.ensure_unlocked().await.map_err(service_error)?;
        let bytes = item.get_secret().await.map_err(service_error)?;
        decode(&bytes).map(Some)
    })
    .await
    .map_err(|_| UNAVAILABLE.to_string())?
}

async fn mutation<F>(
    closed: &AtomicBool,
    attempted: &AtomicBool,
    timeout: Duration,
    operation: F,
) -> Result<(), String>
where
    F: Future<Output = Result<(), String>>,
{
    let result = tokio::time::timeout(timeout, operation)
        .await
        .unwrap_or_else(|_| Err(IO.into()));
    if result.is_err() && attempted.load(Ordering::Acquire) {
        closed.store(true, Ordering::Release);
    }
    result
}

pub(super) async fn write(target: &str, record: &StoredDockerCredential) -> Result<(), String> {
    available(target).inspect_err(|_| {
        #[cfg(test)]
        eprintln!("vault write preflight=available");
    })?;
    record.validate_for_write().inspect_err(|_| {
        #[cfg(test)]
        eprintln!("vault write preflight=record");
    })?;
    let bytes = serde_json::to_vec(record).map_err(|_| INVALID)?;
    let attempted = AtomicBool::new(false);
    #[cfg(test)]
    let stage = std::sync::atomic::AtomicUsize::new(0);
    let result = mutation(&INDETERMINATE, &attempted, OPERATION_TIMEOUT, async {
        let (_, service) = connect().await?;
        #[cfg(test)]
        stage.store(1, Ordering::Relaxed);
        let items = owned_items(&service, target).await?;
        if items.len() > 1 {
            return Err(CORRUPT.into());
        }
        #[cfg(test)]
        stage.store(2, Ordering::Relaxed);
        let collection = persistent_collection(&service).await?;
        if let Some(item) = items.first() {
            #[cfg(test)]
            stage.store(3, Ordering::Relaxed);
            ensure_persistent_item(&collection, item, target).await?;
            #[cfg(test)]
            stage.store(4, Ordering::Relaxed);
            item.ensure_unlocked().await.map_err(service_error)?;
            #[cfg(test)]
            stage.store(5, Ordering::Relaxed);
            attempted.store(true, Ordering::Release);
            item.set_secret(&bytes, "application/json")
                .await
                .map_err(service_error)?;
        } else {
            // Never create or unlock a collection, and never choose a session
            // collection that would falsely imply persistence across logins.
            #[cfg(test)]
            stage.store(6, Ordering::Relaxed);
            collection.ensure_unlocked().await.map_err(service_error)?;
            attempted.store(true, Ordering::Release);
            // Existing owned slots are replaced above. Creation deliberately
            // avoids replace=true: providers may apply subset matching and
            // replace an unrelated item carrying additional attributes. A race
            // that creates duplicate slots is detected by the post-search.
            #[cfg(test)]
            stage.store(7, Ordering::Relaxed);
            collection
                .create_item(
                    "LanVox Docker session",
                    attributes(target),
                    &bytes,
                    false,
                    "application/json",
                )
                .await
                .map_err(service_error)?;
        }
        #[cfg(test)]
        stage.store(8, Ordering::Relaxed);
        let current = owned_items(&service, target).await?;
        if current.len() != 1 {
            #[cfg(test)]
            eprintln!("vault verification rejected items_count={}", current.len());
            return Err(CORRUPT.into());
        }
        #[cfg(test)]
        stage.store(9, Ordering::Relaxed);
        let stored = current[0].get_secret().await.map_err(service_error)?;
        if stored != bytes {
            return Err(IO.into());
        }
        Ok(())
    })
    .await;
    #[cfg(test)]
    if let Err(error) = &result {
        // Only static stages and our public error categories. Never include
        // target, record, provider messages or D-Bus arguments in diagnostics.
        let stages = [
            "connect",
            "search_owned",
            "persistent_collection",
            "existing_membership",
            "existing_unlocked",
            "set_secret",
            "collection_unlocked",
            "create_item",
            "verify_owned",
            "readback",
        ];
        eprintln!(
            "vault write stage={} category={error}",
            stages[stage.load(Ordering::Relaxed)]
        );
    }
    result
}

pub(super) async fn delete(target: &str) -> Result<(), String> {
    available(target)?;
    let attempted = AtomicBool::new(false);
    mutation(&INDETERMINATE, &attempted, OPERATION_TIMEOUT, async {
        let (connection, service) = connect().await?;
        let items = owned_items(&service, target).await?;
        // Check every item before deleting any. Locked slots require the user
        // to unlock their keyring; logout never raises an authentication prompt.
        for item in &items {
            item.ensure_unlocked().await.map_err(service_error)?;
        }
        for item in items {
            let proxy = zbus::Proxy::new(
                &connection,
                SERVICE,
                item.item_path.as_str(),
                "org.freedesktop.Secret.Item",
            )
            .await
            .map_err(|_| IO)?;
            attempted.store(true, Ordering::Release);
            let prompt: zbus::OwnedObjectPath = proxy.call("Delete", &()).await.map_err(|_| IO)?;
            // The high-level Item::delete executes returned prompts. Here the
            // prompt is intentionally never started; no deletion is acknowledged.
            if prompt.as_str() != "/" {
                return Err(UNAVAILABLE.into());
            }
        }
        if !owned_items(&service, target).await?.is_empty() {
            return Err(IO.into());
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_expose_only_fixed_application_service_and_slot() {
        let attrs = attributes(TARGET);
        assert_eq!(attrs.len(), 3);
        assert_eq!(attrs.get("application"), Some(&"com.ygvlive.lanvox"));
        assert_eq!(attrs.get("service"), Some(&"docker-session"));
        assert_eq!(attrs.get("slot"), Some(&TARGET));
    }

    #[test]
    fn corrupt_record_bytes_are_rejected_without_debugging_secret_data() {
        assert!(decode(&[]).is_err());
        assert!(decode(&vec![b' '; MAX_RECORD_BYTES + 1]).is_err());
        assert!(decode(b"{}").is_err());
        assert!(decode(b"not-json").is_err());
    }

    #[tokio::test]
    async fn uncertain_mutation_closes_backend_but_preflight_failure_does_not() {
        let closed = AtomicBool::new(false);
        let attempted = AtomicBool::new(false);
        let preflight = mutation(&closed, &attempted, OPERATION_TIMEOUT, async {
            Err(UNAVAILABLE.into())
        })
        .await;
        assert_eq!(preflight, Err(UNAVAILABLE.into()));
        assert!(!closed.load(Ordering::Acquire));

        let uncertain = mutation(&closed, &attempted, OPERATION_TIMEOUT, async {
            attempted.store(true, Ordering::Release);
            Err(IO.into())
        })
        .await;
        assert_eq!(uncertain, Err(IO.into()));
        assert!(closed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn stalled_mutation_times_out_without_acknowledging_cleanup() {
        struct PendingOwner<'a>(&'a AtomicBool);
        impl Drop for PendingOwner<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let closed = AtomicBool::new(false);
        let attempted = AtomicBool::new(false);
        let owner_dropped = AtomicBool::new(false);
        let result = mutation(&closed, &attempted, Duration::from_millis(1), async {
            let _owner = PendingOwner(&owner_dropped);
            attempted.store(true, Ordering::Release);
            std::future::pending::<Result<(), String>>().await
        })
        .await;
        assert_eq!(result, Err(IO.into()));
        assert!(closed.load(Ordering::Acquire));
        assert!(owner_dropped.load(Ordering::Acquire));
    }
}
