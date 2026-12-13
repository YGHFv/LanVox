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
    assert!(
        CleanupOutcome::default().evidence.is_none(),
        "unknown/default is not no resources"
    );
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
    /// Added cases only; default old fixture behavior remains unchanged.
    deny: Option<(&'static str, u32)>,
    deny_discloses_session: bool,
    remote_reply: RemoteReply,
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
            deny: None,
            deny_discloses_session: false,
            remote_reply: RemoteReply::Fd,
        }
    }
}
struct Observed {
    expected_parent: String,
    actual_parent: Mutex<Option<String>>,
    calls: AtomicUsize,
    request_closes: AtomicUsize,
    session_closes: AtomicUsize,
    entered: Notify,
    release: watch::Sender<bool>,
    resources: Mutex<HashMap<String, String>>,
    request_paths: Mutex<Vec<String>>,
    held_call: Mutex<Option<Message>>,
    remote_peers: Mutex<Vec<std::os::unix::net::UnixStream>>,
    remote_sent: Notify,
    opens: AtomicUsize,
    #[cfg(feature = "native-stream-fixture")]
    native_source: Option<NativeSourceReply>,
}
// This belongs only to the NEW fixture constructor. The test has already
// connected this exact endpoint to its checked SourceReady listener. Move it
// once through the ordinary D-Bus h reply; no clone/model/extra native connect.
#[cfg(feature = "native-stream-fixture")]
struct NativeSourceReply {
    node: u32,
    endpoint: Mutex<Option<std::os::fd::OwnedFd>>,
}
struct FakePortal {
    connection: Connection,
    observed: Arc<Observed>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}
impl FakePortal {
    async fn start(address: &str, behavior: Behavior) -> Self {
        Self::start_with_parent(address, behavior, "x11:123".to_owned()).await
    }

    async fn start_with_parent(address: &str, behavior: Behavior, expected_parent: String) -> Self {
        Self::start_configured(
            address,
            behavior,
            expected_parent,
            #[cfg(feature = "native-stream-fixture")]
            None,
        )
        .await
    }

    #[cfg(feature = "native-stream-fixture")]
    async fn start_with_native_source(
        address: &str,
        expected_parent: String,
        node: u32,
        endpoint: std::os::fd::OwnedFd,
    ) -> Self {
        assert!(node != 0 && node != u32::MAX);
        Self::start_configured(
            address,
            Behavior {
                hold_close: true,
                ..Default::default()
            },
            expected_parent,
            Some(NativeSourceReply {
                node,
                endpoint: Mutex::new(Some(endpoint)),
            }),
        )
        .await
    }

