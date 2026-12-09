#[cfg(target_os = "android")]
use tauri::Manager;
use tauri::{plugin::TauriPlugin, Runtime};

#[cfg(target_os = "android")]
struct NativeBridge<R: Runtime>(tauri::plugin::PluginHandle<R>);

#[cfg(target_os = "android")]
#[derive(Default)]
struct Ipv6ProbeTask(std::sync::Mutex<Option<tauri::async_runtime::JoinHandle<()>>>);

#[cfg(target_os = "android")]
#[derive(serde::Deserialize)]
struct NativeIpv6Probe {
    addresses: Vec<String>,
}

#[cfg(target_os = "android")]
async fn monitor_ipv6<R: Runtime>(app: tauri::AppHandle<R>) {
    use std::time::Duration;

    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_error = None;
    loop {
        interval.tick().await;
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            app.state::<NativeBridge<R>>()
                .0
                .run_mobile_plugin_async::<NativeIpv6Probe>("probeIpv6", serde_json::json!({})),
        )
        .await
        .map_err(|_| "Android active-network IPv6 probe timed out".to_string())
        .and_then(|result| result.map_err(|error| error.to_string()))
        .and_then(|probe| {
            probe
                .addresses
                .iter()
                .map(|address| address.parse::<std::net::Ipv6Addr>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "Android active-network IPv6 probe returned an invalid address".into())
        });
        match result {
            Ok(addresses) => {
                // An empty successful active-network snapshot is authoritative:
                // do not replace it with addresses from inactive cellular/IMS.
                lanvox_net::set_platform_ipv6_addresses(addresses);
                last_error = None;
            }
            Err(error) => {
                lanvox_net::clear_platform_ipv6_addresses();
                if last_error.as_ref() != Some(&error) {
                    if let Some(state) = app.try_state::<super::AppState>() {
                        state.engine.record_network_warning(format!(
                            "Android active-network IPv6 discovery failed; using native interface fallback: {error}"
                        ));
                    }
                    last_error = Some(error);
                }
            }
        }
        if let Some(state) = app.try_state::<super::AppState>() {
            state.engine.probe_ipv6_capabilities().await;
        }
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("lanvox-native")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            _app.manage(NativeBridge(
                _api.register_android_plugin("com.ygvlive.lanvox", "LanVoxPlugin")?,
            ));
            #[cfg(target_os = "android")]
            _app.manage(Ipv6ProbeTask::default());
            Ok(())
        })
        .on_event(|_app, _event| {
            #[cfg(target_os = "android")]
            match _event {
                tauri::RunEvent::Ready => {
                    let task = _app.state::<Ipv6ProbeTask>();
                    let mut task = task.0.lock().unwrap();
                    if task.is_none() {
                        *task = Some(tauri::async_runtime::spawn(monitor_ipv6(_app.clone())));
                    }
                }
                tauri::RunEvent::Exit => {
                    if let Some(task) = _app.state::<Ipv6ProbeTask>().0.lock().unwrap().take() {
                        task.abort();
                    }
                    lanvox_net::clear_platform_ipv6_addresses();
                }
                _ => {}
            }
        })
        .build()
}

