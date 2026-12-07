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

pub async fn prepare_voice<R: Runtime>(_app: &tauri::AppHandle<R>) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        let _: serde_json::Value = _app
            .state::<NativeBridge<R>>()
            .0
            .run_mobile_plugin_async("prepareVoice", serde_json::json!({}))
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub async fn stop_voice<R: Runtime>(_app: &tauri::AppHandle<R>) {
    #[cfg(target_os = "android")]
    {
        let _: Result<serde_json::Value, _> = _app
            .state::<NativeBridge<R>>()
            .0
            .run_mobile_plugin_async("stopVoice", serde_json::json!({}))
            .await;
    }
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