    async fn start_configured(
        address: &str,
        behavior: Behavior,
        expected_parent: String,
        #[cfg(feature = "native-stream-fixture")] native_source: Option<NativeSourceReply>,
    ) -> Self {
        let connection = connect(address).await;
        let mut messages = MessageStream::from(&connection);
        connection.request_name(SERVICE).await.unwrap();
        let observed = Arc::new(Observed {
            expected_parent,
            actual_parent: Mutex::new(None),
            calls: AtomicUsize::new(0),
            request_closes: AtomicUsize::new(0),
            session_closes: AtomicUsize::new(0),
            entered: Notify::new(),
            release: watch::channel(false).0,
            resources: Mutex::new(HashMap::new()),
            request_paths: Mutex::new(Vec::new()),
            held_call: Mutex::new(None),
            remote_peers: Mutex::new(Vec::new()),
            remote_sent: Notify::new(),
            opens: AtomicUsize::new(0),
            #[cfg(feature = "native-stream-fixture")]
            native_source,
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
    if member == "OpenPipeWireRemote" {
        fake_open_remote(connection, state, behavior, message).await;
        return;
    }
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
            assert_eq!(parent, state.expected_parent);
            *state.actual_parent.lock().unwrap() = Some(parent);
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
    if let Some((_, code)) = behavior.deny.filter(|(stage, _)| *stage == member) {
        assert!(matches!(code, 1 | 2));
        // A real terminal Request.Response, not a method Error or a foreign signal.
        // This added branch models Request auto-unexport; successful earlier
        // Create's Session persists and must be closed in Select/Start cases.
        let results = if behavior.deny_discloses_session {
            state
                .resources
                .lock()
                .unwrap()
                .insert(request.to_string(), session.to_string());
            HashMap::from([("session_handle".into(), string_value(session.as_str()))])
        } else {
            Results::new()
        };
        if behavior.response_first {
            connection
                .emit_signal(
                    Some(sender),
                    request.clone(),
                    REQUEST,
                    "Response",
                    &(code, results),
                )
                .await
                .unwrap();
            connection
                .reply(&header, &(request.clone(),))
                .await
                .unwrap();
        } else {
            connection
                .reply(&header, &(request.clone(),))
                .await
                .unwrap();
            connection
                .emit_signal(
                    Some(sender),
                    request.clone(),
                    REQUEST,
                    "Response",
                    &(code, results),
                )
                .await
                .unwrap();
        }
        // Remove the terminal Request; retain any Session-grant bookkeeping.
        state.resources.lock().unwrap().remove(request.as_str());
        return;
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
        "Start" => {
            #[cfg(feature = "native-stream-fixture")]
            if let Some(source) = &state.native_source {
                return_native_stream(source.node)
            } else {
                valid_stream()
            }
            #[cfg(not(feature = "native-stream-fixture"))]
            valid_stream()
        }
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

#[cfg(feature = "native-stream-fixture")]
fn return_native_stream(node: u32) -> Results {
    stream_map(vec![
        Variant::from(node),
        Variant::from(HashMap::<String, OwnedVariant>::new()),
    ])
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

async fn genuine_terminal_response_evidence(address: &str) {
    for response_first in [false, true] {
        for (stage, index) in [("CreateSession", 0), ("SelectSources", 1), ("Start", 2)] {
            for code in [1u32, 2] {
                let fake = FakePortal::start(
                    address,
                    Behavior {
                        response_first,
                        deny: Some((stage, code)),
                        ..Default::default()
                    },
                )
                .await;
                let operation =
                    OwnedScreenCast::start(connect(address).await, "x11:123".into()).unwrap();
                assert_eq!(
                    ended(&operation).await,
                    if code == 1 {
                        PortalError::Cancelled
                    } else {
                        PortalError::Unavailable
                    }
                );
                let proof = operation.cleanup_proof();
                let outcome = operation.stop_and_wait().await;
                assert!(
                    proof.confirms(&outcome),
                    "genuine terminal stage={stage} code={code}"
                );
                let evidence = outcome.evidence.expect("original Owner cleanup evidence");
                assert_eq!(
                    evidence.requests[index].response,
                    if code == 1 {
                        ResponseEvidence::Cancelled
                    } else {
                        ResponseEvidence::EndedOtherwise
                    }
                );
                assert_eq!(evidence.methods[index], MethodEvidence::ValidatedReturn);
                assert!(evidence.requests[index].dispatched);
                assert_eq!(
                    evidence.requests[index].close.last.status,
                    CloseStatus::Unconfirmed
                );
                assert!(
                    !outcome.request_closed,
                    "Request auto-unexport is not a Close ack"
                );
                assert!(!evidence.protocol_conflict);
                if index == 0 {
                    assert_eq!(
                        evidence.session,
                        if code == 1 {
                            SessionEvidence::ProtocolNoGrantCancelled
                        } else {
                            SessionEvidence::ProtocolNoGrantEndedOtherwise
                        }
                    );
                    assert!(!outcome.session_closed);
                    assert_eq!(evidence.session_close.last.status, CloseStatus::Unconfirmed);
                    assert!(evidence.requests[1..]
                        .iter()
                        .all(|request| !request.dispatched));
                } else {
                    assert_eq!(evidence.session, SessionEvidence::Granted);
                    assert!(outcome.session_closed);
                    assert_eq!(
                        evidence.session_close.last.status,
                        CloseStatus::Acknowledged
                    );
                }
                assert!(outcome.method_settled && outcome.client_disconnected);
                assert!(fake.observed.resources.lock().unwrap().is_empty());
                fake.close().await;
            }
        }
    }
    // Non-success plus any disclosed session_handle must not claim no grant.
    let fake = FakePortal::start(
        address,
        Behavior {
            deny: Some(("CreateSession", 1)),
            deny_discloses_session: true,
            ..Default::default()
        },
    )
    .await;
    let operation = OwnedScreenCast::start(connect(address).await, "x11:123".into()).unwrap();
    assert_eq!(ended(&operation).await, PortalError::Cancelled);
    let proof = operation.cleanup_proof();
    let outcome = operation.stop_and_wait().await;
    assert!(!proof.confirms(&outcome));
    let evidence = outcome.evidence.unwrap();
    assert_eq!(evidence.session, SessionEvidence::MayExist);
    assert!(evidence.protocol_conflict);
    fake.close().await;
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
                let proof = operation.cleanup_proof();
                let outcome = operation.stop_and_wait().await;
                assert!(
                    !proof.confirms(&outcome),
                    "genuine method Error is not settlement"
                );
                assert!(outcome.method_settled && outcome.client_disconnected);
                assert_eq!(outcome.session_closed, stage != "CreateSession");
                let evidence = outcome.evidence.unwrap();
                assert_eq!(
                    evidence.session,
                    if stage == "CreateSession" {
                        SessionEvidence::MayExist
                    } else {
                        SessionEvidence::Granted
                    }
                );
                let index = match stage {
                    "CreateSession" => 0,
                    "SelectSources" => 1,
                    "Start" => 2,
                    _ => unreachable!(),
                };
                assert_eq!(evidence.methods[index], MethodEvidence::JoinedFailure);
                assert_eq!(
                    evidence.requests[index].response,
                    ResponseEvidence::NoneValidated
                );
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
            let proof = operation.cleanup_proof();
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
                !proof.confirms(&outcome),
                "late method Error cannot borrow Close acknowledgement"
            );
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
    genuine_terminal_response_evidence(&address).await;

    // Current-thread runtime: no owner task can run between start and cancel.
    let fake = FakePortal::start(&address, Behavior::default()).await;
    let operation = OwnedScreenCast::start(connect(&address).await, "x11:123".into()).unwrap();
    operation.cancel();
    let proof = operation.cleanup_proof();
    let outcome = operation.stop_and_wait().await;
    assert!(proof.confirms(&outcome), "actual pre-dispatch cancellation");
    assert!(outcome.client_disconnected && outcome.method_settled);
    assert_eq!(fake.observed.calls.load(Ordering::Relaxed), 0);
    assert!(!outcome.session_closed && !outcome.request_closed);
    let evidence = outcome.evidence.unwrap();
    assert_eq!(evidence.session, SessionEvidence::CreateNotDispatched);
    assert!(evidence.requests.iter().all(|request| !request.dispatched));
    assert_eq!(evidence.methods, [MethodEvidence::NotDispatched; 4]);
    assert_eq!(evidence.session_close.attempts, 0);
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
        let proof = operation.cleanup_proof();
        let result = operation.stop_and_wait().await;
        assert!(proof.confirms(&result));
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
        let proof = operation.cleanup_proof();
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
        assert!(
            proof.confirms(&result),
            "late return requires the later actual Close"
        );
        assert!(fake.observed.request_closes.load(Ordering::Relaxed) >= 2);
        let evidence = result.evidence.unwrap();
        let index = match stage {
            "CreateSession" => 0,
            "SelectSources" => 1,
            "Start" => 2,
            _ => unreachable!(),
        };
        let close = evidence.requests[index].close;
        assert_eq!(close.attempts, 2);
        assert_eq!(close.first.status, CloseStatus::Unconfirmed);
        assert!(!close.first.after_local_join);
        assert_eq!(close.last.status, CloseStatus::Acknowledged);
        assert!(close.last.after_local_join);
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
    let proof = operation.cleanup_proof();
    let outcome = tokio::time::timeout(Duration::from_secs(7), operation.stop_and_wait())
        .await
        .unwrap();
    assert!(
        !proof.confirms(&outcome),
        "Close timeout is not a remote acknowledgement"
    );
    assert!(outcome.client_disconnected && outcome.method_settled);
    assert!(!outcome.request_closed && !outcome.session_closed);
    let evidence = outcome.evidence.unwrap();
    assert_eq!(evidence.session, SessionEvidence::Granted);
    assert_eq!(evidence.session_close.last.status, CloseStatus::Unconfirmed);
    assert_eq!(
        evidence.requests[2].close.last.status,
        CloseStatus::Unconfirmed
    );
    assert!(!fake.observed.resources.lock().unwrap().is_empty());
    fake.close().await;

    for historical in [false, true] {
        // A foreign connection cannot revoke or complete the pinned owner's lease.
        // A second, conflicting Response from the pinned owner must revoke Ready,
        // even after the first response results have been consumed.
        let fake = FakePortal::start(&address, Behavior::default()).await;
        let client = connect(&address).await;
        let destination = client.unique_name().unwrap().to_string();
        let operation = OwnedScreenCast::start(client, "x11:123".into()).unwrap();
        ready(&operation).await;
        let request = {
            let paths = fake.observed.request_paths.lock().unwrap();
            paths[if historical { 0 } else { paths.len() - 1 }].clone()
        };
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
        let proof = operation.cleanup_proof();
        let cleanup = operation.stop_and_wait().await;
        assert!(cleanup.client_disconnected);
        assert!(
            !proof.confirms(&cleanup),
            "original duplicate Response conflicts with proof"
        );
        foreign.close().await.unwrap();
        fake.close().await;
    }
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

// C4-only fixture behavior. Descriptor-mode C2 never enters this branch.
#[derive(Clone, Copy)]
enum RemoteReply {
    Fd,
    Integer,
    Variant,
    Structure,
    Pair,
    Empty,
    NoReply,
}

fn build_remote_reply(
    call: &Message,
    sender: &str,
    shape: RemoteReply,
) -> (Message, Vec<std::os::unix::net::UnixStream>) {
    use std::os::unix::net::UnixStream;
    let builder = Message::method_return(&call.header()).sender(sender);
    match shape {
        RemoteReply::Integer => (builder.build(&123u32).unwrap(), vec![]),
        RemoteReply::Empty => (builder.build(&()).unwrap(), vec![]),
        RemoteReply::NoReply => panic!("no-reply has no message"),
        _ => {
            let (endpoint, peer) = UnixStream::pair().unwrap();
            let (message, peers) = match shape {
                RemoteReply::Fd => (
                    builder.build(&zbus::Fd::from(&endpoint)).unwrap(),
                    vec![peer],
                ),
                RemoteReply::Variant => (
                    builder
                        .build(&Variant::from(zbus::Fd::from(&endpoint)))
                        .unwrap(),
                    vec![peer],
                ),
                // The outer tuple is the method argument list. A single tuple
                // (Fd,) by itself serializes as h, not a structure argument.
                RemoteReply::Structure => (
                    builder.build(&((zbus::Fd::from(&endpoint),),)).unwrap(),
                    vec![peer],
                ),
                RemoteReply::Pair => {
                    let (second, second_peer) = UnixStream::pair().unwrap();
                    (
                        builder
                            .build(&(zbus::Fd::from(&endpoint), zbus::Fd::from(&second)))
                            .unwrap(),
                        vec![peer, second_peer],
                    )
                }
                _ => unreachable!(),
            };
            // The builder owns its serialized descriptor references; endpoint
            // and second are closed here. Only message and peers leave scope.
            (message, peers)
        }
    }
}

async fn fake_open_remote(
    connection: Connection,
    state: Arc<Observed>,
    behavior: Behavior,
    message: Message,
) {
    let header = message.header();
    assert_eq!(header.path().unwrap().as_str(), DESKTOP);
    assert_eq!(
        header.destination().unwrap().as_str(),
        connection.unique_name().unwrap().as_str()
    );
    let (session, options): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
        message.body().deserialize().unwrap();
    assert!(options.is_empty());
    let expected = {
        let resources = state.resources.lock().unwrap();
        assert_eq!(resources.len(), 3);
        let expected = resources.values().next().unwrap().clone();
        assert!(resources.values().all(|value| value == &expected));
        expected
    };
    assert_eq!(session.as_str(), expected);
    assert_eq!(state.request_paths.lock().unwrap().len(), 3);
    state.opens.fetch_add(1, Ordering::Relaxed);
    if behavior.hold == Some("OpenPipeWireRemote") {
        *state.held_call.lock().unwrap() = Some(message.clone());
        state.entered.notify_one();
        let mut release = state.release.subscribe();
        release.wait_for(|released| *released).await.unwrap();
    }
    if let Some((_, error)) = behavior
        .error
        .filter(|(method, _)| *method == "OpenPipeWireRemote")
    {
        connection
            .reply_error(&header, error, &"fixture remote failure")
            .await
            .unwrap();
    } else if !matches!(behavior.remote_reply, RemoteReply::NoReply) {
        #[cfg(feature = "native-stream-fixture")]
        let (reply, peers) = if let Some(source) = &state.native_source {
            let endpoint = source
                .endpoint
                .lock()
                .unwrap()
                .take()
                .expect("native remote consumed once");
            // Guard ended above. Message owns its serialized reference; no
            // descriptor alias remains in Observed or crosses the send await.
            let reply = Message::method_return(&header)
                .sender(connection.unique_name().unwrap().as_str())
                .build(&zbus::Fd::from(&endpoint))
                .unwrap();
            drop(endpoint);
            (reply, Vec::new())
        } else {
            build_remote_reply(
                &message,
                connection.unique_name().unwrap().as_str(),
                behavior.remote_reply,
            )
        };
        #[cfg(not(feature = "native-stream-fixture"))]
        let (reply, peers) = build_remote_reply(
            &message,
            connection.unique_name().unwrap().as_str(),
            behavior.remote_reply,
        );
        state.remote_peers.lock().unwrap().extend(peers);
        connection.send(&reply).await.unwrap();
        drop(reply);
    }
    // No Response, request token or fourth request object exists for Open.
    state.remote_sent.notify_one();
}

fn take_remote_peers(fake: &FakePortal) -> Vec<tokio::net::UnixStream> {
    std::mem::take(&mut *fake.observed.remote_peers.lock().unwrap())
        .into_iter()
        .map(|peer| {
            peer.set_nonblocking(true).unwrap();
            tokio::net::UnixStream::from_std(peer).unwrap()
        })
        .collect()
}

async fn remote_eof(mut peer: tokio::net::UnixStream) {
    use tokio::io::AsyncReadExt;
    let mut byte = [0u8; 1];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), peer.read(&mut byte))
            .await
            .expect("all remote descriptor references close")
            .unwrap(),
        0
    );
}

async fn remote_peers_eof(fake: &FakePortal) {
    for peer in take_remote_peers(fake) {
        remote_eof(peer).await;
    }
}

fn remote_cleanup_complete(outcome: CleanupOutcome, fake: &FakePortal) {
    // Reused by actual Session and child cleanup assertions: typed evidence must
    // survive the existing nested Joined receipt, not a reconstructed wrapper.
    let evidence = outcome.evidence.expect("original nested Owner evidence");
    assert_ne!(evidence.operation, 0);
    let token = format!("lvx_{}_", evidence.operation);
    assert!(fake
        .observed
        .request_paths
        .lock()
        .unwrap()
        .iter()
        .all(|path| path.contains(&token)));
    assert!(
        outcome.method_settled
            && outcome.request_closed
            && outcome.session_closed
            && outcome.client_disconnected
    );
    assert!(fake.observed.resources.lock().unwrap().is_empty());
    assert_eq!(fake.observed.session_closes.load(Ordering::Relaxed), 1);
    assert_eq!(fake.observed.request_paths.lock().unwrap().len(), 3);
}

async fn remote_closed(fake: &FakePortal, lease: &OwnedScreenCast) {
    let call = fake.observed.held_call.lock().unwrap().clone().unwrap();
    let (session, _): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
        call.body().deserialize().unwrap();
    let destination = call.header().sender().unwrap().to_string();
    fake.connection
        .emit_signal(
            Some(destination.as_str()),
            session,
            SESSION,
            "Closed",
            &(Results::new(),),
        )
        .await
        .unwrap();
    assert_eq!(ended(lease).await, PortalError::SessionClosed);
}

// Edit only the UNIX_FDS u32 in a known locally built method return. Walk the
// header's declared fields, never search arbitrary body/string bytes for a tag.
fn remote_reply_with_fd_count(source: &Message, count: u32) -> Vec<u8> {
    assert_eq!(
        source.header().message_type(),
        zbus::message::Type::MethodReturn
    );
    assert_eq!(source.header().unix_fds(), Some(1));
    assert_eq!(source.body().signature(), &zbus::Signature::Fd);
    assert_eq!(source.body().len(), 4);
    let mut bytes = source.data().bytes().to_vec();
    assert!(bytes.len() <= 4096, "bounded locally built test reply");
    let little = match bytes[0] {
        b'l' => true,
        b'B' => false,
        _ => panic!("known reply byte order"),
    };
    let read_u32 = |offset: usize| {
        let field: [u8; 4] = bytes[offset..offset + 4].try_into().unwrap();
        if little {
            u32::from_le_bytes(field)
        } else {
            u32::from_be_bytes(field)
        }
    };
    let end = 16 + read_u32(12) as usize;
    assert!(end <= bytes.len() - 4);
    let mut position = 16;
    let mut count_position = None;
    while position < end {
        position = (position + 7) & !7;
        assert!(position + 4 <= end);
        assert_eq!(bytes[position + 1], 1);
        assert_eq!(bytes[position + 3], 0);
        let code = bytes[position];
        let kind = bytes[position + 2];
        position += 4;
        match (code, kind) {
            (5 | 9, b'u') => {
                assert!(position + 4 <= end);
                if code == 9 {
                    assert!(count_position.replace(position).is_none());
                    assert_eq!(read_u32(position), 1);
                }
                position += 4;
            }
            (6 | 7, b's') => {
                assert!(position + 4 <= end);
                let length = read_u32(position) as usize;
                position += 4 + length + 1;
                assert!(position <= end);
                assert_eq!(bytes[position - 1], 0);
            }
            (8, b'g') => {
                assert!(position + 3 <= end);
                assert_eq!(&bytes[position..position + 3], &[1, b'h', 0]);
                position += 3;
            }
            _ => panic!("unexpected field in known remote reply"),
        }
    }
    assert_eq!(position, end);
    let position = count_position.expect("known UNIX_FDS field");
    bytes[position..position + 4].copy_from_slice(&if little {
        count.to_le_bytes()
    } else {
        count.to_be_bytes()
    });
    bytes
}

#[tokio::test]
async fn remote_fd_wire_shape_index_and_message_ownership() {
    use std::os::fd::AsFd;
    let call = Message::method_call(DESKTOP, "OpenPipeWireRemote")
        .sender(":1.42")
        .destination(":1.43")
        .interface(SCREENCAST)
        .build(&())
        .unwrap();
    let (reply, mut peers) = build_remote_reply(&call, ":1.43", RemoteReply::Fd);
    assert_eq!(reply.body().signature(), &zbus::Signature::Fd);
    let retained = reply.clone();
    let fd = remote_fd(reply).unwrap();
    drop(fd);
    let mut peer = peers.pop().unwrap();
    peer.set_nonblocking(true).unwrap();
    // This deliberately retained Message owns the original received reference,
    // separately from the duplicate obtained by OwnedFd deserialization.
    let mut byte = [0u8; 1];
    assert_eq!(
        std::io::Read::read(&mut peer, &mut byte)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(retained);
    remote_eof(tokio::net::UnixStream::from_std(peer).unwrap()).await;

    for shape in [
        RemoteReply::Integer,
        RemoteReply::Variant,
        RemoteReply::Structure,
        RemoteReply::Pair,
        RemoteReply::Empty,
    ] {
        let (reply, peers) = build_remote_reply(&call, ":1.43", shape);
        assert!(matches!(remote_fd(reply), Err(PortalError::Protocol)));
        for peer in peers {
            peer.set_nonblocking(true).unwrap();
            remote_eof(tokio::net::UnixStream::from_std(peer).unwrap()).await;
        }
    }
    // Keep exact h and four body bytes so rejection cannot be credited to a
    // different signature/length. from_parts must admit the header before the
    // adapter enforces its one-descriptor policy; no packet is sent to a bus.
    for count in [0, 2] {
        let (source, mut peers) = build_remote_reply(&call, ":1.43", RemoteReply::Fd);
        let bytes = remote_reply_with_fd_count(&source, count);
        let mut fds: Vec<std::os::fd::OwnedFd> = if count == 0 {
            vec![]
        } else {
            source
                .data()
                .fds()
                .iter()
                .map(|fd| fd.as_fd().try_clone_to_owned().unwrap())
                .collect()
        };
        if count == 2 {
            let (endpoint, peer) = std::os::unix::net::UnixStream::pair().unwrap();
            let endpoint = std::os::fd::OwnedFd::from(endpoint);
            fds.push(endpoint);
            peers.push(peer);
        }
        drop(source);
        let reply = Message::from_parts(bytes, &mut fds).unwrap();
        assert!(fds.is_empty());
        assert_eq!(reply.header().unix_fds(), Some(count));
        assert_eq!(reply.data().fds().len(), count as usize);
        assert_eq!(reply.body().signature(), &zbus::Signature::Fd);
        assert_eq!(reply.body().len(), 4);
        if count == 2 {
            // Index zero is valid; the extra descriptor alone violates policy.
            reply.body().validate().unwrap();
        }
        assert!(matches!(remote_fd(reply), Err(PortalError::Protocol)));
        for peer in peers {
            peer.set_nonblocking(true).unwrap();
            remote_eof(tokio::net::UnixStream::from_std(peer).unwrap()).await;
        }
    }
    for trailing in [false, true] {
        let (source, peers) = build_remote_reply(&call, ":1.43", RemoteReply::Fd);
        let mut bytes = source.data().bytes().to_vec();
        let mut fds: Vec<std::os::fd::OwnedFd> = source
            .data()
            .fds()
            .iter()
            .map(|fd| fd.as_fd().try_clone_to_owned().unwrap())
            .collect();
        let endian = bytes[0];
        if trailing {
            bytes.extend_from_slice(&[0; 4]);
            bytes[4..8].copy_from_slice(&if endian == b'l' {
                8u32.to_le_bytes()
            } else {
                8u32.to_be_bytes()
            });
        } else {
            let body = bytes.len() - 4;
            bytes[body..].copy_from_slice(&if endian == b'l' {
                1u32.to_le_bytes()
            } else {
                1u32.to_be_bytes()
            });
        }
        drop(source);
        // Safe from_parts validates the header, while the adapter checks body
        // size and validates h's ancillary index. No unsafe raw-body builder.
        let malformed = Message::from_parts(bytes, &mut fds).unwrap();
        assert!(fds.is_empty());
        assert!(matches!(remote_fd(malformed), Err(PortalError::Protocol)));
        for peer in peers {
            peer.set_nonblocking(true).unwrap();
            remote_eof(tokio::net::UnixStream::from_std(peer).unwrap()).await;
        }
    }
    let (source, peers) = build_remote_reply(&call, ":1.43", RemoteReply::Fd);
    let mut missing: Vec<std::os::fd::OwnedFd> = vec![];
    assert!(Message::from_parts(source.data().bytes().to_vec(), &mut missing).is_err());
    // Dependency rejection, not an adapter-delivered malformed message.
    drop(source);
    for peer in peers {
        peer.set_nonblocking(true).unwrap();
        remote_eof(tokio::net::UnixStream::from_std(peer).unwrap()).await;
    }
}

async fn remote_success_and_unclaimed(address: &str) {
    use std::task::{Context, Poll, Waker};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for action in 0..4 {
        let fake = FakePortal::start(
            address,
            Behavior {
                hold: Some("OpenPipeWireRemote"),
                ..Default::default()
            },
        )
        .await;
        let mut operation =
            OwnedScreenCast::start_remote(connect(address).await, "x11:123".into()).unwrap();
        let mut observer = operation.observe();
        fake.observed.entered.notified().await;
        assert_eq!(operation.status(), PortalStatus::Pending);
        assert_eq!(fake.observed.calls.load(Ordering::Relaxed), 4);
        let mut ready_change = Box::pin(observer.changed());
        assert!(matches!(
            ready_change
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        fake.observed.release.send_replace(true);
        fake.observed.remote_sent.notified().await;
        let ready_status = tokio::time::timeout(Duration::from_secs(3), ready_change)
            .await
            .expect("remote Ready notification");
        assert!(matches!(ready_status, PortalStatus::Ready(_)));
        assert!(matches!(observer.status(), PortalStatus::Ready(_)));
        assert!(observer.is_current());
        assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
        // Ready's version has been consumed. A second registered wait must
        // remain Pending until an actual terminal publication notifies it.
        let mut ended_change = Box::pin(observer.changed());
        assert!(matches!(
            ended_change
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        let mut ended_change = Some(ended_change);
        if action == 0 {
            let mut remote = operation
                .try_into_remote()
                .unwrap_or_else(|_| panic!("owned remote handoff"));
            let transferred_observer = remote.observe();
            assert!(transferred_observer.is_current());
            assert_eq!(remote.stream().node, 42);
            assert!(remote.is_current());
            assert!(matches!(remote.status(), PortalStatus::Ready(_)));
            let fd = remote.fd.take().unwrap();
            let socket = std::os::unix::net::UnixStream::from(fd);
            socket.set_nonblocking(true).unwrap();
            let mut socket = tokio::net::UnixStream::from_std(socket).unwrap();
            let mut peers = take_remote_peers(&fake);
            assert_eq!(peers.len(), 1);
            let mut peer = peers.pop().unwrap();
            socket.write_all(b"A").await.unwrap();
            let mut byte = [0; 1];
            peer.read_exact(&mut byte).await.unwrap();
            assert_eq!(&byte, b"A");
            peer.write_all(b"B").await.unwrap();
            socket.read_exact(&mut byte).await.unwrap();
            assert_eq!(&byte, b"B");
            drop(socket);
            let proof = remote.cleanup_proof();
            let cleanup = remote.stop_and_wait().await;
            assert!(
                proof.confirms(&cleanup),
                "original remote FD wrapper keeps the same Owner proof"
            );
            remote_cleanup_complete(cleanup, &fake);
            remote_eof(peer).await;
            assert!(!transferred_observer.is_current());
        } else if action == 1 {
            let joined_owner = operation.task.take().unwrap();
            operation.cancel();
            assert!(matches!(
                operation.try_into_remote(),
                Err(PortalError::Cancelled)
            ));
            remote_cleanup_complete(joined_owner.await.unwrap(), &fake);
            remote_peers_eof(&fake).await;
        } else if action == 2 {
            remote_closed(&fake, &operation).await;
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), ended_change.take().unwrap())
                    .await
                    .expect("Closed must notify before explicit cancellation"),
                PortalStatus::Ended(PortalError::SessionClosed)
            );
            operation.cancel();
            assert_eq!(
                operation.status(),
                PortalStatus::Ended(PortalError::SessionClosed)
            );
            remote_cleanup_complete(operation.stop_and_wait().await, &fake);
            remote_peers_eof(&fake).await;
        } else {
            let replacement = FakePortal::start(address, Behavior::default()).await;
            assert_eq!(ended(&operation).await, PortalError::OwnerChanged);
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), ended_change.take().unwrap())
                    .await
                    .expect("owner replacement must notify before explicit cancellation"),
                PortalStatus::Ended(PortalError::OwnerChanged)
            );
            remote_cleanup_complete(operation.stop_and_wait().await, &fake);
            remote_peers_eof(&fake).await;
            assert_eq!(replacement.observed.calls.load(Ordering::Relaxed), 0);
            assert_eq!(
                replacement.observed.request_closes.load(Ordering::Relaxed),
                0
            );
            assert_eq!(
                replacement.observed.session_closes.load(Ordering::Relaxed),
                0
            );
            replacement.close().await;
        }
        // This pre-transfer observer stays alive across socket EOF and joined
        // cleanup: retaining observation must not retain an unclaimed FD.
        if let Some(change) = ended_change.take() {
            let final_status = tokio::time::timeout(Duration::from_secs(1), change)
                .await
                .expect("remote Ended notification");
            assert!(matches!(final_status, PortalStatus::Ended(_)));
        }
        drop(ended_change);
        assert!(!observer.is_current());
        assert!(matches!(observer.status(), PortalStatus::Ended(_)));
        fake.close().await;
    }
}

async fn remote_cancel_drop_and_transfer(address: &str) {
    // Cancellation after the Start call has entered, but before its response,
    // proves a known session is closed without ever dispatching Open.
    let fake = FakePortal::start(
        address,
        Behavior {
            hold: Some("Start"),
            ..Default::default()
        },
    )
    .await;
    let operation =
        OwnedScreenCast::start_remote(connect(address).await, "x11:123".into()).unwrap();
    fake.observed.entered.notified().await;
    operation.cancel();
    fake.observed.release.send_replace(true);
    remote_cleanup_complete(operation.stop_and_wait().await, &fake);
    assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 0);
    fake.close().await;

    for drop_handle in [false, true] {
        let fake = FakePortal::start(
            address,
            Behavior {
                hold: Some("OpenPipeWireRemote"),
                ..Default::default()
            },
        )
        .await;
        let mut operation =
            OwnedScreenCast::start_remote(connect(address).await, "x11:123".into()).unwrap();
        fake.observed.entered.notified().await;
        let shared = operation.shared.clone();
        let joining = if drop_handle {
            let joined_owner = operation.task.take().unwrap();
            drop(operation);
            joined_owner
        } else {
            operation.cancel();
            tokio::spawn(operation.stop_and_wait())
        };
        while fake.observed.request_closes.load(Ordering::Relaxed) == 0 {
            tokio::task::yield_now().await;
        }
        assert!(!joining.is_finished());
        assert_eq!(
            shared.lock().unwrap().status,
            PortalStatus::Ended(PortalError::Cancelled)
        );
        fake.observed.release.send_replace(true);
        fake.observed.remote_sent.notified().await;
        remote_cleanup_complete(joining.await.unwrap(), &fake);
        assert!(fake.observed.request_closes.load(Ordering::Relaxed) >= 2);
        assert!(shared.lock().unwrap().remote.is_none());
        assert_eq!(
            shared.lock().unwrap().status,
            PortalStatus::Ended(PortalError::Cancelled)
        );
        remote_peers_eof(&fake).await;
        fake.close().await;
    }

    for drop_wrapper in [false, true] {
        let fake = FakePortal::start(
            address,
            Behavior {
                hold: Some("OpenPipeWireRemote"),
                ..Default::default()
            },
        )
        .await;
        let operation =
            OwnedScreenCast::start_remote(connect(address).await, "x11:123".into()).unwrap();
        fake.observed.entered.notified().await;
        fake.observed.release.send_replace(true);
        fake.observed.remote_sent.notified().await;
        ready(&operation).await;
        let mut remote = operation
            .try_into_remote()
            .unwrap_or_else(|_| panic!("owned remote handoff"));
        if drop_wrapper {
            let joined_owner = remote.lease.as_mut().unwrap().task.take().unwrap();
            drop(remote);
            remote_cleanup_complete(joined_owner.await.unwrap(), &fake);
        } else {
            remote_closed(&fake, remote.lease.as_ref().unwrap()).await;
            assert!(!remote.is_current());
            assert!(
                remote.fd.is_some(),
                "actor cannot reclaim transferred ownership"
            );
            // Lease revocation is distinct from descriptor teardown. Recipient
            // explicitly drops its descriptor through cancel before joining.
            remote.cancel();
            assert!(remote.fd.is_none());
            assert_eq!(
                remote.status(),
                PortalStatus::Ended(PortalError::SessionClosed)
            );
            remote_cleanup_complete(remote.stop_and_wait().await, &fake);
        }
        remote_peers_eof(&fake).await;
        fake.close().await;
    }
}

async fn remote_foreign_replies(address: &str) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for spoof_error in [false, true] {
        let fake = FakePortal::start(
            address,
            Behavior {
                hold: Some("OpenPipeWireRemote"),
                ..Default::default()
            },
        )
        .await;
        let client = connect(address).await;
        let destination = client.unique_name().unwrap().to_string();
        let operation = OwnedScreenCast::start_remote(client.clone(), "x11:123".into()).unwrap();
        fake.observed.entered.notified().await;
        let call = fake.observed.held_call.lock().unwrap().clone().unwrap();
        let serial = call.primary_header().serial_num();
        let foreign = connect(address).await;
        let sender = foreign.unique_name().unwrap().to_string();
        let mut ingress = MessageStream::from(&client);
        let mut foreign_peers = Vec::new();
        let expected_type = if spoof_error {
            foreign
                .reply_error(
                    &call.header(),
                    "com.example.LanVoxFixture.Failed",
                    &"foreign failure",
                )
                .await
                .unwrap();
            zbus::message::Type::Error
        } else {
            let (reply, peers) = build_remote_reply(&call, &sender, RemoteReply::Fd);
            foreign_peers = peers;
            foreign.send(&reply).await.unwrap();
            drop(reply);
            zbus::message::Type::MethodReturn
        };
        loop {
            let delivered = poll_fn(|cx| Pin::new(&mut ingress).poll_next(cx))
                .await
                .expect("foreign reply client ingress stream ended")
                .unwrap();
            let header = delivered.header();
            if header.sender().map(|name| name.as_str()) != Some(sender.as_str()) {
                continue;
            }
            assert_eq!(header.message_type(), expected_type);
            assert_eq!(header.reply_serial(), Some(serial));
            assert_eq!(
                header.destination().map(|name| name.as_str()),
                Some(destination.as_str())
            );
            if !spoof_error {
                assert_eq!(delivered.data().fds().len(), 1);
            }
            break;
        }
        drop(ingress);
        assert_eq!(operation.status(), PortalStatus::Pending);
        fake.observed.release.send_replace(true);
        fake.observed.remote_sent.notified().await;
        ready(&operation).await;
        let mut remote = operation
            .try_into_remote()
            .unwrap_or_else(|_| panic!("genuine remote after foreign ingress"));
        for peer in foreign_peers {
            peer.set_nonblocking(true).unwrap();
            remote_eof(tokio::net::UnixStream::from_std(peer).unwrap()).await;
        }
        // The genuine endpoint remains usable while the foreign endpoint has
        // reached EOF; a foreign FD did not replace the genuine resource.
        let mut peers = take_remote_peers(&fake);
        assert_eq!(peers.len(), 1);
        let mut peer = peers.pop().unwrap();
        let socket = std::os::unix::net::UnixStream::from(remote.fd.take().unwrap());
        socket.set_nonblocking(true).unwrap();
        let mut socket = tokio::net::UnixStream::from_std(socket).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            let to_client = [0x47, 0x43, u8::from(spoof_error), 0xA5];
            let to_peer = [0x43, 0x47, u8::from(spoof_error), 0x5A];
            let mut received = [0; 4];
            peer.write_all(&to_client).await.unwrap();
            socket.read_exact(&mut received).await.unwrap();
            assert_eq!(received, to_client);
            socket.write_all(&to_peer).await.unwrap();
            peer.read_exact(&mut received).await.unwrap();
            assert_eq!(received, to_peer);
        })
        .await
        .expect("genuine descriptor exchanges both fixture tokens");
        // Return the same owned endpoint without duplication. Wrapper stop
        // must close it; EOF below follows that ownership path, not a test drop.
        remote.fd = Some(socket.into_std().unwrap().into());
        remote_cleanup_complete(remote.stop_and_wait().await, &fake);
        remote_eof(peer).await;
        foreign.close().await.unwrap();
        fake.close().await;
    }
}

