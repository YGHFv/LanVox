use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use tokio::sync::Notify;

fn encoded_stream(fields: Vec<Variant<'static>>) -> OwnedVariant {
    let structure = fields
        .into_iter()
        .fold(zbus::Structure::builder(), |builder, field| {
            builder.append_field(field)
        })
        .build()
        .unwrap();
    let mut array = zbus::Array::new(structure.signature());
    array.append(Variant::Structure(structure)).unwrap();
    OwnedVariant::try_from(array).unwrap()
}
fn stream_map(fields: Vec<Variant<'static>>) -> Results {
    HashMap::from([("streams".into(), encoded_stream(fields))])
}
fn valid_stream() -> Results {
    stream_map(vec![
        Variant::from(42u32),
        Variant::from(HashMap::<String, OwnedVariant>::new()),
    ])
}

#[test]
fn untrusted_dynamic_structures_and_session_paths_fail_without_tuple_panics() {
    assert!(owned_path(":1.23", "request", "lvx_1").is_ok());
    assert!(owned_path(":1.23", "request", "bad/token").is_err());
    assert!(owned_path("invalid", "request", "token").is_err());
    for fields in [
        vec![Variant::from(42u32)],
        vec![
            Variant::from(42u32),
            Variant::from(1u32),
            Variant::from(2u32),
        ],
    ] {
        assert_eq!(
            stream_result(stream_map(fields), 6),
            Err(PortalError::Protocol)
        );
    }
    assert_eq!(stream_result(valid_stream(), 6).unwrap().node, 42);
    for fields in [
        vec![Variant::from(1i32)],
        vec![
            Variant::from(1i32),
            Variant::from(2i32),
            Variant::from(3i32),
        ],
    ] {
        let size = fields
            .into_iter()
            .fold(zbus::Structure::builder(), |b, f| b.append_field(f))
            .build()
            .unwrap();
        let properties =
            HashMap::from([("size".to_owned(), OwnedVariant::try_from(size).unwrap())]);
        assert_eq!(
            stream_result(
                stream_map(vec![Variant::from(42u32), Variant::from(properties)]),
                6
            ),
            Err(PortalError::Protocol)
        );
    }
    for text in ["invalid path", "", "/bad//path"] {
        assert_eq!(
            session_result(&HashMap::from([(
                "session_handle".into(),
                string_value(text)
            )])),
            Err(PortalError::Protocol)
        );
    }
    let path = "/org/freedesktop/portal/desktop/session/1_5/lvx_1";
    assert_eq!(
        session_result(&HashMap::from([(
            "session_handle".into(),
            string_value(path)
        )]))
        .unwrap()
        .as_str(),
        path
    );
    let object = ObjectPath::try_from(path).unwrap();
    assert_eq!(
        session_result(&HashMap::from([("session_handle".into(), object.into())]))
            .unwrap()
            .as_str(),
        path
    );
}