#[tauri::command]
pub async fn set_mobile_theme<R: Runtime>(
    app: tauri::AppHandle<R>,
    dark: bool,
) -> Result<(), String> {
    let _ = (&app, dark);
    #[cfg(target_os = "android")]
    {
        let _: serde_json::Value = app
            .state::<NativeBridge<R>>()
            .0
            .run_mobile_plugin_async("setTheme", serde_json::json!({ "dark": dark }))
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(target_os = "android")]
fn vault_error(error: tauri::plugin::mobile::PluginInvokeError) -> String {
    use tauri::plugin::mobile::PluginInvokeError;
    match error {
        PluginInvokeError::InvokeRejected(response) => match response.code.as_deref() {
            Some(
                code @ ("vault_invalid_record"
                | "vault_corrupt"
                | "vault_key_unavailable"
                | "vault_io"
                | "vault_unavailable"),
            ) => code.into(),
            _ => "vault_unavailable".into(),
        },
        PluginInvokeError::CannotDeserializeResponse(_) => "vault_corrupt".into(),
        PluginInvokeError::CannotSerializePayload(_) => "vault_invalid_record".into(),
        _ => "vault_unavailable".into(),
    }
}

// Desktop platforms have their own backend. Keep a deterministic unsupported
// result here for callers without an Android bridge.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub async fn read_docker_credential<R: Runtime>(
    _app: &tauri::AppHandle<R>,
) -> Result<Option<crate::credential_vault::StoredDockerCredential>, String> {
    #[cfg(target_os = "android")]
    {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct NativeCredential {
            // Value makes this field required; a missing Option field would
            // otherwise silently deserialize a malformed response as empty.
            credential: serde_json::Value,
        }
        let bridge = _app
            .try_state::<NativeBridge<R>>()
            .ok_or("vault_unavailable")?;
        let response: NativeCredential = bridge
            .0
            .run_mobile_plugin_async("readDockerCredential", serde_json::json!({}))
            .await
            .map_err(vault_error)?;
        if response.credential.is_null() {
            return Ok(None);
        }
        let record: crate::credential_vault::StoredDockerCredential =
            serde_json::from_value(response.credential).map_err(|_| "vault_corrupt")?;
        record.validate().map_err(|_| "vault_corrupt")?;
        Ok(Some(record))
    }
    #[cfg(not(target_os = "android"))]
    Err("vault_unavailable".into())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub async fn write_docker_credential<R: Runtime>(
    _app: &tauri::AppHandle<R>,
    _record: &crate::credential_vault::StoredDockerCredential,
) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        _record.validate_for_write()?;
        let bridge = _app
            .try_state::<NativeBridge<R>>()
            .ok_or("vault_unavailable")?;
        // No timeout: the owning actor must wait for Kotlin completion before
        // processing the next write/delete, even if the IPC caller goes away.
        let _: serde_json::Value = bridge
            .0
            .run_mobile_plugin_async(
                "writeDockerCredential",
                serde_json::json!({"credential": _record}),
            )
            .await
            .map_err(vault_error)?;
        Ok(())
    }
    #[cfg(not(target_os = "android"))]
    Err("vault_unavailable".into())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub async fn delete_docker_credential<R: Runtime>(
    _app: &tauri::AppHandle<R>,
) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        let bridge = _app
            .try_state::<NativeBridge<R>>()
            .ok_or("vault_unavailable")?;
        let _: serde_json::Value = bridge
            .0
            .run_mobile_plugin_async("deleteDockerCredential", serde_json::json!({}))
            .await
            .map_err(vault_error)?;
        Ok(())
    }
    #[cfg(not(target_os = "android"))]
    Err("vault_unavailable".into())
}

#[cfg(target_os = "android")]
pub(crate) fn voice_supervisor(
    app: &tauri::AppHandle,
    engine: std::sync::Arc<lanvox_core::LanVoxEngine>,
) -> std::sync::Arc<crate::mobile_voice::MobileVoiceSupervisor> {
    use crate::mobile_voice::{EngineVoiceBackend, MobileVoiceSupervisor};
    use std::sync::{Arc, OnceLock, Weak};
    // Tauri retains mobile channels. Create one at process setup and capture Weak.
    let owner: Arc<OnceLock<Weak<MobileVoiceSupervisor>>> = Arc::default();
    let callback = owner.clone();
    let channel = tauri::ipc::Channel::<serde_json::Value>::new(move |body| {
        if let Some(owner) = callback.get().and_then(Weak::upgrade) {
            owner.native_body(body);
        }
        Ok(())
    });
    let native = Arc::new(AndroidVoice {
        handle: app.state::<NativeBridge<tauri::Wry>>().0.clone(),
        channel,
    });
    let supervisor = MobileVoiceSupervisor::new(Arc::new(EngineVoiceBackend(engine)), native);
    let _ = owner.set(Arc::downgrade(&supervisor));
    supervisor
}