async fn remote_closed_before_publication(address: &str) {
    // Drive the real Open exchange and production publication helper separately.
    // This bounded fixture supplies an already-known session; full setup/cleanup
    // stays covered by the start_remote lifecycle matrix above.
    let client = connect(address).await;
    let provider = connect(address).await;
    let client_name = client.unique_name().unwrap().to_string();
    let provider_name = provider.unique_name().unwrap().to_string();
    let session = owned_path(&client_name, "session", "lvx_publication").unwrap();
    let (cancel, receiver) = watch::channel(false);
    let shared = Arc::new(Mutex::new(Shared {
        changed: watch::channel(()).0,
        status: PortalStatus::Pending,
        revoked: false,
        remote: None,
    }));
    let mut owner = Owner::new(
        client.clone(),
        receiver,
        shared.clone(),
        1,
        Acquisition::Remote,
    );
    owner.unique_owner = Some(provider_name.clone());
    owner.session = Some(session.clone());
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(provider_name.as_str())
        .path_namespace(DESKTOP)
        .build()
        .unwrap();
    owner.signals = Some(
        MessageStream::for_match_rule(rule.clone(), &client, NonZeroUsize::new(16))
            .await
            .unwrap(),
    );
    // Equal rules on the same connection share a broadcast channel in locked
    // zbus. Register both receivers before emitting Closed. A second registered
    // subscription also accounts for its eventual RemoveMatch independently.
    let mut queued = MessageStream::for_match_rule(rule, &client, NonZeroUsize::new(16))
        .await
        .unwrap();
    let mut incoming = MessageStream::from(&provider);
    let reply_once = async {
        loop {
            let call = poll_fn(|cx| Pin::new(&mut incoming).poll_next(cx))
                .await
                .expect("publication fixture provider stream")
                .unwrap();
            let header = call.header();
            if header.message_type() != zbus::message::Type::MethodCall {
                continue;
            }
            assert_eq!(header.path().unwrap().as_str(), DESKTOP);
            assert_eq!(header.interface().unwrap().as_str(), SCREENCAST);
            assert_eq!(header.member().unwrap().as_str(), "OpenPipeWireRemote");
            assert_eq!(header.sender().unwrap().as_str(), client_name);
            assert_eq!(header.destination().unwrap().as_str(), provider_name);
            let (requested, options): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
                call.body().deserialize().unwrap();
            assert_eq!(requested, session);
            assert!(options.is_empty());
            let (reply, peers) = build_remote_reply(&call, &provider_name, RemoteReply::Fd);
            provider.send(&reply).await.unwrap();
            drop(reply);
            break peers;
        }
    };
    let (opened, peers) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(owner.open_remote(), reply_once)
    })
    .await
    .expect("real Open completes before publication barrier");
    let fd = opened.expect("validated ordinary Open reply owns one descriptor");
    drop(incoming);
    assert_eq!(shared.lock().unwrap().status, PortalStatus::Pending);
    assert!(shared.lock().unwrap().remote.is_none());
    assert!(owner.method.is_none());
    assert!(!owner.session_closed);

    // No owner future runs between Open completion and publish_ready below.
    // Receiving from this SAME match-rule channel proves Closed is queued for
    // the owner's separate cursor; it does not claim owner processing yet.
    provider
        .emit_signal(
            Some(client_name.as_str()),
            session.clone(),
            SESSION,
            "Closed",
            &(Results::new(),),
        )
        .await
        .unwrap();
    {
        let delivered = tokio::time::timeout(
            Duration::from_secs(3),
            poll_fn(|cx| Pin::new(&mut queued).poll_next(cx)),
        )
        .await
        .expect("Closed reaches shared signal queue")
        .expect("publication queue receiver remains open")
        .unwrap();
        let header = delivered.header();
        assert_eq!(header.message_type(), zbus::message::Type::Signal);
        assert_eq!(header.sender().unwrap().as_str(), provider_name);
        assert_eq!(header.path().unwrap().as_str(), session.as_str());
        assert_eq!(header.interface().unwrap().as_str(), SESSION);
        assert_eq!(header.member().unwrap().as_str(), "Closed");
        assert!(delivered.data().fds().is_empty());
    }
    assert!(!owner.session_closed);
    assert_eq!(shared.lock().unwrap().status, PortalStatus::Pending);
    assert_eq!(
        owner.publish_ready(stream_result(valid_stream(), 6).unwrap(), Some(fd)),
        Err(PortalError::SessionClosed)
    );
    assert!(
        owner.session_closed,
        "production signal handler processed Closed"
    );
    assert_eq!(owner.reason, Some(PortalError::SessionClosed));
    {
        let state = shared.lock().unwrap();
        assert!(state.revoked);
        assert_eq!(
            state.status,
            PortalStatus::Ended(PortalError::SessionClosed)
        );
        assert!(state.remote.is_none());
    }
    // EOF precedes connection teardown, so closing transports cannot mask a
    // leaked unpublished FD. The observer only retained a descriptor-free signal.
    assert!(!client.is_closed() && !provider.is_closed());
    assert_eq!(peers.len(), 1);
    for peer in peers {
        peer.set_nonblocking(true).unwrap();
        remote_eof(tokio::net::UnixStream::from_std(peer).unwrap()).await;
    }
    zbus::AsyncDrop::async_drop(queued).await;
    zbus::AsyncDrop::async_drop(owner.signals.take().unwrap()).await;
    client.close().await.unwrap();
    provider.close().await.unwrap();
    drop(cancel);
}