#[test]
fn raw_method_replies_require_original_envelope_before_body_interpretation() {
    let client = ":1.42";
    let owner = ":1.43";
    let foreign = ":1.44";
    let call = Message::method_call(DESKTOP, "CreateSession")
        .sender(client)
        .destination(owner)
        .interface(SCREENCAST)
        .build(&())
        .unwrap();
    let check = |reply: &Message| raw_reply_envelope(reply, &call, owner, client);
    let returned = Message::method_return(&call.header())
        .sender(owner)
        .build(&())
        .unwrap();
    assert_eq!(check(&returned), Some(Ok(())));

    for error in [
        "org.freedesktop.DBus.Error.NotSupported",
        "com.example.LanVoxFixture.Failed",
    ] {
        for sender in [owner, DBUS] {
            // Even an unexpected Error body type must never be interpreted as
            // a successful return or require decoding error text.
            let reply = Message::error(&call.header(), error)
                .sender(sender)
                .build(&123u32)
                .unwrap();
            assert_eq!(check(&reply), Some(Err(PortalError::Unavailable)));
        }
    }
    let dbus_return = Message::method_return(&call.header())
        .sender(DBUS)
        .build(&())
        .unwrap();
    assert_eq!(check(&dbus_return), None);
    let missing_sender = Message::method_return(&call.header()).build(&()).unwrap();
    assert_eq!(check(&missing_sender), None);
    let wrong_destination = Message::method_return(&call.header())
        .sender(owner)
        .destination(foreign)
        .build(&())
        .unwrap();
    assert_eq!(check(&wrong_destination), None);
    let no_sender_call = Message::method_call(DESKTOP, "CreateSession")
        .build(&())
        .unwrap();
    let missing_destination = Message::method_return(&no_sender_call.header())
        .sender(owner)
        .reply_serial(Some(call.primary_header().serial_num()))
        .build(&())
        .unwrap();
    assert!(missing_destination.header().destination().is_none());
    assert_eq!(check(&missing_destination), None);
    assert_ne!(
        no_sender_call.primary_header().serial_num(),
        call.primary_header().serial_num()
    );
    for serial in [None, Some(no_sender_call.primary_header().serial_num())] {
        let reply = Message::method_return(&call.header())
            .sender(owner)
            .reply_serial(serial)
            .build(&())
            .unwrap();
        assert_eq!(check(&reply), None);
    }
    let signal = Message::signal(DESKTOP, REQUEST, "Response")
        .sender(owner)
        .destination(client)
        .reply_serial(Some(call.primary_header().serial_num()))
        .build(&())
        .unwrap();
    assert_eq!(check(&signal), None);

    // A byte array has a four-byte length prefix. Exercise the inclusive body
    // limit as well as one byte over it, including trusted routing Errors.
    let at_limit = vec![0u8; MAX_BODY - 4];
    let over_limit = vec![0u8; MAX_BODY - 3];
    let reply = Message::method_return(&call.header())
        .sender(owner)
        .build(&at_limit)
        .unwrap();
    assert_eq!(reply.body().len(), MAX_BODY);
    assert_eq!(check(&reply), Some(Ok(())));
    for sender in [owner, DBUS, foreign] {
        let reply = Message::error(&call.header(), "com.example.LanVoxFixture.Failed")
            .sender(sender)
            .build(&over_limit)
            .unwrap();
        assert_eq!(reply.body().len(), MAX_BODY + 1);
        assert_eq!(
            check(&reply),
            if sender == foreign {
                None
            } else {
                Some(Err(PortalError::Protocol))
            }
        );
    }
    for body in [&at_limit, &over_limit] {
        let foreign_return = Message::method_return(&call.header())
            .sender(foreign)
            .build(body)
            .unwrap();
        assert_eq!(check(&foreign_return), None);
    }
    let oversized_return = Message::method_return(&call.header())
        .sender(owner)
        .build(&over_limit)
        .unwrap();
    assert_eq!(check(&oversized_return), Some(Err(PortalError::Protocol)));
}

fn private_fixture() -> String {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let uid = std::fs::metadata("/proc/self").unwrap().uid();
    let owned_directory = |directory: &Path| {
        assert_eq!(directory.canonicalize().unwrap(), directory);
        let metadata = std::fs::symlink_metadata(directory).unwrap();
        assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
        assert_eq!(metadata.uid(), uid);
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
    };
    // No connection (including absent-service probes) before every confinement
    // invariant succeeds. Never fall back to the caller's session bus.
    let root = PathBuf::from(
        std::env::var_os("LANVOX_PORTAL_TEST_FIXTURE").expect("private fixture required"),
    );
    let canonical = root.canonicalize().unwrap();
    assert_eq!(root, canonical);
    assert!(root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("fixture-"));
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let checkout_parent = repo.join(".packaging/linux-portal-tests");
    let runner_parent = std::env::var_os("RUNNER_TEMP").map(|p| {
        PathBuf::from(p)
            .canonicalize()
            .unwrap()
            .join("lanvox-portal-tests")
    });
    assert!(
        root.parent() == Some(checkout_parent.as_path())
            || runner_parent
                .as_ref()
                .is_some_and(|p| root.parent() == Some(p.as_path()))
    );
    owned_directory(&root);
    let marker = root.join(".lanvox-portal-fixture");
    let metadata = std::fs::symlink_metadata(&marker).unwrap();
    assert!(metadata.is_file() && !metadata.file_type().is_symlink());
    assert_eq!(metadata.uid(), uid);
    assert_eq!(
        std::fs::read_to_string(marker).unwrap(),
        "LanVox isolated portal test fixture v1\n"
    );
    for (key, suffix) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("XDG_CONFIG_DIRS", "config"),
        ("XDG_DATA_DIRS", "data"),
    ] {
        let configured = std::env::var_os(key).unwrap();
        let expected = root.join(suffix);
        assert_eq!(Path::new(&configured), expected.as_path());
        owned_directory(&expected);
    }
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    assert_eq!(address, format!("unix:path={}", root.join("bus").display()));
    assert_eq!(std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap(), address);
    assert!(!std::env::vars_os().any(|(key, _)| key.to_string_lossy().starts_with("DBUS_STARTER_")));
    let pid: u32 = std::env::var("LANVOX_PORTAL_TEST_BUS_PID")
        .unwrap()
        .parse()
        .unwrap();
    assert!(pid > 1);
    assert_eq!(
        std::fs::metadata(format!("/proc/{pid}")).unwrap().uid(),
        uid
    );
    assert_eq!(
        std::fs::read_link(format!("/proc/{pid}/exe"))
            .unwrap()
            .file_name()
            .unwrap(),
        "dbus-daemon"
    );
    let command = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap();
    let config_argument = format!("--config-file={}", root.join("bus.conf").display());
    let arguments: Vec<_> = command
        .split(|byte| *byte == 0)
        .filter(|arg| !arg.is_empty())
        .collect();
    assert_eq!(arguments.len(), 3);
    assert_eq!(arguments[1], b"--nofork");
    assert_eq!(arguments[2], config_argument.as_bytes());
    let config = std::fs::read_to_string(root.join("bus.conf")).unwrap();
    assert!(!config.contains("include") && !config.contains("servicedir"));
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let start = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(19)
        .unwrap();
    assert_eq!(
        start,
        std::env::var("LANVOX_PORTAL_TEST_BUS_STARTTIME").unwrap()
    );
    address
}