#[cfg(target_os = "android")]
struct AndroidVoice {
    handle: tauri::plugin::PluginHandle<tauri::Wry>,
    channel: tauri::ipc::Channel<serde_json::Value>,
}

#[cfg(target_os = "android")]
impl crate::mobile_voice::NativeVoice for AndroidVoice {
    fn prepare(
        &self,
        id: crate::mobile_voice::NativeVoiceId,
    ) -> crate::mobile_voice::Task<'_, Result<(), String>> {
        Box::pin(async move {
            #[derive(serde::Serialize)]
            struct Binding<'a> {
                channel: &'a tauri::ipc::Channel<serde_json::Value>,
            }
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Bound {
                bound: bool,
            }
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Ready {
                generation: String,
                operation: String,
                ready: bool,
            }
            // Binding is idempotent across operations and uses the same channel.
            let bound: Bound = self
                .handle
                .run_mobile_plugin_async(
                    "bindVoiceLifecycle",
                    Binding {
                        channel: &self.channel,
                    },
                )
                .await
                .map_err(|_| "voice_native_unavailable")?;
            if !bound.bound {
                return Err("voice_native_unavailable".into());
            }
            let ready: Ready = self
                .handle
                .run_mobile_plugin_async("prepareVoice", &id)
                .await
                .map_err(|_| "voice_native_unavailable")?;
            if !ready.ready || ready.generation != id.generation || ready.operation != id.operation
            {
                return Err("voice_native_invalid_response".into());
            }
            Ok(())
        })
    }
    fn stop(
        &self,
        id: crate::mobile_voice::NativeVoiceId,
    ) -> crate::mobile_voice::Task<'_, Result<(), String>> {
        Box::pin(async move {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Stopped {
                stopped: bool,
            }
            let stopped: Stopped = self
                .handle
                .run_mobile_plugin_async("stopVoice", id)
                .await
                .map_err(|_| "voice_native_unavailable")?;
            if stopped.stopped {
                Ok(())
            } else {
                Err("voice_native_invalid_response".into())
            }
        })
    }
}
#[cfg(target_os = "android")]
pub(crate) fn setup_projection(
    app: &tauri::AppHandle,
    manager: std::sync::Arc<crate::android_screen_share::AndroidScreenShareManager>,
) {
    crate::android_screen_share::install_jni(&manager);
    manager.setup(std::sync::Arc::new(AndroidProjection {
        handle: app.state::<NativeBridge<tauri::Wry>>().0.clone(),
    }));
}
#[cfg(target_os = "android")]
struct AndroidProjection {
    handle: tauri::plugin::PluginHandle<tauri::Wry>,
}
#[cfg(target_os = "android")]
impl crate::android_screen_share::NativeProjection for AndroidProjection {
    fn prepare(
        &self,
        operation: String,
        config: crate::android_screen_share::AndroidScreenShareConfig,
    ) -> crate::android_screen_share::NativeTask<'_, Result<(), ()>> {
        Box::pin(async move {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Scheduled {
                scheduled: bool,
            }
            let reply:Scheduled=self.handle.run_mobile_plugin_async("prepareProjection",serde_json::json!({
                "operation":operation,"max_width":config.max_width,"max_height":config.max_height,
                "target_fps":config.target_fps
            })).await.map_err(|_|())?;
            if reply.scheduled {
                Ok(())
            } else {
                Err(())
            }
        })
    }
    fn stop(&self, operation: String) -> crate::android_screen_share::NativeTask<'_, ()> {
        Box::pin(async move {
            let _: Result<serde_json::Value, _> = self
                .handle
                .run_mobile_plugin_async(
                    "stopProjection",
                    serde_json::json!({"operation":operation}),
                )
                .await;
        })
    }
}