async fn remote_failure_boundaries(address: &str) {
    for preclosed in [false, true] {
        let (authority, binding) = CaptureAuthority::pair();
        let mut raw = BoundRawProbe::new(authority.clone(), binding);
        if preclosed {
            authority.invalidate();
        }
        let client = connect(address).await;
        let error = OwnedScreenCast::start_remote_with_authority(
            client.clone(),
            if preclosed {
                "x11:123"
            } else {
                "invalid-parent"
            }
            .into(),
            Some(authority),
        )
        .err();
        assert_eq!(
            error,
            Some(if preclosed {
                PortalError::Cancelled
            } else {
                PortalError::Protocol
            })
        );
        raw.assert_revoked();
        client.close().await.unwrap();
    }
    for error in [
        "org.freedesktop.DBus.Error.NotSupported",
        "com.example.LanVoxFixture.Failed",
    ] {
        let fake = FakePortal::start(
            address,
            Behavior {
                error: Some(("OpenPipeWireRemote", error)),
                ..Default::default()
            },
        )
        .await;
        let operation =
            OwnedScreenCast::start_remote(connect(address).await, "x11:123".into()).unwrap();
        assert_eq!(ended(&operation).await, PortalError::Unavailable);
        remote_cleanup_complete(operation.stop_and_wait().await, &fake);
        assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
        assert!(fake.observed.remote_peers.lock().unwrap().is_empty());
        fake.close().await;
    }
    for shape in [
        RemoteReply::Integer,
        RemoteReply::Variant,
        RemoteReply::Structure,
        RemoteReply::Pair,
        RemoteReply::Empty,
    ] {
        let fake = FakePortal::start(
            address,
            Behavior {
                remote_reply: shape,
                ..Default::default()
            },
        )
        .await;
        let operation =
            OwnedScreenCast::start_remote(connect(address).await, "x11:123".into()).unwrap();
        assert_eq!(ended(&operation).await, PortalError::Protocol);
        remote_cleanup_complete(operation.stop_and_wait().await, &fake);
        remote_peers_eof(&fake).await;
        fake.close().await;
    }
    let fake = FakePortal::start(
        address,
        Behavior {
            remote_reply: RemoteReply::NoReply,
            ..Default::default()
        },
    )
    .await;
    let operation =
        OwnedScreenCast::start_remote(connect(address).await, "x11:123".into()).unwrap();
    assert_eq!(ended(&operation).await, PortalError::Unavailable);
    remote_cleanup_complete(operation.stop_and_wait().await, &fake);
    assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
    fake.close().await;

    let fake = FakePortal::start(
        address,
        Behavior {
            hold: Some("OpenPipeWireRemote"),
            ..Default::default()
        },
    )
    .await;
    let client = connect(address).await;
    let operation = OwnedScreenCast::start_remote(client.clone(), "x11:123".into()).unwrap();
    fake.observed.entered.notified().await;
    client.close().await.unwrap();
    assert_eq!(ended(&operation).await, PortalError::Disconnected);
    let outcome = operation.stop_and_wait().await;
    assert!(outcome.client_disconnected);
    assert!(!outcome.request_closed && !outcome.session_closed);
    assert!(!fake.observed.resources.lock().unwrap().is_empty());
    // Provider remains held; close aborts and joins the fixture handler without
    // pretending a disconnected client received remote closure acknowledgements.
    fake.close().await;
}

#[tokio::test]
#[ignore = "requires scripts/test-linux-portal-request.sh --remote-fd owned private bus"]
async fn private_bus_owned_remote_fd_lifecycle() {
    let address = private_fixture();
    for stage in 0..6 {
        tokio::time::timeout(Duration::from_secs(40), async {
            match stage {
                0 => remote_success_and_unclaimed(&address).await,
                1 => remote_cancel_drop_and_transfer(&address).await,
                2 => remote_foreign_replies(&address).await,
                3 => remote_closed_before_publication(&address).await,
                4 => remote_failure_boundaries(&address).await,
                _ => remote_retained_join(&address).await,
            }
        })
        .await
        .expect("bounded remote FD lifecycle submatrix");
    }
}

#[test]
fn portal_observer_drop_never_cancels_and_owner_drop_notifies_existing_observers() {
    use std::task::{Context, Poll, Wake, Waker};
    struct Counter(AtomicUsize);
    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let shared = Arc::new(Mutex::new(Shared {
        changed: watch::channel(()).0,
        status: PortalStatus::Pending,
        revoked: false,
        remote: None,
    }));
    let (cancel, _receiver) = watch::channel(false);
    let (_completion_sender, completion_receiver) = watch::channel(());
    let operation = OwnedScreenCast {
        authority: None,
        id: 99,
        cleanup_proof: CleanupProof::new(99),
        acquisition: Acquisition::Remote,
        shared: shared.clone(),
        cancel,
        task: None, // No actor is needed to exercise actual synchronous Drop.
        completion: ActorCompletion {
            changes: completion_receiver,
        },
    };
    let mut observer = operation.observe();
    let retained = observer.clone();
    drop(observer.changed());
    let mut change = Box::pin(observer.changed());
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(change.as_mut().poll(&mut context), Poll::Pending));
    drop(change);
    drop(observer);
    assert!(operation.is_current());
    assert_eq!(operation.status(), PortalStatus::Pending);
    assert!(!*operation.cancel.borrow());
    let mut existing = retained.clone();
    let wakes = Arc::new(Counter(AtomicUsize::new(0)));
    let waker = Waker::from(wakes.clone());
    let mut context = Context::from_waker(&waker);
    let mut change = Box::pin(existing.changed());
    assert!(matches!(change.as_mut().poll(&mut context), Poll::Pending));
    drop(operation);
    assert!(wakes.0.load(Ordering::SeqCst) > 0);
    assert!(!retained.is_current());
    assert_eq!(
        retained.status(),
        PortalStatus::Ended(PortalError::Cancelled)
    );
    assert!(matches!(
        change.as_mut().poll(&mut context),
        Poll::Ready(PortalStatus::Ended(PortalError::Cancelled))
    ));
}

#[tokio::test]
async fn observed_actor_panic_notifies_even_with_retained_state_sender() {
    let shared = Arc::new(Mutex::new(Shared {
        changed: watch::channel(()).0,
        status: PortalStatus::Pending,
        revoked: false,
        remote: None,
    }));
    let observer = PortalObservation::new(shared.clone());
    let actor_state = shared.clone();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let (task, mut completion) = spawn_observed_actor(async move {
        let _actor_state = actor_state;
        entered_tx.send(()).unwrap();
        release_rx.await.unwrap();
        panic!("controlled portal actor panic")
    });
    let (cancel, _cancel_receiver) = watch::channel(false);
    let operation = OwnedScreenCast {
        authority: None,
        id: 101,
        cleanup_proof: CleanupProof::new(101),
        acquisition: Acquisition::Remote,
        shared,
        cancel,
        task: Some(task),
        completion: completion.clone(),
    };
    entered_rx.await.unwrap();
    let mut terminated = Box::pin(completion.terminated());
    assert!(terminated
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        .is_pending());
    release_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), terminated)
        .await
        .unwrap();
    assert!(!completion.is_running());
    assert_eq!(observer.status(), PortalStatus::Pending);
    assert!(observer.is_current());
    let mut receipt = operation.retained_stop();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), receipt.wait())
            .await
            .unwrap(),
        Ok(PortalJoinOutcome::ActorFailed),
    );
    assert_eq!(
        observer.status(),
        PortalStatus::Ended(PortalError::Cancelled)
    );
    assert!(!observer.is_current());
}

#[tokio::test(flavor = "current_thread")]
async fn completion_observes_abort_before_actor_first_poll() {
    let (task, mut completion) =
        spawn_observed_actor(async { panic!("actor must never be polled") });
    task.abort();
    tokio::time::timeout(Duration::from_secs(2), completion.terminated())
        .await
        .unwrap();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!completion.is_running());
}

#[tokio::test]
async fn failed_transfer_returns_original_owner_for_explicit_join() {
    let shared = Arc::new(Mutex::new(Shared {
        changed: watch::channel(()).0,
        status: PortalStatus::Pending,
        revoked: false,
        remote: None,
    }));
    let (cancel, mut cancellation) = watch::channel(false);
    let (task, completion) = spawn_observed_actor(async move {
        loop {
            let value = *cancellation.borrow_and_update();
            if value || cancellation.changed().await.is_err() {
                break;
            }
        }
        CleanupOutcome {
            method_settled: true,
            ..CleanupOutcome::default()
        }
    });
    let operation = OwnedScreenCast {
        authority: None,
        id: 102,
        cleanup_proof: CleanupProof::new(102),
        acquisition: Acquisition::Remote,
        shared,
        cancel,
        task: Some(task),
        completion,
    };
    let (operation, error) = match operation.try_into_remote_retained() {
        Err(failure) => failure,
        Ok(_) => panic!("Pending must not transfer"),
    };
    assert_eq!(error, PortalError::Unavailable);
    assert!(operation.observe_completion().is_running());
    let mut receipt = operation.retained_stop();
    let joined = tokio::time::timeout(Duration::from_secs(2), receipt.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        joined,
        PortalJoinOutcome::Joined(CleanupOutcome {
            method_settled: true,
            ..CleanupOutcome::default()
        })
    );
}

async fn remote_retained_join(address: &str) {
    use std::task::{Context, Waker};

    // Real Open/FD acquisition followed by failed consuming transfer. Every
    // branch keeps the original owner rather than extracting task privately.
    for reason in [
        PortalError::Cancelled,
        PortalError::SessionClosed,
        PortalError::OwnerChanged,
    ] {
        // Keep the real Open request for the Session.Closed destination/path.
        // The retained request carries no returned FD.
        let fake = FakePortal::start(
            address,
            Behavior {
                hold: Some("OpenPipeWireRemote"),
                ..Default::default()
            },
        )
        .await;
        let (authority, binding) = CaptureAuthority::pair();
        let mut raw = BoundRawProbe::new(authority.clone(), binding);
        let operation = OwnedScreenCast::start_remote_with_authority(
            connect(address).await,
            "x11:123".into(),
            Some(authority),
        )
        .unwrap();
        fake.observed.entered.notified().await;
        fake.observed.release.send_replace(true);
        fake.observed.remote_sent.notified().await;
        ready(&operation).await;
        let observation = operation.observe();
        let mut completion = operation.observe_completion();
        let replacement = match reason {
            PortalError::Cancelled => {
                operation.cancel();
                None
            }
            PortalError::SessionClosed => {
                remote_closed(&fake, &operation).await;
                None
            }
            PortalError::OwnerChanged => {
                let replacement = FakePortal::start(address, Behavior::default()).await;
                assert_eq!(ended(&operation).await, PortalError::OwnerChanged);
                Some(replacement)
            }
            _ => unreachable!(),
        };
        // ended/remote_closed only read original actor state; no session or
        // explicit cleanup is allowed to rescue a missing actor revocation.
        raw.assert_revoked();
        let (operation, error) = match operation.try_into_remote_retained() {
            Err(value) => value,
            Ok(_) => panic!("terminal portal must reject transfer"),
        };
        assert_eq!(error, reason);
        let mut receipt = operation.retained_stop();
        let joined = receipt
            .wait()
            .await
            .expect("retained failed-transfer cleanup joined");
        let PortalJoinOutcome::Joined(outcome) = joined else {
            panic!("actual actor failed")
        };
        remote_cleanup_complete(outcome, &fake);
        completion.terminated().await;
        assert!(!completion.is_running());
        assert_eq!(
            (observation.status(), observation.is_current()),
            (PortalStatus::Ended(reason), false)
        );
        remote_peers_eof(&fake).await;
        if let Some(replacement) = replacement {
            assert_eq!(replacement.observed.calls.load(Ordering::Relaxed), 0);
            assert_eq!(
                replacement.observed.request_closes.load(Ordering::Relaxed),
                0
            );
            assert_eq!(
                replacement.observed.session_closes.load(Ordering::Relaxed),
                0
            );
            replacement.close().await;
        }
        fake.close().await;
    }

    // Successful transfer plus an actual delayed portal Close. Dropping the
    // public wait cannot bypass the retained worker's real portal JoinHandle.
    let fake = FakePortal::start(
        address,
        Behavior {
            hold_close: true,
            ..Default::default()
        },
    )
    .await;
    let operation =
        OwnedScreenCast::start_remote(connect(address).await, "x11:123".into()).unwrap();
    ready(&operation).await;
    let mut completion = operation.observe_completion();
    let remote = match operation.try_into_remote_retained() {
        Ok(remote) => remote,
        Err(_) => panic!("actual remote transfer failed"),
    };
    let observation = remote.observe();
    let mut retained = remote.retained_stop();
    let mut receipt = retained.clone();
    fake.observed.entered.notified().await;
    assert!(completion.is_running());
    assert!(receipt.snapshot().is_none());
    let mut wait = Box::pin(retained.wait());
    assert!(wait
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending());
    drop(wait);
    drop(retained);
    remote_peers_eof(&fake).await;
    assert!(
        receipt.snapshot().is_none(),
        "Close remains held, so no join receipt"
    );
    fake.observed.release.send_replace(true);
    let joined = receipt.wait().await.expect("retained cleanup owner joined");
    let PortalJoinOutcome::Joined(outcome) = joined else {
        panic!("portal actor failed")
    };
    remote_cleanup_complete(outcome, &fake);
    completion.terminated().await;
    assert_eq!(
        (observation.status(), observation.is_current()),
        (PortalStatus::Ended(PortalError::Cancelled), false)
    );
    fake.close().await;
}

