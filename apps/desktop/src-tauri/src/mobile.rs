#[cfg(target_os = "android")]
use tauri::Manager;
use tauri::{plugin::TauriPlugin, Runtime};

#[cfg(target_os = "android")]
struct NativeBridge<R: Runtime>(tauri::plugin::PluginHandle<R>);

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("lanvox-native")
        .setup(|_app, _api| {
            #[cfg(target_os = "android")]
            _app.manage(NativeBridge(
                _api.register_android_plugin("com.ygvlive.lanvox", "LanVoxPlugin")?,
            ));
            Ok(())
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