async fn connect(address: &str) -> Connection {
    zbus::connection::Builder::address(address)
        .method_timeout(Duration::from_secs(2))
        .build()
        .await
        .unwrap()
}

#[derive(Clone, Copy)]
struct Behavior {
    response_first: bool,
    hold: Option<&'static str>,
    mismatched_request: bool,
    malformed_session: bool,
    closed_on_start: bool,
    no_reply_close: bool,
    hold_close: bool,
    error: Option<(&'static str, &'static str)>,
}
impl Default for Behavior {
    fn default() -> Self {
        Self {
            response_first: true,
            hold: None,
            mismatched_request: false,
            malformed_session: false,
            closed_on_start: false,
            no_reply_close: false,
            hold_close: false,
            error: None,
        }
    }
}
struct Observed {
    calls: AtomicUsize,
    request_closes: AtomicUsize,
    session_closes: AtomicUsize,
    entered: Notify,
    release: watch::Sender<bool>,
    resources: Mutex<HashMap<String, String>>,
    request_paths: Mutex<Vec<String>>,
    held_call: Mutex<Option<Message>>,
}
struct FakePortal {
    connection: Connection,
    observed: Arc<Observed>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}
impl FakePortal {
    async fn start(address: &str, behavior: Behavior) -> Self {
        let connection = connect(address).await;
        let mut messages = MessageStream::from(&connection);
        connection.request_name(SERVICE).await.unwrap();
        let observed = Arc::new(Observed {
            calls: AtomicUsize::new(0),
            request_closes: AtomicUsize::new(0),
            session_closes: AtomicUsize::new(0),
            entered: Notify::new(),
            release: watch::channel(false).0,
            resources: Mutex::new(HashMap::new()),
            request_paths: Mutex::new(Vec::new()),
            held_call: Mutex::new(None),
        });
        let state = observed.clone();
        let service = connection.clone();
        let (stop, mut stopped) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut children = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = stopped.changed() => break,
                    message = poll_fn(|cx| Pin::new(&mut messages).poll_next(cx)) => {
                        let Some(Ok(message)) = message else { break; };
                        if message.header().message_type() != zbus::message::Type::MethodCall { continue; }
                        let state = state.clone(); let service = service.clone();
                        children.spawn(async move { fake_call(service, state, behavior, message).await; });
                    }
                    joined = children.join_next(), if !children.is_empty() => {
                        if let Some(Err(error)) = joined {
                            panic!("fake portal handler failed: {error}");
                        }
                    }
                }
            }
            children.abort_all();
            while let Some(result) = children.join_next().await {
                if let Err(error) = result {
                    assert!(
                        !error.is_panic(),
                        "fake portal handler panicked during shutdown"
                    );
                }
            }
        });
        Self {
            connection,
            observed,
            stop,
            task,
        }
    }
    async fn close(self) {
        self.stop.send_replace(true);
        self.task.await.unwrap();
        self.connection.close().await.unwrap();
    }
}