// Actual public core ingress. A preissued ticket remains held through native
// event processing; no copied authority state machine or native pixel claim.
struct BoundRawProbe {
    authority: CaptureAuthority,
    _capturer: lanvox_video::LinuxRawFrameCapturer,
    ingress: lanvox_video::LinuxRawCaptureIngress,
    gate: lanvox_video::CaptureGate,
    ticket: Option<lanvox_video::LinuxRawBufferTicket>,
}

impl BoundRawProbe {
    fn new(authority: CaptureAuthority, binding: lanvox_video::CaptureAuthorityBinding) -> Self {
        use lanvox_video::*;
        let (capturer, ingress, gate) = prepare_linux_raw_capture_with_authority(
            LinuxRawCaptureOptions {
                max_native: CaptureSize {
                    width: 2,
                    height: 2,
                },
                max_fps: 30,
            },
            binding,
        )
        .unwrap();
        let slot = ingress.slot_handle();
        gate.install_observer(Arc::new(move |_| slot.clear()))
            .unwrap();
        ingress
            .format_ready(
                1,
                CaptureSize {
                    width: 2,
                    height: 2,
                },
                LinuxRawFormat::Rgba,
            )
            .unwrap();
        let ticket = ingress
            .reserve_buffer(1)
            .expect("live operation must issue ticket");
        assert!(authority.is_current());
        assert_eq!(gate.terminal_reason(), None);
        Self {
            authority,
            _capturer: capturer,
            ingress,
            gate,
            ticket: Some(ticket),
        }
    }

    fn assert_revoked(&mut self) {
        use lanvox_video::*;
        assert!(!self.authority.is_current());
        assert_eq!(
            self.gate.terminal_reason(),
            Some(CaptureCloseReason::OwnerFailed)
        );
        if let Some(ticket) = self.ticket.take() {
            assert!(!self
                .ingress
                .submit_rows(
                    ticket,
                    LinuxRawLayout {
                        size: CaptureSize {
                            width: 2,
                            height: 2
                        },
                        format: LinuxRawFormat::Rgba,
                        row_stride: 8,
                        chunk_offset: 0,
                        chunk_size: 16,
                    },
                    &[5; 16]
                )
                .unwrap());
        }
        assert!(self.ingress.reserve_buffer(1).is_none());
    }
}

// C7c: real GTK acquisition + original parent capability + actual portal actor
// and supervisor. Tokio uses the same thread that owns all GTK objects.
async fn combined_drive<F: std::future::Future>(
    parent: &mut super::super::linux_portal_parent::combined_fixture::TestParentOwner,
    work: F,
) -> F::Output {
    tokio::pin!(work);
    let deadline = tokio::time::sleep(Duration::from_secs(8));
    tokio::pin!(deadline);
    loop {
        parent.pump();
        tokio::select! {
            result = &mut work => return result,
            _ = &mut deadline => panic!("combined GTK/portal fixture deadline"),
            _ = tokio::time::sleep(Duration::from_millis(1)) => {},
        }
    }
}

async fn combined_ready(session: &super::super::linux_portal_session::OwnedPortalSession) {
    use super::super::linux_portal_session::SessionStatus;
    loop {
        match session.status() {
            SessionStatus::RemoteReady => {
                assert!(session.is_remote_current());
                return;
            }
            SessionStatus::Ended(reason) => panic!("combined acquisition ended: {reason:?}"),
            _ => tokio::task::yield_now().await,
        }
    }
}

fn combined_cleanup(
    cleanup: super::super::linux_portal_session::SessionCleanup,
    reason: super::super::linux_portal_session::EndReason,
    fake: &FakePortal,
) {
    use super::super::linux_portal_parent::ReleaseOutcome;
    assert_eq!(cleanup.reason, reason);
    assert_eq!(cleanup.connection_closed, Some(true));
    assert_eq!(cleanup.parent, ReleaseOutcome::Released);
    let Some(Ok(PortalJoinOutcome::Joined(outcome))) = cleanup.portal else {
        panic!("combined cleanup requires actual portal actor join, not termination notification")
    };
    remote_cleanup_complete(outcome, fake);
}

async fn combined_ready_stop(application: &gtk::Application, abandon_wait: bool) {
    use super::super::linux_portal_parent::combined_fixture::TestParentOwner;
    use super::super::linux_portal_session::{begin_with_test_parent, EndReason, SessionStatus};
    use std::task::{Context, Waker};
    let permit = super::super::linux_portal_session::reserve_test_session().unwrap();
    let (authority, binding) = CaptureAuthority::pair();
    let (mut parent, lease) =
        TestParentOwner::begin_with_authority(application, Some(authority.clone()));
    let mut raw = BoundRawProbe::new(authority, binding);
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let fake = FakePortal::start_with_parent(
        &address,
        Behavior {
            hold_close: true,
            ..Default::default()
        },
        parent.expected_parent().to_owned(),
    )
    .await;
    let session = begin_with_test_parent(lease, async move { Ok(connect(&address).await) }, permit);
    combined_drive(&mut parent, combined_ready(&session)).await;
    assert_eq!(
        fake.observed.actual_parent.lock().unwrap().as_deref(),
        Some(parent.expected_parent())
    );
    assert!(parent.registered());
    assert_eq!(parent.release_commands(), 0);
    assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
    let custody = session.observe_custody();
    let mut receipt = session.observe_cleanup();
    if !abandon_wait {
        session.cancel();
        assert_eq!(session.status(), SessionStatus::Ended(EndReason::Cancelled));
        assert!(!session.is_remote_current());
    }
    // The abandoned-wait case has no preceding explicit cancellation: the
    // actual public stop future must request it when first polled.
    let mut stop = Box::pin(session.stop_and_wait());
    assert!(stop
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending());
    raw.assert_revoked();
    // This is an actual Close handler barrier, not just local enqueue/ingress.
    combined_drive(&mut parent, fake.observed.entered.notified()).await;
    assert!(
        parent.registered(),
        "original GTK registry remains held until portal join"
    );
    assert_eq!(parent.release_commands(), 0);
    assert!(receipt.snapshot().is_none());
    let peers = take_remote_peers(&fake);
    assert_eq!(
        peers.len(),
        1,
        "EOF assertion must observe an actual returned socket"
    );
    for peer in peers {
        combined_drive(&mut parent, remote_eof(peer)).await;
    }
    assert!(parent.registered());
    assert_eq!(parent.release_commands(), 0);
    assert!(
        receipt.snapshot().is_none(),
        "FD closure is not portal join"
    );
    let cleanup = if abandon_wait {
        drop(stop);
        assert!(receipt.snapshot().is_none());
        fake.observed.release.send_replace(true);
        combined_drive(&mut parent, receipt.wait()).await.unwrap()
    } else {
        fake.observed.release.send_replace(true);
        combined_drive(&mut parent, stop).await.unwrap()
    };
    assert_eq!(receipt.snapshot(), Some(Ok(cleanup)));
    assert_eq!(
        receipt.original_cleanup_status(),
        crate::linux_portal_session::OriginalCleanupStatus::OriginalLifecycleComplete
    );
    assert_eq!(
        custody.snapshot(),
        super::super::linux_portal_session::CustodyState::Completed
    );
    combined_cleanup(cleanup, EndReason::Cancelled, &fake);
    assert!(!parent.registered());
    assert_eq!(parent.release_commands(), 1);
    fake.close().await;
    parent.finish();
}

async fn combined_unmap_pending_open(application: &gtk::Application) {
    use super::super::linux_portal_parent::{combined_fixture::TestParentOwner, ParentError};
    use super::super::linux_portal_session::{begin_with_test_parent, EndReason, SessionStatus};
    let permit = super::super::linux_portal_session::reserve_test_session().unwrap();
    let (authority, binding) = CaptureAuthority::pair();
    let (mut parent, lease) =
        TestParentOwner::begin_with_authority(application, Some(authority.clone()));
    let mut raw = BoundRawProbe::new(authority, binding);
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let fake = FakePortal::start_with_parent(
        &address,
        Behavior {
            hold: Some("OpenPipeWireRemote"),
            ..Default::default()
        },
        parent.expected_parent().to_owned(),
    )
    .await;
    let session = begin_with_test_parent(lease, async move { Ok(connect(&address).await) }, permit);
    combined_drive(&mut parent, fake.observed.entered.notified()).await;
    assert_eq!(
        fake.observed.actual_parent.lock().unwrap().as_deref(),
        Some(parent.expected_parent())
    );
    assert_eq!(session.status(), SessionStatus::AcquiringRemote);
    assert!(parent.registered());
    parent.unmap();
    raw.assert_revoked(); // No await, GTK pump, session query or cancel first.
                          // No await/pump between actual GTK unmap and authoritative composite query.
    let reason = EndReason::Parent(ParentError::SurfaceInvalidated);
    assert_eq!(session.status(), SessionStatus::Ended(reason));
    assert!(!session.is_remote_current());
    let mut receipt = session.observe_cleanup();
    // A real successful Open reply is still drained and its FD dropped after
    // revocation. No synthetic ready state or manually fabricated raw FD.
    fake.observed.release.send_replace(true);
    combined_drive(&mut parent, fake.observed.remote_sent.notified()).await;
    let cleanup = combined_drive(&mut parent, session.stop_and_wait())
        .await
        .unwrap();
    assert_eq!(receipt.wait().await, Ok(cleanup));
    combined_cleanup(cleanup, reason, &fake);
    assert!(!parent.registered());
    let peers = take_remote_peers(&fake);
    assert_eq!(peers.len(), 1);
    for peer in peers {
        remote_eof(peer).await;
    }
    fake.close().await;
    parent.finish();
}

async fn combined_remote_closed(application: &gtk::Application) {
    use super::super::linux_portal_parent::combined_fixture::TestParentOwner;
    use super::super::linux_portal_session::{begin_with_test_parent, EndReason, SessionStatus};
    let permit = super::super::linux_portal_session::reserve_test_session().unwrap();
    let (authority, binding) = CaptureAuthority::pair();
    let (mut parent, lease) =
        TestParentOwner::begin_with_authority(application, Some(authority.clone()));
    let mut raw = BoundRawProbe::new(authority, binding);
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let fake = FakePortal::start_with_parent(
        &address,
        Behavior {
            hold: Some("OpenPipeWireRemote"),
            ..Default::default()
        },
        parent.expected_parent().to_owned(),
    )
    .await;
    let session = begin_with_test_parent(lease, async move { Ok(connect(&address).await) }, permit);
    combined_drive(&mut parent, fake.observed.entered.notified()).await;
    fake.observed.release.send_replace(true);
    combined_drive(&mut parent, combined_ready(&session)).await;
    assert_eq!(
        fake.observed.actual_parent.lock().unwrap().as_deref(),
        Some(parent.expected_parent())
    );
    let (path, destination) = {
        let call = fake.observed.held_call.lock().unwrap();
        let call = call.as_ref().unwrap();
        let (path, _): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
            call.body().deserialize().unwrap();
        (path, call.header().sender().unwrap().to_string())
    };
    // Emit real service signal; do not call session.cancel/stop to generate its
    // terminal notification or conceal a missing Closed supervision wake.
    fake.connection
        .emit_signal(
            Some(destination.as_str()),
            path,
            SESSION,
            "Closed",
            &(Results::new(),),
        )
        .await
        .unwrap();
    let reason = EndReason::Portal(PortalError::SessionClosed);
    // Do not poll session.status here: an authoritative query can itself
    // latch Ended and wake cancellation. Waiting only on receipt proves the
    // owner notices Closed/actor completion and cleans up autonomously.
    let mut receipt = session.observe_cleanup();
    let cleanup = combined_drive(&mut parent, receipt.wait()).await.unwrap();
    raw.assert_revoked(); // receipt processing, without status/cancel rescue
    assert_eq!(session.status(), SessionStatus::Ended(reason));
    assert!(!session.is_remote_current());
    combined_cleanup(cleanup, reason, &fake);
    assert!(!parent.registered());
    assert_eq!(parent.release_commands(), 1);
    let peers = take_remote_peers(&fake);
    assert_eq!(peers.len(), 1);
    for peer in peers {
        remote_eof(peer).await;
    }
    drop(session);
    fake.close().await;
    parent.finish();
}

async fn combined_unpolled_stop_drop(application: &gtk::Application) {
    use super::super::linux_portal_parent::combined_fixture::TestParentOwner;
    use super::super::linux_portal_session::{begin_with_test_parent, EndReason};
    let permit = super::super::linux_portal_session::reserve_test_session().unwrap();
    let (authority, binding) = CaptureAuthority::pair();
    let (mut parent, lease) =
        TestParentOwner::begin_with_authority(application, Some(authority.clone()));
    let mut raw = BoundRawProbe::new(authority, binding);
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let fake = FakePortal::start_with_parent(
        &address,
        Behavior {
            hold_close: true,
            ..Default::default()
        },
        parent.expected_parent().to_owned(),
    )
    .await;
    let session = begin_with_test_parent(lease, async move { Ok(connect(&address).await) }, permit);
    combined_drive(&mut parent, combined_ready(&session)).await;
    assert_eq!(
        fake.observed.actual_parent.lock().unwrap().as_deref(),
        Some(parent.expected_parent())
    );
    assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
    assert!(parent.registered());
    let observation = session.observe_cleanup();
    let mut receipt = observation.clone();
    drop(observation);
    // No pin, poll, explicit cancel, or synthetic worker. Dropping the actual
    // consuming async future must drop its captured real session and revoke it.
    drop(session.stop_and_wait());
    raw.assert_revoked();
    combined_drive(&mut parent, fake.observed.entered.notified()).await;
    assert!(receipt.snapshot().is_none(), "actual portal Close is held");
    assert!(parent.registered());
    assert_eq!(parent.release_commands(), 0);
    let peers = take_remote_peers(&fake);
    assert_eq!(peers.len(), 1, "require the actual single returned remote");
    for peer in peers {
        combined_drive(&mut parent, remote_eof(peer)).await;
    }
    assert!(
        receipt.snapshot().is_none(),
        "EOF cannot stand in for portal join"
    );
    assert!(parent.registered());
    assert_eq!(parent.release_commands(), 0);
    fake.observed.release.send_replace(true);
    let cleanup = combined_drive(&mut parent, receipt.wait()).await.unwrap();
    raw.assert_revoked(); // receipt processing, without status/cancel rescue
    assert_eq!(receipt.snapshot(), Some(Ok(cleanup)));
    combined_cleanup(cleanup, EndReason::Cancelled, &fake);
    assert!(!parent.registered());
    assert_eq!(parent.release_commands(), 1);
    fake.close().await;
    parent.finish();
}

// True original phases: no portal construction before dispatch, and genuine
// unsuccessful Create responses without a disclosed Session. These use the
// same GTK parent, connector, dedicated bus, retained Session and portal Owner.
async fn combined_receipt_absence_and_no_grant(application: &gtk::Application) {
    use crate::linux_portal_parent::{combined_fixture::TestParentOwner, ReleaseOutcome};
    use crate::linux_portal_session::{
        begin_with_test_parent, reserve_test_session, CustodyState, OriginalCleanupStatus,
    };
    for code in [None, Some(1u32), Some(2u32)] {
        let permit = reserve_test_session().unwrap();
        let (authority, _binding) = CaptureAuthority::pair();
        let (mut parent, lease) =
            TestParentOwner::begin_with_authority(application, Some(authority.clone()));
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        let fake = FakePortal::start_with_parent(
            &address,
            Behavior {
                deny: code.map(|code| ("CreateSession", code)),
                ..Default::default()
            },
            parent.expected_parent().to_owned(),
        )
        .await;
        let session =
            begin_with_test_parent(lease, async move { Ok(connect(&address).await) }, permit);
        let mut completion = session.observe_cleanup();
        let custody = session.observe_custody();
        assert_eq!(
            completion.original_cleanup_status(),
            OriginalCleanupStatus::Pending
        );
        if code.is_none() {
            // No await/GTK pump between actual begin and original cancellation.
            session.cancel();
        }
        let cleanup = combined_drive(&mut parent, completion.wait())
            .await
            .unwrap();
        assert!(!authority.is_current());
        assert_eq!(custody.snapshot(), CustodyState::Completed);
        assert_eq!(
            completion.original_cleanup_status(),
            OriginalCleanupStatus::OriginalLifecycleComplete
        );
        assert!(matches!(
            cleanup.parent,
            ReleaseOutcome::Released | ReleaseOutcome::WindowGone
        ));
        if let Some(code) = code {
            assert_eq!(fake.observed.calls.load(Ordering::Relaxed), 1);
            let Some(Ok(PortalJoinOutcome::Joined(portal))) = cleanup.portal else {
                panic!("genuine no-grant needs the original joined portal actor")
            };
            assert!(!portal.session_closed && !portal.request_closed);
            assert_eq!(
                portal.evidence.unwrap().session,
                if code == 1 {
                    SessionEvidence::ProtocolNoGrantCancelled
                } else {
                    SessionEvidence::ProtocolNoGrantEndedOtherwise
                }
            );
            assert_eq!(cleanup.connection_closed, Some(true));
        } else {
            assert_eq!(fake.observed.calls.load(Ordering::Relaxed), 0);
            assert!(cleanup.portal.is_none() && cleanup.connection_closed.is_none());
        }
        assert!(fake.observed.resources.lock().unwrap().is_empty());
        assert!(!parent.registered());
        drop(session);
        fake.close().await;
        parent.finish();
    }
}