async fn fake_call(
    connection: Connection,
    state: Arc<Observed>,
    behavior: Behavior,
    message: Message,
) {
    let header = message.header();
    let interface = header.interface().unwrap().as_str();
    let member = header.member().unwrap().as_str();
    let path = header.path().unwrap().as_str();
    if member == "Close" {
        if behavior.hold_close {
            state.entered.notify_one();
            let mut release = state.release.subscribe();
            release.wait_for(|ready| *ready).await.unwrap();
        }
        if behavior.no_reply_close {
            // Intentionally withhold the method reply and retain resources.
            // A client disconnect must not become a remote closure claim.
            return;
        }
        let known = if interface == REQUEST {
            state.request_closes.fetch_add(1, Ordering::Relaxed);
            state.resources.lock().unwrap().contains_key(path)
        } else if interface == SESSION {
            state.session_closes.fetch_add(1, Ordering::Relaxed);
            let mut resources = state.resources.lock().unwrap();
            let known = resources.values().any(|s| s == path);
            resources.retain(|_, s| s != path);
            known
        } else {
            false
        };
        if known {
            connection.reply(&header, &()).await.unwrap();
        } else {
            connection
                .reply_error(
                    &header,
                    "org.freedesktop.DBus.Error.UnknownObject",
                    &"not registered",
                )
                .await
                .unwrap();
        }
        // Deliberately NO Response after Close.
        return;
    }
    if interface == "org.freedesktop.DBus.Properties" && member == "Get" {
        let (_, property): (String, String) = message.body().deserialize().unwrap();
        let value = match property.as_str() {
            "version" => 6u32,
            "AvailableSourceTypes" => 3,
            "AvailableCursorModes" => 3,
            _ => 0,
        };
        connection
            .reply(&header, &Variant::from(value))
            .await
            .unwrap();
        return;
    }
    if interface != SCREENCAST {
        return;
    }
    state.calls.fetch_add(1, Ordering::Relaxed);
    let (session, options): (Option<OwnedObjectPath>, HashMap<String, OwnedVariant>) = match member
    {
        "CreateSession" => {
            let (options,): (HashMap<String, OwnedVariant>,) =
                message.body().deserialize().unwrap();
            (None, options)
        }
        "SelectSources" => {
            let (session, options) = message.body().deserialize().unwrap();
            (Some(session), options)
        }
        "Start" => {
            let (session, parent, options): (
                OwnedObjectPath,
                String,
                HashMap<String, OwnedVariant>,
            ) = message.body().deserialize().unwrap();
            assert_eq!(parent, "x11:123");
            (Some(session), options)
        }
        _ => return,
    };
    let token = options["handle_token"].downcast_ref::<&str>().unwrap();
    let sender = header.sender().unwrap().as_str();
    let request = owned_path(sender, "request", token).unwrap();
    let session = session.unwrap_or_else(|| {
        owned_path(
            sender,
            "session",
            options["session_handle_token"]
                .downcast_ref::<&str>()
                .unwrap(),
        )
        .unwrap()
    });
    state
        .request_paths
        .lock()
        .unwrap()
        .push(request.to_string());
    if behavior.hold == Some(member) {
        *state.held_call.lock().unwrap() = Some(message.clone());
        state.entered.notify_one();
        let mut release = state.release.subscribe();
        release.wait_for(|ready| *ready).await.unwrap();
    }
    // A failed CreateSession has no session to disclose or clean up. Later
    // stages can fail after the known session's request has been registered.
    if let Some((_, error)) = behavior
        .error
        .filter(|(stage, _)| *stage == member && member == "CreateSession")
    {
        connection
            .reply_error(&header, error, &"fixture failure")
            .await
            .unwrap();
        return;
    }
    state
        .resources
        .lock()
        .unwrap()
        .insert(request.to_string(), session.to_string());
    if let Some((_, error)) = behavior.error.filter(|(stage, _)| *stage == member) {
        connection
            .reply_error(&header, error, &"fixture failure")
            .await
            .unwrap();
        return;
    }
    let results = match member {
        "CreateSession" => HashMap::from([(
            "session_handle".into(),
            string_value(if behavior.malformed_session {
                "not an object path"
            } else {
                session.as_str()
            }),
        )]),
        "Start" => valid_stream(),
        _ => HashMap::new(),
    };
    if behavior.closed_on_start && member == "Start" {
        connection
            .emit_signal(
                Some(sender),
                session.clone(),
                SESSION,
                "Closed",
                &(Results::new(),),
            )
            .await
            .unwrap();
    }
    let reply_path = if behavior.mismatched_request {
        OwnedObjectPath::try_from("/unrelated/request").unwrap()
    } else {
        request.clone()
    };
    if behavior.response_first {
        connection
            .emit_signal(Some(sender), request, REQUEST, "Response", &(0u32, results))
            .await
            .unwrap();
        connection.reply(&header, &(reply_path,)).await.unwrap();
    } else {
        connection.reply(&header, &(reply_path,)).await.unwrap();
        connection
            .emit_signal(Some(sender), request, REQUEST, "Response", &(0u32, results))
            .await
            .unwrap();
    }
}