async fn combined_owner_replacement(application: &gtk::Application) {
    use super::super::linux_portal_parent::combined_fixture::TestParentOwner;
    use super::super::linux_portal_session::{begin_with_test_parent, EndReason, SessionStatus};
    let permit = super::super::linux_portal_session::reserve_test_session().unwrap();
    let (authority, binding) = CaptureAuthority::pair();
    let (mut parent, lease) =
        TestParentOwner::begin_with_authority(application, Some(authority.clone()));
    let mut raw = BoundRawProbe::new(authority, binding);
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let fake = FakePortal::start_with_parent(
        &address,
        Behavior::default(),
        parent.expected_parent().to_owned(),
    )
    .await;
    let connector_address = address.clone();
    let session = begin_with_test_parent(
        lease,
        async move { Ok(connect(&connector_address).await) },
        permit,
    );
    combined_drive(&mut parent, combined_ready(&session)).await;
    assert_eq!(
        fake.observed.actual_parent.lock().unwrap().as_deref(),
        Some(parent.expected_parent())
    );
    assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
    assert!(parent.registered());
    let mut receipt = session.observe_cleanup();
    let original_owner = fake.connection.unique_name().unwrap().to_string();
    // Exact locked zbus defaults allow/request replacement with no queue. Keep
    // the old unique provider connected so cleanup must target that provider.
    let replacement = FakePortal::start(&address, Behavior::default()).await;
    let new_owner = replacement.connection.unique_name().unwrap().to_string();
    assert_ne!(original_owner, new_owner);
    let owner_reply = replacement
        .connection
        .call_method(
            Some(DBUS),
            DBUS_PATH,
            Some(DBUS),
            "GetNameOwner",
            &(SERVICE,),
        )
        .await
        .unwrap();
    assert_eq!(owner_reply.header().sender().unwrap().as_str(), DBUS);
    assert_eq!(
        owner_reply.body().deserialize::<String>().unwrap(),
        new_owner
    );
    assert!(!fake.connection.is_closed());
    // No status query/cancel/stop after replacement: only the existing actor
    // completion/portal change observations may wake production supervision.
    let cleanup = combined_drive(&mut parent, receipt.wait()).await.unwrap();
    raw.assert_revoked(); // receipt processing, without status/cancel rescue
    let reason = EndReason::Portal(PortalError::OwnerChanged);
    combined_cleanup(cleanup, reason, &fake);
    assert_eq!(session.status(), SessionStatus::Ended(reason));
    assert!(!session.is_remote_current());
    assert!(!parent.registered());
    assert_eq!(parent.release_commands(), 1);
    assert!(
        !fake.connection.is_closed(),
        "old provider was cleaned up, not disconnected by fixture"
    );
    let peers = take_remote_peers(&fake);
    assert_eq!(peers.len(), 1);
    for peer in peers {
        remote_eof(peer).await;
    }
    // The successor must never inherit this operation or its Close requests.
    assert_eq!(replacement.observed.calls.load(Ordering::Relaxed), 0);
    assert_eq!(replacement.observed.opens.load(Ordering::Relaxed), 0);
    assert_eq!(
        replacement.observed.request_closes.load(Ordering::Relaxed),
        0
    );
    assert_eq!(
        replacement.observed.session_closes.load(Ordering::Relaxed),
        0
    );
    assert!(replacement.observed.actual_parent.lock().unwrap().is_none());
    assert!(replacement
        .observed
        .request_paths
        .lock()
        .unwrap()
        .is_empty());
    assert!(replacement.observed.resources.lock().unwrap().is_empty());
    assert!(replacement.observed.remote_peers.lock().unwrap().is_empty());
    drop(session);
    replacement.close().await;
    fake.close().await;
    parent.finish();
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires owned private parent Xvfb/bus runner --parent-portal"]
async fn private_x11_parent_portal_session_lifecycle() {
    use crate::linux_portal_parent::combined_fixture::TestParentOwner;
    use gtk::prelude::ApplicationExt;

    // One registered application owns the sequential matrix; each case still
    // creates and closes its own original window, lease and dispatcher.
    // Both fixture entry points check isolation before touching GTK.
    tokio::time::timeout(Duration::from_secs(60), async {
        let application = TestParentOwner::application();
        combined_receipt_absence_and_no_grant(&application).await;
        eprintln!("combined original receipt phase/no-grant cases: passed");
        combined_ready_stop(&application, false).await;
        eprintln!("combined case ready_stop: passed");
        combined_ready_stop(&application, true).await;
        eprintln!("combined case abandoned_wait: passed");
        combined_unmap_pending_open(&application).await;
        eprintln!("combined case unmap_pending_open: passed");
        combined_remote_closed(&application).await;
        eprintln!("combined case remote_closed: passed");
        combined_unpolled_stop_drop(&application).await;
        eprintln!("combined case unpolled_stop_drop: passed");
        combined_owner_replacement(&application).await;
        eprintln!("combined case owner_replacement: passed");
        application.quit();
    })
    .await
    .expect("combined parent/portal matrix deadline");
}

#[tokio::test]
async fn authority_actor_abort_before_first_poll_revokes_before_completion_closes() {
    let (authority, _binding) = CaptureAuthority::pair();
    let (task, mut completion) =
        spawn_observed_actor_with_authority(std::future::pending(), Some(authority.clone()));
    assert!(authority.is_current());
    task.abort();
    completion.terminated().await;
    assert!(!authority.is_current());
    assert!(task.await.is_err());
}

#[tokio::test]
async fn authority_actor_outside_lock_panic_revokes_before_completion_closes() {
    let (authority, _binding) = CaptureAuthority::pair();
    let (task, mut completion) = spawn_observed_actor_with_authority(
        async { panic!("controlled outside-lock actor panic") },
        Some(authority.clone()),
    );
    let operation = OwnedScreenCast {
        authority: Some(authority.clone()),
        id: 1,
        cleanup_proof: CleanupProof::new(1),
        acquisition: Acquisition::Remote,
        shared: Arc::new(Mutex::new(Shared {
            changed: watch::channel(()).0,
            status: PortalStatus::Pending,
            revoked: false,
            remote: None,
        })),
        cancel: watch::channel(false).0,
        task: Some(task),
        completion: completion.clone(),
    };
    completion.terminated().await;
    assert!(!authority.is_current());
    // Only after proving fail-closed do we request the real retained join.
    assert_eq!(
        operation.retained_stop().wait().await,
        Ok(PortalJoinOutcome::ActorFailed)
    );
}

// Separate exact test process: each case intentionally quarantines one actual
// Session future. It must never share a process with the ordinary six cases.
#[test]
#[ignore = "requires isolated owned private Xvfb/bus runtime-custody runner"]
fn private_x11_parent_portal_session_runtime_custody() {
    use crate::linux_portal_parent::{
        combined_fixture::TestParentOwner, release_all_on_main_thread,
    };
    use crate::linux_portal_session::{begin_with_test_parent, reserve_test_session, CustodyState};
    use gtk::prelude::ApplicationExt;
    use std::io::{ErrorKind, Read};

    struct ConnectorWitness(Arc<AtomicUsize>);
    impl Drop for ConnectorWitness {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let application = TestParentOwner::application(); // actual isolation guard before GTK
    for case in ["unpolled", "acquisition", "remote-ready", "held-close"] {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let permit = reserve_test_session().unwrap(); // before parent dispatch/connect
        let (authority, _binding) = CaptureAuthority::pair();
        let (mut parent, lease) =
            TestParentOwner::begin_with_authority(&application, Some(authority.clone()));
        // Dispatch original GTK acquisition without polling the Session worker.
        parent.pump();
        assert!(parent.registered());
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        let fake = if matches!(case, "remote-ready" | "held-close") {
            Some(runtime.block_on(FakePortal::start_with_parent(
                &address,
                Behavior {
                    hold_close: case == "held-close",
                    ..Default::default()
                },
                parent.expected_parent().to_owned(),
            )))
        } else {
            None
        };
        let drops = Arc::new(AtomicUsize::new(0));
        let witness = ConnectorWitness(drops.clone());
        let (entered, mut connector_entered) = watch::channel(false);
        let session = {
            let _entered = runtime.enter();
            begin_with_test_parent(
                lease,
                async move {
                    let _witness = witness;
                    entered.send_replace(true);
                    if case == "acquisition" {
                        std::future::pending::<()>().await;
                    }
                    Ok(connect(&address).await)
                },
                permit,
            )
        };
        let custody = session.observe_custody();
        let receipt = session.observe_cleanup();
        if case == "acquisition" {
            runtime.block_on(combined_drive(&mut parent, async {
                connector_entered
                    .wait_for(|entered| *entered)
                    .await
                    .unwrap();
            }));
        } else if matches!(case, "remote-ready" | "held-close") {
            runtime.block_on(combined_drive(&mut parent, combined_ready(&session)));
            let fake = fake.as_ref().unwrap();
            assert_eq!(
                fake.observed.actual_parent.lock().unwrap().as_deref(),
                Some(parent.expected_parent())
            );
            assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
            if case == "held-close" {
                session.cancel();
                runtime.block_on(combined_drive(
                    &mut parent,
                    fake.observed.entered.notified(),
                ));
                // cancel already dropped the actual FD; only lease/join/parent
                // and connection remain in custody at the held-Close boundary.
                runtime.block_on(async {
                    let peers = take_remote_peers(fake);
                    assert_eq!(peers.len(), 1);
                    for peer in peers {
                        remote_eof(peer).await;
                    }
                });
            }
        }
        assert_eq!(custody.snapshot(), CustodyState::Pending);
        assert!(receipt.snapshot().is_none());
        assert_eq!(parent.release_commands(), 0);
        assert!(parent.registered());
        if case != "held-close" {
            assert!(authority.is_current());
        }
        assert_eq!(
            drops.load(Ordering::SeqCst),
            usize::from(matches!(case, "remote-ready" | "held-close"))
        );
        drop(runtime); // no status/cancel call can rescue missing Drop revocation
        assert!(!authority.is_current());
        assert_eq!(custody.snapshot(), CustodyState::Abandoned);
        assert!(matches!(receipt.snapshot(), Some(Err(_))));
        assert_eq!(
            receipt.original_cleanup_status(),
            crate::linux_portal_session::OriginalCleanupStatus::Unconfirmed
        );
        parent.pump();
        assert_eq!(
            parent.release_commands(),
            0,
            "Session Drop must not release original parent"
        );
        assert!(parent.registered());
        assert_eq!(
            drops.load(Ordering::SeqCst),
            usize::from(matches!(case, "remote-ready" | "held-close"))
        );
        if case == "remote-ready" {
            // Keep this peer a standard socket: its assertion runs after the
            // original runtime is gone and must not register with a reactor.
            let mut peers =
                std::mem::take(&mut *fake.as_ref().unwrap().observed.remote_peers.lock().unwrap());
            assert_eq!(peers.len(), 1);
            let mut peer = peers.pop().unwrap();
            peer.set_nonblocking(true).unwrap();
            let mut byte = [0];
            assert_eq!(
                peer.read(&mut byte).unwrap_err().kind(),
                ErrorKind::WouldBlock,
                "actual original FD remains in the abandoned remote wrapper"
            );
        }
        // Only this exact isolated process owns the GTK registry. Explicit test
        // teardown is distinct from production cleanup; no success receipt made.
        release_all_on_main_thread().unwrap();
        parent.finish();
        drop(session);
        if let Some(fake) = fake {
            assert!(fake.task.is_finished());
            let cleanup = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            cleanup.block_on(async {
                let terminated = fake
                    .task
                    .await
                    .expect_err("original service runtime was destroyed");
                assert!(
                    terminated.is_cancelled(),
                    "runtime teardown must not conceal provider panic"
                );
                // Await only the already terminated task; never claim a new
                // runtime can revive this connection's old actors.
                drop(fake.connection);
            });
        }
        println!("\nsession-custody-case-complete:{case}");
    }
    application.quit();
}

// Each runtime-loss case deliberately retains real resources. Separate process
// from every old matrix; only this fixture owns the GTK registry.
#[cfg(feature = "fd-import-fixture")]
#[test]
#[ignore = "requires isolated owned Xvfb/bus plus exact fd-import fixture binary"]
fn private_x11_parent_portal_child_handoff() {
    use crate::linux_child_lifetime::{CleanupReceipt, State as ChildState};
    use crate::linux_portal_parent::{
        combined_fixture::TestParentOwner, release_all_on_main_thread,
    };
    use crate::linux_portal_session::{child, reserve_test_session, CustodyState};
    use gtk::prelude::ApplicationExt;
    use std::io::{ErrorKind, Read};
    use std::path::PathBuf;
    use tokio::io::AsyncReadExt;

    let executable =
        PathBuf::from(std::env::var_os("LANVOX_FD_IMPORT_FIXTURE_BIN").expect("explicit helper"));
    assert!(executable.is_absolute());
    let metadata = std::fs::symlink_metadata(&executable).unwrap();
    assert!(metadata.is_file() && !metadata.file_type().is_symlink());
    let missing = executable.with_extension("deliberately-missing-handoff-fixture");
    assert!(!missing.exists());
    let application = TestParentOwner::application(); // own runner guards before GTK
    assert_eq!(child::admitted_sessions(), 0);
    let mut retained = 0;
    for case in [
        "explicit-stop",
        "spawn-rollback",
        "runtime-before-take",
        "runtime-after-take",
        "ambiguous-wait",
    ] {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let permit = reserve_test_session().unwrap(); // BEFORE dispatch/connect
        assert_eq!(child::admitted_sessions(), retained + 1);
        let (authority, _binding) = CaptureAuthority::pair();
        let (mut parent, lease) =
            TestParentOwner::begin_with_authority(&application, Some(authority.clone()));
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        let fake = runtime.block_on(FakePortal::start_with_parent(
            &address,
            Behavior {
                hold_close: true,
                ..Default::default()
            },
            parent.expected_parent().to_owned(),
        ));
        let session = {
            let _entered = runtime.enter();
            child::begin(
                lease,
                async move { Ok(connect(&address).await) },
                permit,
                if case == "spawn-rollback" {
                    missing.clone()
                } else {
                    executable.clone()
                },
                if case == "ambiguous-wait" {
                    crate::linux_child_lifetime::TestFault::StealExactWait
                } else {
                    crate::linux_child_lifetime::TestFault::None
                },
            )
        };
        let custody = session.observe_custody();
        let mut receipt = session.observe_cleanup();
        let mut observation = runtime.block_on(combined_drive(&mut parent, async {
            loop {
                if let Some(child) = session.child() {
                    break child;
                }
                assert!(
                    receipt.snapshot().is_none(),
                    "unexpected pre-child rollback"
                );
                tokio::task::yield_now().await;
            }
        }));
        let mut retained_peer = None;
        if case != "spawn-rollback" {
            runtime.block_on(combined_drive(&mut parent, async {
                loop {
                    match session.startup() {
                        child::Startup::Queued => break,
                        child::Startup::NotStarted => tokio::task::yield_now().await,
                        other => panic!("actual import failed: {other:?}"),
                    }
                }
            }));
            let mut peers = runtime.block_on(async { take_remote_peers(&fake) });
            assert_eq!(peers.len(), 1);
            let mut peer = peers.pop().unwrap();
            runtime.block_on(combined_drive(&mut parent, async {
                let mut token = [0; 3];
                peer.read_exact(&mut token).await.unwrap();
                assert_eq!(
                    &token, b"CAP",
                    "actual portal-returned capability reached child"
                );
            }));
            retained_peer = Some(peer.into_std().unwrap());
            assert!(authority.is_current());
            assert_eq!(observation.snapshot(), ChildState::Running);
            assert_eq!(fake.observed.session_closes.load(Ordering::Relaxed), 0);
        }
        assert_eq!(
            fake.observed.actual_parent.lock().unwrap().as_deref(),
            Some(parent.expected_parent())
        );
        assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
        assert!(parent.registered());
        assert_eq!(parent.release_commands(), 0);

        if case != "runtime-before-take" && case != "ambiguous-wait" {
            if case != "spawn-rollback" {
                session.cancel();
            }
            runtime.block_on(combined_drive(
                &mut parent,
                fake.observed.entered.notified(),
            ));
            let state = observation.snapshot();
            let ChildState::Finished {
                child: actual,
                cleanup: CleanupReceipt::ReturnedOk,
            } = state
            else {
                panic!("held Close requires actual finished wait before local cleanup: {state:?}");
            };
            if case == "spawn-rollback" {
                assert!(!actual.spawned && !actual.reaped());
            } else {
                assert!(actual.spawned && actual.reaped());
            }
            assert!(!authority.is_current());
            assert_eq!(parent.release_commands(), 0);
            assert!(parent.registered());
            assert!(receipt.snapshot().is_none());
            // Remote.cancel already drops original FD; child has actually reaped.
            runtime.block_on(combined_drive(&mut parent, async {
                if let Some(peer) = retained_peer.take() {
                    remote_eof(tokio::net::UnixStream::from_std(peer).unwrap()).await;
                } else {
                    let peers = take_remote_peers(&fake);
                    assert_eq!(peers.len(), 1);
                    for peer in peers {
                        remote_eof(peer).await;
                    }
                }
            }));
        }

        if matches!(case, "explicit-stop" | "spawn-rollback") {
            fake.observed.release.send_replace(true);
            let result = runtime
                .block_on(combined_drive(&mut parent, receipt.wait()))
                .unwrap();
            assert!(matches!(
                result.child,
                Some(ChildState::Finished {
                    cleanup: CleanupReceipt::ReturnedOk,
                    ..
                })
            ));
            if case == "explicit-stop" {
                assert_eq!(result.startup, child::Startup::Queued);
            } else {
                assert_ne!(result.startup, child::Startup::Queued);
            }
            let cleanup = result
                .cleanup
                .expect("actual asynchronous cleanup returned");
            let expected_reason = if case == "explicit-stop" {
                crate::linux_portal_session::EndReason::Cancelled
            } else {
                crate::linux_portal_session::EndReason::SupervisorFailed
            };
            combined_cleanup(cleanup, expected_reason, &fake);
            assert_eq!(
                session.original_cleanup_status(),
                crate::linux_portal_session::OriginalCleanupStatus::OriginalLifecycleComplete
            );
            assert_eq!(custody.snapshot(), CustodyState::Completed);
            assert_eq!(parent.release_commands(), 1);
            assert!(!parent.registered());
            assert_eq!(child::admitted_sessions(), retained);
            runtime.block_on(fake.close());
            parent.finish();
            drop(session);
            drop(runtime);
        } else if case == "ambiguous-wait" {
            // Release the exact helper's exchange after CAP and the original
            // ownership assertions. Its competing wait does not run Plan's
            // deadline loop; do not depend on the 7s hold-received sleep here.
            let peer = retained_peer.take().unwrap();
            let mut peer =
                runtime.block_on(async { tokio::net::UnixStream::from_std(peer).unwrap() });
            runtime.block_on(combined_drive(&mut parent, async {
                use tokio::io::AsyncWriteExt;
                peer.write_all(b"ACK").await.unwrap();
            }));
            retained_peer = Some(peer.into_std().unwrap());
            let result = runtime
                .block_on(combined_drive(&mut parent, receipt.wait()))
                .unwrap();
            let ChildState::Finished {
                child: actual,
                cleanup,
            } = observation.snapshot()
            else {
                panic!(
                    "actual child owner did not finish: {:?}",
                    observation.snapshot()
                );
            };
            assert!(actual.spawned && !actual.reaped());
            assert_eq!(actual.wait_error, Some(libc::ECHILD));
            assert!(!actual.kill_attempted);
            assert_eq!(cleanup, CleanupReceipt::Quarantined);
            assert!(matches!(
                result.child,
                Some(ChildState::Finished {
                    cleanup: CleanupReceipt::Quarantined,
                    ..
                })
            ));
            assert_eq!(result.startup, child::Startup::Queued);
            assert!(
                result.cleanup.is_none(),
                "unconfirmed wait cannot start portal cleanup"
            );
            assert_eq!(
                session.original_cleanup_status(),
                crate::linux_portal_session::OriginalCleanupStatus::Unconfirmed
            );
            assert_eq!(custody.snapshot(), CustodyState::Completed);
            assert!(!authority.is_current());
            assert!(parent.registered());
            assert_eq!(parent.release_commands(), 0);
            assert_eq!(fake.observed.session_closes.load(Ordering::Relaxed), 0);
            assert_eq!(child::admitted_sessions(), retained + 1);
            let mut peer = retained_peer.take().unwrap();
            peer.set_nonblocking(true).unwrap();
            assert_eq!(
                Read::read(&mut peer, &mut [0; 1]).unwrap_err().kind(),
                ErrorKind::WouldBlock,
                "unconfirmed child wait retains original portal FD"
            );
            // The fixture explicitly dismantles GTK/runtime state. It does not
            // publish SessionCleanup or release the quarantined SessionPermit.
            drop(session);
            release_all_on_main_thread().unwrap();
            parent.finish();
            runtime.block_on(fake.close());
            drop(runtime);
        } else {
            assert_eq!(custody.snapshot(), CustodyState::Pending);
            drop(runtime); // no status/cancel rescue for the before-take case
            assert!(!authority.is_current());
            assert_eq!(custody.snapshot(), CustodyState::Abandoned);
            assert!(matches!(receipt.snapshot(), Some(Err(_))));
            assert_eq!(
                session.original_cleanup_status(),
                crate::linux_portal_session::OriginalCleanupStatus::Unconfirmed
            );
            let cleanup_runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let state = cleanup_runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(4), observation.finished())
                    .await
                    .unwrap()
            });
            assert!(
                matches!(state, ChildState::Finished { child: actual, cleanup: CleanupReceipt::ReturnedOk } if actual.reaped())
            );
            parent.pump();
            assert!(parent.registered());
            assert_eq!(parent.release_commands(), 0);
            if case == "runtime-before-take" {
                let mut peer = retained_peer.take().unwrap();
                peer.set_nonblocking(true).unwrap();
                assert_eq!(
                    Read::read(&mut peer, &mut [0; 1]).unwrap_err().kind(),
                    ErrorKind::WouldBlock,
                    "actual reaped child does not close original remote kept in escrow"
                );
            }
            retained += 1;
            assert_eq!(child::admitted_sessions(), retained);
            // Explicit test-only teardown; never manufacture Session cleanup.
            release_all_on_main_thread().unwrap();
            parent.finish();
            drop(session);
            cleanup_runtime.block_on(async {
                assert!(fake
                    .task
                    .await
                    .expect_err("original runtime gone")
                    .is_cancelled());
                drop(fake.connection);
            });
        }
        println!("\nportal-child-case-complete:{case}");
    }
    application.quit();
}

// C8e uses the actual Session child branch. This gate runs in its own owned
// privatebus/Xvfb process, separately from the existing native-free matrices.
#[cfg(feature = "native-init-fixture")]
mod native_init_support {
    use super::*;
    use crate::linux_native_control::{record, try_command, Kind};
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::num::NonZeroU64;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    pub(super) fn checked_path(name: &str, file: bool) -> PathBuf {
        let path = PathBuf::from(std::env::var_os(name).expect("explicit native fixture path"));
        assert!(path.is_absolute());
        assert_eq!(
            path.canonicalize().unwrap(),
            path,
            "canonical trusted fixture path"
        );
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        assert!(!metadata.file_type().is_symlink());
        assert_eq!(metadata.is_file(), file);
        if !file {
            assert!(metadata.is_dir());
        }
        path
    }