async fn ended(operation: &OwnedScreenCast) -> PortalError {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let PortalStatus::Ended(error) = operation.status() {
                break error;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("bounded terminal status")
}
async fn ready(operation: &OwnedScreenCast) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match operation.status() {
                PortalStatus::Ready(stream) => {
                    assert_eq!(stream.node, 42);
                    break;
                }
                PortalStatus::Ended(error) => panic!("unexpected {error:?}"),
                _ => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("bounded fake portal result")
}

async fn method_error_boundaries(address: &str) {
    for error in [
        "org.freedesktop.DBus.Error.NotSupported",
        "com.example.LanVoxFixture.Failed",
    ] {
        for stage in ["CreateSession", "SelectSources", "Start"] {
            tokio::time::timeout(Duration::from_secs(8), async {
                let fake = FakePortal::start(
                    address,
                    Behavior {
                        error: Some((stage, error)),
                        ..Default::default()
                    },
                )
                .await;
                let operation =
                    OwnedScreenCast::start(connect(address).await, "x11:123".into()).unwrap();
                loop {
                    match operation.status() {
                        PortalStatus::Pending => tokio::task::yield_now().await,
                        PortalStatus::Ready(_) => panic!("genuine method Error granted Ready"),
                        PortalStatus::Ended(error) => {
                            assert_eq!(error, PortalError::Unavailable);
                            break;
                        }
                    }
                }
                assert!(!operation.is_current());
                let outcome = operation.stop_and_wait().await;
                assert!(outcome.method_settled && outcome.client_disconnected);
                assert_eq!(outcome.session_closed, stage != "CreateSession");
                assert!(fake.observed.resources.lock().unwrap().is_empty());
                assert_eq!(
                    fake.observed.calls.load(Ordering::Relaxed),
                    match stage {
                        "CreateSession" => 1,
                        "SelectSources" => 2,
                        "Start" => 3,
                        _ => unreachable!(),
                    }
                );
                fake.close().await;
            })
            .await
            .expect("bounded genuine method Error and cleanup");
        }

        tokio::time::timeout(Duration::from_secs(8), async {
            let fake = FakePortal::start(
                address,
                Behavior {
                    hold: Some("Start"),
                    error: Some(("Start", error)),
                    ..Default::default()
                },
            )
            .await;
            let operation =
                OwnedScreenCast::start(connect(address).await, "x11:123".into()).unwrap();
            fake.observed.entered.notified().await;
            operation.cancel();
            let stopping = tokio::spawn(operation.stop_and_wait());
            // Observe the provider receiving the first Close attempt while
            // the original method is still held, before its object exists.
            while fake.observed.request_closes.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
            assert!(!stopping.is_finished());
            fake.observed.release.send_replace(true);
            let outcome = stopping.await.unwrap();
            assert!(
                outcome.method_settled
                    && outcome.request_closed
                    && outcome.session_closed
                    && outcome.client_disconnected
            );
            assert!(fake.observed.request_closes.load(Ordering::Relaxed) >= 2);
            assert_eq!(fake.observed.session_closes.load(Ordering::Relaxed), 1);
            assert!(fake.observed.resources.lock().unwrap().is_empty());
            fake.close().await;
        })
        .await
        .expect("bounded cancellation with a late genuine method Error");
    }

    for spoof_error in [true, false] {
        tokio::time::timeout(Duration::from_secs(8), async {
            let fake = FakePortal::start(
                address,
                Behavior {
                    hold: Some("CreateSession"),
                    ..Default::default()
                },
            )
            .await;
            let client = connect(address).await;
            let destination = client.unique_name().unwrap().to_string();
            let operation = OwnedScreenCast::start(client.clone(), "x11:123".into()).unwrap();
            fake.observed.entered.notified().await;
            let call = fake.observed.held_call.lock().unwrap().clone().unwrap();
            let serial = call.primary_header().serial_num();
            assert_eq!(call.header().sender().unwrap().as_str(), destination);
            assert_eq!(call.header().member().unwrap().as_str(), "CreateSession");
            let foreign = connect(address).await;
            let foreign_name = foreign.unique_name().unwrap().to_string();
            let mut ingress = MessageStream::from(&client);
            let expected_type = if spoof_error {
                foreign
                    .reply_error(
                        &call.header(),
                        "org.freedesktop.DBus.Error.NotSupported",
                        &"foreign fixture failure",
                    )
                    .await
                    .unwrap();
                zbus::message::Type::Error
            } else {
                // Wrong result type would fail the owner if this same-serial
                // foreign MethodReturn were accepted as the genuine reply.
                foreign.reply(&call.header(), &123u32).await.unwrap();
                zbus::message::Type::MethodReturn
            };
            loop {
                let delivered = poll_fn(|cx| Pin::new(&mut ingress).poll_next(cx))
                    .await
                    .expect("client ingress stream ended")
                    .unwrap();
                let header = delivered.header();
                if header.sender().map(|name| name.as_str()) != Some(foreign_name.as_str()) {
                    continue;
                }
                assert_eq!(header.message_type(), expected_type);
                assert_eq!(header.reply_serial(), Some(serial));
                assert_eq!(
                    header.destination().map(|name| name.as_str()),
                    Some(destination.as_str())
                );
                break;
            }
            // This is a real client-ingress barrier, not an owner-processing
            // acknowledgement. The eventual genuine Ready result below is the
            // integration assertion that the spoof did not complete the call.
            drop(ingress);
            assert!(operation.is_current());
            assert_eq!(operation.status(), PortalStatus::Pending);
            fake.observed.release.send_replace(true);
            ready(&operation).await;
            assert!(operation.is_current());
            let outcome = operation.stop_and_wait().await;
            assert!(
                outcome.method_settled
                    && outcome.request_closed
                    && outcome.session_closed
                    && outcome.client_disconnected
            );
            assert_eq!(fake.observed.calls.load(Ordering::Relaxed), 3);
            assert!(fake.observed.resources.lock().unwrap().is_empty());
            foreign.close().await.unwrap();
            fake.close().await;
        })
        .await
        .expect("bounded foreign same-serial reply followed by genuine success");
    }
}

#[tokio::test]
#[ignore = "requires scripts/test-linux-portal-request.sh owned private bus"]
async fn private_bus_owned_request_lifecycle() {
    let address = private_fixture();
    // The dedicated bus has no activation directories. No real desktop service.
    let absent = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
    assert_eq!(ended(&absent).await, PortalError::Unavailable);
    assert!(absent.stop_and_wait().await.client_disconnected);

    method_error_boundaries(&address).await;

    // Current-thread runtime: no owner task can run between start and cancel.
    let fake = FakePortal::start(&address, Behavior::default()).await;
    let operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
    operation.cancel();
    let outcome = operation.stop_and_wait().await;
    assert!(outcome.client_disconnected && outcome.method_settled);
    assert_eq!(fake.observed.calls.load(Ordering::Relaxed), 0);
    assert!(!outcome.session_closed && !outcome.request_closed);
    fake.close().await;

    for response_first in [true, false] {
        let fake = FakePortal::start(
            &address,
            Behavior {
                response_first,
                ..Default::default()
            },
        )
        .await;
        let operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
        ready(&operation).await;
        assert!(operation.is_current());
        let result = operation.stop_and_wait().await;
        assert!(
            result.session_closed
                && result.request_closed
                && result.method_settled
                && result.client_disconnected
        );
        assert_eq!(fake.observed.calls.load(Ordering::Relaxed), 3);
        assert!(fake.observed.resources.lock().unwrap().is_empty());
        fake.close().await;
    }
    for stage in ["CreateSession", "SelectSources", "Start"] {
        let fake = FakePortal::start(
            &address,
            Behavior {
                hold: Some(stage),
                ..Default::default()
            },
        )
        .await;
        let operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
        tokio::time::timeout(Duration::from_secs(3), fake.observed.entered.notified())
            .await
            .unwrap();
        operation.cancel();
        let stopping = tokio::spawn(operation.stop_and_wait());
        tokio::time::timeout(Duration::from_secs(3), async {
            while fake.observed.request_closes.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            !stopping.is_finished(),
            "early UnknownObject is not cleanup"
        );
        fake.observed.release.send_replace(true);
        let result = tokio::time::timeout(Duration::from_secs(3), stopping)
            .await
            .unwrap()
            .unwrap();
        assert!(result.session_closed && result.client_disconnected && result.method_settled);
        assert!(fake.observed.request_closes.load(Ordering::Relaxed) >= 2);
        assert!(fake.observed.resources.lock().unwrap().is_empty());
        fake.close().await;
    }

    // Drop requests cancellation synchronously. The actor retains the pending
    // method and cleans up its late-created objects without a surviving handle.
    let fake = FakePortal::start(
        &address,
        Behavior {
            hold: Some("CreateSession"),
            ..Default::default()
        },
    )
    .await;
    let mut operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), fake.observed.entered.notified())
        .await
        .unwrap();
    let joined_owner = operation.task.take().unwrap();
    let shared = operation.shared.clone();
    drop(operation);
    assert!(shared.lock().unwrap().revoked);
    assert!(!joined_owner.is_finished());
    fake.observed.release.send_replace(true);
    let outcome = tokio::time::timeout(Duration::from_secs(3), joined_owner)
        .await
        .unwrap()
        .unwrap();
    assert!(outcome.method_settled && outcome.session_closed && outcome.client_disconnected);
    assert!(fake.observed.resources.lock().unwrap().is_empty());
    fake.close().await;

    // Close acknowledgement is a method reply, never a Request.Response.
    let fake = FakePortal::start(
        &address,
        Behavior {
            hold_close: true,
            ..Default::default()
        },
    )
    .await;
    let operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
    ready(&operation).await;
    let stopping = tokio::spawn(operation.stop_and_wait());
    tokio::time::timeout(Duration::from_secs(3), fake.observed.entered.notified())
        .await
        .unwrap();
    assert!(!stopping.is_finished());
    fake.observed.release.send_replace(true);
    let outcome = tokio::time::timeout(Duration::from_secs(3), stopping)
        .await
        .unwrap()
        .unwrap();
    assert!(outcome.request_closed && outcome.session_closed && outcome.client_disconnected);
    fake.close().await;

    // A stuck provider does not hold local teardown forever and is not reported
    // as having closed either remote object. Client method timeout is 2 seconds.
    let fake = FakePortal::start(
        &address,
        Behavior {
            no_reply_close: true,
            ..Default::default()
        },
    )
    .await;
    let operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
    ready(&operation).await;
    let outcome = tokio::time::timeout(Duration::from_secs(7), operation.stop_and_wait())
        .await
        .unwrap();
    assert!(outcome.client_disconnected && outcome.method_settled);
    assert!(!outcome.request_closed && !outcome.session_closed);
    assert!(!fake.observed.resources.lock().unwrap().is_empty());
    fake.close().await;

    // A foreign connection cannot revoke or complete the pinned owner's lease.
    // A second, conflicting Response from the pinned owner must revoke Ready,
    // even after the first response results have been consumed.
    let fake = FakePortal::start(&address, Behavior::default()).await;
    let client = connect(&address).await;
    let destination = client.unique_name().unwrap().to_string();
    let operation = OwnedScreenCast::start(client, "x11:123".into()).unwrap();
    ready(&operation).await;
    let request = fake
        .observed
        .request_paths
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    let session = fake.observed.resources.lock().unwrap()[&request].clone();
    let foreign = connect(&address).await;
    foreign
        .emit_signal(
            Some(destination.as_str()),
            request.as_str(),
            REQUEST,
            "Response",
            &(2u32, Results::new()),
        )
        .await
        .unwrap();
    foreign
        .emit_signal(
            Some(destination.as_str()),
            session.as_str(),
            SESSION,
            "Closed",
            &(Results::new(),),
        )
        .await
        .unwrap();
    // Yield only provides scheduling opportunities, not a bus delivery barrier.
    // The production sender check and the subsequent genuine duplicate are the
    // stronger assertions; this observation cannot prove delivery ordering.
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert!(operation.is_current());
    assert!(matches!(operation.status(), PortalStatus::Ready(_)));
    fake.connection
        .emit_signal(
            Some(destination.as_str()),
            request.as_str(),
            REQUEST,
            "Response",
            &(2u32, Results::new()),
        )
        .await
        .unwrap();
    assert_eq!(ended(&operation).await, PortalError::Protocol);
    assert!(operation.stop_and_wait().await.client_disconnected);
    foreign.close().await.unwrap();
    fake.close().await;
    for behavior in [
        Behavior {
            mismatched_request: true,
            ..Default::default()
        },
        Behavior {
            malformed_session: true,
            ..Default::default()
        },
        Behavior {
            closed_on_start: true,
            ..Default::default()
        },
    ] {
        let fake = FakePortal::start(&address, behavior).await;
        let operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
        assert!(matches!(
            ended(&operation).await,
            PortalError::Protocol | PortalError::SessionClosed
        ));
        let outcome = operation.stop_and_wait().await;
        assert!(outcome.client_disconnected);
        assert!(fake
            .observed
            .request_paths
            .lock()
            .unwrap()
            .iter()
            .all(|p| p.starts_with(DESKTOP)));
        fake.close().await;
    }
    let fake = FakePortal::start(&address, Behavior::default()).await;
    let client = connect(&address).await;
    let operation = OwnedScreenCast::start(client.clone(), "x11:123".into()).unwrap();
    ready(&operation).await;
    client.close().await.unwrap();
    assert_eq!(ended(&operation).await, PortalError::Disconnected);
    let outcome = operation.stop_and_wait().await;
    assert!(outcome.client_disconnected);
    assert!(!outcome.request_closed && !outcome.session_closed);
    fake.close().await;

    let fake = FakePortal::start(&address, Behavior::default()).await;
    let operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
    ready(&operation).await;
    fake.connection.release_name(SERVICE).await.unwrap();
    assert_eq!(ended(&operation).await, PortalError::OwnerChanged);
    assert!(!operation.is_current());
    assert!(operation.stop_and_wait().await.client_disconnected);
    fake.close().await;

    // Keep the original unique owner connected while a different connection
    // replaces the well-known name. Cleanup must stay pinned to the original
    // owner, and retirement must not prevent a new operation on its successor.
    let fake_a = tokio::time::timeout(
        Duration::from_secs(3),
        FakePortal::start(&address, Behavior::default()),
    )
    .await
    .expect("bounded original portal startup");
    let client = tokio::time::timeout(Duration::from_secs(3), connect(&address))
        .await
        .expect("bounded original client connection");
    let operation_a = OwnedScreenCast::start(client, "x11:123".into()).unwrap();
    ready(&operation_a).await;
    let owner_a = fake_a.connection.unique_name().unwrap().to_string();
    // zbus 6's default name flags allow and request replacement, with no queue.
    let fake_b = tokio::time::timeout(
        Duration::from_secs(3),
        FakePortal::start(&address, Behavior::default()),
    )
    .await
    .expect("bounded replacement portal startup");
    let owner_b = fake_b.connection.unique_name().unwrap().to_string();
    assert_ne!(owner_a, owner_b);
    let reply = tokio::time::timeout(
        Duration::from_secs(3),
        fake_b.connection.call_method(
            Some(DBUS),
            DBUS_PATH,
            Some(DBUS),
            "GetNameOwner",
            &(SERVICE,),
        ),
    )
    .await
    .expect("bounded replacement owner lookup")
    .unwrap();
    assert_eq!(reply.header().sender().unwrap().as_str(), DBUS);
    assert_eq!(reply.body().deserialize::<String>().unwrap(), owner_b);
    assert!(!fake_a.connection.is_closed());
    assert_eq!(ended(&operation_a).await, PortalError::OwnerChanged);
    assert!(!operation_a.is_current());
    let outcome = tokio::time::timeout(Duration::from_secs(3), operation_a.stop_and_wait())
        .await
        .expect("bounded original owner cleanup");
    assert!(
        outcome.request_closed
            && outcome.session_closed
            && outcome.method_settled
            && outcome.client_disconnected
    );
    assert_eq!(fake_a.observed.calls.load(Ordering::Relaxed), 3);
    assert_eq!(fake_a.observed.request_closes.load(Ordering::Relaxed), 1);
    assert_eq!(fake_a.observed.session_closes.load(Ordering::Relaxed), 1);
    assert!(fake_a.observed.resources.lock().unwrap().is_empty());
    assert_eq!(fake_b.observed.calls.load(Ordering::Relaxed), 0);
    assert_eq!(fake_b.observed.request_closes.load(Ordering::Relaxed), 0);
    assert_eq!(fake_b.observed.session_closes.load(Ordering::Relaxed), 0);
    assert!(fake_b.observed.resources.lock().unwrap().is_empty());

    let client = tokio::time::timeout(Duration::from_secs(3), connect(&address))
        .await
        .expect("bounded successor client connection");
    let operation_b = OwnedScreenCast::start(client, "x11:123".into()).unwrap();
    ready(&operation_b).await;
    assert!(operation_b.is_current());
    tokio::time::timeout(Duration::from_secs(3), fake_a.close())
        .await
        .expect("bounded original fake shutdown");
    let reply = tokio::time::timeout(
        Duration::from_secs(3),
        fake_b.connection.call_method(
            Some(DBUS),
            DBUS_PATH,
            Some(DBUS),
            "GetNameOwner",
            &(SERVICE,),
        ),
    )
    .await
    .expect("bounded successor owner lookup")
    .unwrap();
    assert_eq!(reply.header().sender().unwrap().as_str(), DBUS);
    assert_eq!(reply.body().deserialize::<String>().unwrap(), owner_b);
    assert!(operation_b.is_current());
    let outcome = tokio::time::timeout(Duration::from_secs(3), operation_b.stop_and_wait())
        .await
        .expect("bounded successor owner cleanup");
    assert!(
        outcome.request_closed
            && outcome.session_closed
            && outcome.method_settled
            && outcome.client_disconnected
    );
    assert_eq!(fake_b.observed.calls.load(Ordering::Relaxed), 3);
    assert_eq!(fake_b.observed.request_closes.load(Ordering::Relaxed), 1);
    assert_eq!(fake_b.observed.session_closes.load(Ordering::Relaxed), 1);
    assert!(fake_b.observed.resources.lock().unwrap().is_empty());
    tokio::time::timeout(Duration::from_secs(3), fake_b.close())
        .await
        .expect("bounded successor fake shutdown");
}