    pub(super) fn new_file(path: &Path) -> File {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap()
    }

    pub(super) fn bounded_log(path: &Path) {
        assert!(
            std::fs::metadata(path).unwrap().len() <= 32_768,
            "bounded diagnostic stderr"
        );
    }

    fn bytes(kind: Kind) -> [u8; 32] {
        // Exact correlation from the actual Session diagnostic branch.
        record(
            NonZeroU64::new(7).unwrap(),
            NonZeroU64::new(11).unwrap(),
            kind,
        )
    }

    pub(super) fn send(channel: &OwnedFd, kind: Kind) {
        crate::linux_native_control::event(channel, &bytes(kind)).unwrap();
    }

    pub(super) async fn receive(channel: &OwnedFd, kind: Kind) {
        let expected = bytes(kind);
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match try_command(channel, &expected) {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => panic!("native control event failed: {error}"),
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("native event absolute deadline");
    }

    /// Runs under combined_drive: GTK stays on its original thread and keeps
    /// pumping while the independently owned snapshot subprocess is awaited.
    pub(super) async fn snapshot(
        script: &Path,
        source_sha: &str,
        evidence: &Path,
        case: &str,
        phase: &str,
        pid: u32,
        barrier: tokio::time::Instant,
    ) -> serde_json::Value {
        let output = evidence.join(format!("{case}-{phase}.json"));
        let stderr_path = evidence.join(format!("{case}-{phase}-snapshot-stderr.log"));
        assert!(!output.exists()); // Shared Python utility creates it exclusively.
        let mut command = tokio::process::Command::new("python3");
        command
            .args(["-B"])
            .arg(script)
            .arg("--linux-ci-tools-ready")
            .arg("--pid")
            .arg(pid.to_string())
            .arg("--source-sha256")
            .arg(source_sha)
            .arg("--output")
            .arg(&output)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(new_file(&stderr_path)))
            .kill_on_drop(true);
        let mut child = command.spawn().expect("owned snapshot subprocess");
        drop(command);
        let waited =
            tokio::time::timeout_at(barrier + Duration::from_millis(1_500), child.wait()).await;
        let status = match waited {
            Ok(Ok(status)) => status,
            failure => {
                // No Call/Exit command is sent on any failure. Try an explicit
                // kill and actual wait; absence of wait evidence fails the gate.
                // Outer owned runner is the final descendant/reaping fallback.
                let killed = child.start_kill();
                let reaped = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
                bounded_log(&stderr_path);
                assert!(
                    matches!(reaped, Ok(Ok(_))),
                    "snapshot actual wait after failure"
                );
                panic!("snapshot failed before command: {failure:?}; kill attempt={killed:?}");
            }
        };
        bounded_log(&stderr_path);
        assert!(
            status.success(),
            "snapshot status must succeed before command"
        );
        assert!(
            tokio::time::Instant::now() < barrier + Duration::from_millis(1_500),
            "snapshot total budget"
        );
        assert_eq!(output.canonicalize().unwrap(), output);
        let metadata = std::fs::symlink_metadata(&output).unwrap();
        assert!(metadata.is_file() && !metadata.file_type().is_symlink());
        assert!(metadata.len() <= 128 * 1024);
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
        assert_eq!(manifest["source_sha256"].as_str(), Some(source_sha));
        assert_eq!(manifest["process_identity_stable"], true);
        assert_eq!(manifest["production_approved"], false);
        assert!(manifest["libraries"]
            .as_array()
            .is_some_and(|items| !items.is_empty()));
        manifest
    }

    // Native protocol may send bounded initialization bytes to the artificial
    // peer. Do not misinterpret them as pixels/CAP or require a zero-byte stream.
    pub(super) fn peer_still_open(peer: &tokio::net::UnixStream, total: &mut usize) {
        let mut bytes = [0; 4096];
        loop {
            match peer.try_read(&mut bytes) {
                Ok(0) => panic!("parent's original portal FD closed before cleanup"),
                Ok(count) => {
                    *total += count;
                    assert!(*total <= 1024 * 1024);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                Err(error) => panic!("native peer read failed: {error}"),
            }
        }
    }

    pub(super) async fn peer_eof(mut peer: tokio::net::UnixStream, mut total: usize) {
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut bytes = [0; 4096];
            loop {
                let count = peer.read(&mut bytes).await.unwrap();
                if count == 0 {
                    return;
                }
                total += count;
                assert!(
                    total <= 1024 * 1024,
                    "native peer initialization byte bound"
                );
            }
        })
        .await
        .expect("actual peer EOF after remote cancel and child wait");
    }
}

#[cfg(feature = "native-init-fixture")]
#[test]
#[ignore = "requires isolated owned Xvfb/bus and exact native-feature helper/test identity"]
fn private_x11_parent_portal_native_init() {
    use crate::linux_child_lifetime::{Cause, CleanupReceipt, State as ChildState};
    use crate::linux_native_control::{validate_socket, Kind};
    use crate::linux_portal_parent::combined_fixture::TestParentOwner;
    use crate::linux_portal_session::{child, reserve_test_session, CustodyState, EndReason};
    use gtk::prelude::ApplicationExt;
    use native_init_support as native;
    use rustix::net::{socketpair, AddressFamily, SocketFlags, SocketType};
    use std::sync::mpsc::{sync_channel, TryRecvError};

    assert_eq!(std::env::var("CI").unwrap(), "true");
    let executable = native::checked_path("LANVOX_NATIVE_INIT_FIXTURE_BIN", true);
    let script = native::checked_path("LANVOX_NATIVE_IDENTITY_SCRIPT", true);
    let config_file = native::checked_path("LANVOX_NATIVE_INIT_CONFIG", true);
    let evidence = native::checked_path("LANVOX_NATIVE_INIT_EVIDENCE", false);
    let home = native::checked_path("HOME", false);
    let runtime_path = native::checked_path("XDG_RUNTIME_DIR", false);
    let config_home = native::checked_path("XDG_CONFIG_HOME", false);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .canonicalize()
        .unwrap();
    assert_eq!(
        script,
        root.join("scripts/pipewire-qualification/snapshot-native.py")
    );
    assert!(evidence.starts_with(root.join(".packaging")));
    let source_sha = std::env::var("LANVOX_NATIVE_IDENTITY_SOURCE_SHA256").unwrap();
    assert_eq!(source_sha.len(), 64);
    assert!(source_sha.bytes().all(|value| value.is_ascii_hexdigit()));
    let application = TestParentOwner::application(); // Own isolation guard before GTK.
    assert_eq!(child::admitted_sessions(), 0);

    for (case, early, expected_code) in [
        ("missing-protocol", true, 84),
        ("object-disconnect", false, 0),
    ] {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let permit = reserve_test_session().unwrap(); // BEFORE parent dispatch/connect.
        let (authority, _binding) = CaptureAuthority::pair();
        let (mut parent, lease) =
            TestParentOwner::begin_with_authority(&application, Some(authority.clone()));
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        let fake = runtime.block_on(FakePortal::start_with_parent(
            &address,
            Behavior {
                hold_close: true,
                ..Default::default()
            },
            parent.expected_parent().to_owned(),
        ));
        let (control, child_control) = socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .unwrap();
        validate_socket(&control, SocketType::SEQPACKET).unwrap();
        let (announce, announced) = sync_channel(1);
        let stderr_path = evidence.join(format!("{case}-stderr.log"));
        let session = {
            let _entered = runtime.enter();
            child::begin_native(
                lease,
                async move { Ok(connect(&address).await) },
                permit,
                child::NativeLaunch {
                    executable: executable.clone(),
                    control: child_control,
                    home: home.clone(),
                    runtime: runtime_path.clone(),
                    config_home: config_home.clone(),
                    config_file: config_file.clone(),
                    early,
                    announce,
                    stderr: native::new_file(&stderr_path),
                },
            )
        };
        let custody = session.observe_custody();
        let mut receipt = session.observe_cleanup();
        let (pid, observation) = runtime.block_on(combined_drive(&mut parent, async {
            let pid = loop {
                match announced.try_recv() {
                    Ok(pid) => break pid,
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => panic!("actual child announce missing"),
                }
                assert!(receipt.snapshot().is_none(), "unexpected startup rollback");
                tokio::time::sleep(Duration::from_millis(1)).await;
            };
            loop {
                match session.startup() {
                    child::Startup::Queued => break,
                    child::Startup::NotStarted => {}
                    other => panic!("actual native import failed: {other:?}"),
                }
                assert!(receipt.snapshot().is_none());
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            (pid, session.child().expect("actual child observation"))
        }));
        assert!(pid > 1 && pid != std::process::id());
        let mut peers = runtime.block_on(async { take_remote_peers(&fake) });
        assert_eq!(peers.len(), 1);
        let peer = peers.pop().unwrap();
        let mut peer_bytes = 0;
        let before = runtime.block_on(combined_drive(&mut parent, async {
            native::receive(&control, Kind::ContextReady).await;
            let barrier = tokio::time::Instant::now();
            assert_eq!(observation.snapshot(), ChildState::Running);
            assert!(authority.is_current());
            assert_eq!(child::admitted_sessions(), 1);
            assert_eq!(fake.observed.session_closes.load(Ordering::Relaxed), 0);
            native::peer_still_open(&peer, &mut peer_bytes);
            native::snapshot(
                &script,
                &source_sha,
                &evidence,
                case,
                "before",
                pid,
                barrier,
            )
            .await
        }));
        native::send(&control, Kind::Call); // Snapshot failure cannot reach here.
        if !early {
            let after = runtime.block_on(combined_drive(&mut parent, async {
                native::receive(&control, Kind::Connected).await;
                assert_eq!(observation.snapshot(), ChildState::Running);
                assert!(authority.is_current());
                native::send(&control, Kind::Disconnect);
                native::receive(&control, Kind::Disconnected).await;
                let barrier = tokio::time::Instant::now();
                assert_eq!(observation.snapshot(), ChildState::Running);
                assert!(authority.is_current());
                // Native disconnect cannot close the original parent's copy.
                native::peer_still_open(&peer, &mut peer_bytes);
                native::snapshot(&script, &source_sha, &evidence, case, "after", pid, barrier).await
            }));
            assert_eq!(
                before["libraries"], after["libraries"],
                "same actual loaded native identity at both barriers"
            );
            native::send(&control, Kind::Exit);
        }
        // No cancel/status rescue: helper exits through actual native boundary.
        runtime.block_on(combined_drive(
            &mut parent,
            fake.observed.entered.notified(),
        ));
        let ChildState::Finished {
            child: actual,
            cleanup: CleanupReceipt::ReturnedOk,
        } = observation.snapshot()
        else {
            panic!(
                "actual child wait must precede held portal cleanup: {:?}",
                observation.snapshot()
            );
        };
        assert!(actual.spawned && actual.reaped());
        assert_eq!(actual.cause, Cause::Exited);
        assert_eq!(
            actual.exit.and_then(|status| status.code()),
            Some(expected_code)
        );
        assert_eq!(actual.wait_error, None);
        assert!(!actual.kill_attempted && !actual.kill_succeeded);
        assert!(!authority.is_current());
        assert_eq!(custody.snapshot(), CustodyState::Pending);
        assert!(receipt.snapshot().is_none());
        assert!(parent.registered());
        assert_eq!(parent.release_commands(), 0);
        assert_eq!(child::admitted_sessions(), 1);
        assert_eq!(fake.observed.opens.load(Ordering::Relaxed), 1);
        assert_eq!(
            fake.observed.actual_parent.lock().unwrap().as_deref(),
            Some(parent.expected_parent())
        );
        // Cancel on the actual remote has now dropped original FD, and engine
        // already reaped native child. Drain bounded protocol bytes to real EOF.
        runtime.block_on(combined_drive(
            &mut parent,
            native::peer_eof(peer, peer_bytes),
        ));
        // Writer emits only nonempty fixed records. Require terminal EOF rather
        // than accepting an arbitrary parser error that could hide extra events.
        assert_eq!(
            crate::linux_native_control::try_command(
                &control,
                &crate::linux_native_control::record(
                    std::num::NonZeroU64::new(7).unwrap(),
                    std::num::NonZeroU64::new(11).unwrap(),
                    Kind::Connected
                )
            )
            .unwrap_err()
            .kind(),
            std::io::ErrorKind::UnexpectedEof
        );
        fake.observed.release.send_replace(true);
        let result = runtime
            .block_on(combined_drive(&mut parent, receipt.wait()))
            .unwrap();
        assert_eq!(result.startup, child::Startup::Queued);
        assert_eq!(
            result.child,
            Some(ChildState::Finished {
                child: actual,
                cleanup: CleanupReceipt::ReturnedOk
            })
        );
        combined_cleanup(
            result.cleanup.expect("actual asynchronous cleanup"),
            EndReason::SupervisorFailed,
            &fake,
        );
        assert_eq!(custody.snapshot(), CustodyState::Completed);
        assert_eq!(parent.release_commands(), 1);
        assert!(!parent.registered());
        assert_eq!(child::admitted_sessions(), 0);
        native::bounded_log(&stderr_path);
        runtime.block_on(fake.close());
        parent.finish();
        drop(session);
        drop(runtime);
        println!("\nnative-init-case-complete:{case}");
    }
    application.quit();
}

#[cfg(feature = "native-stream-fixture")]
include!("linux_portal_raw_stream_test.rs");

#[cfg(all(target_os = "linux", feature = "native-frame-fixture"))]
include!("linux_portal_owned_frame_test.rs");

#[cfg(feature = "native-frame-fixture")]
include!("production_live_qualification_test.rs");

#[cfg(feature = "native-frame-fixture")]
include!("production_fault_qualification_test.rs");

#[cfg(feature = "native-frame-fixture")]
include!("production_inflight_qualification_test.rs");

#[cfg(feature = "native-frame-fixture")]
include!("linux_screen_share_original_test.rs");

#[cfg(feature = "native-frame-fixture")]
include!("linux_screen_share_success_test.rs");

#[cfg(all(test, feature = "native-frame-fixture"))]
include!("production_noarm_qualification_test.rs");

#[cfg(all(test, feature = "native-frame-fixture"))]
include!("production_stop_contention_qualification_test.rs");
