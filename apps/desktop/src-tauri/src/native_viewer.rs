//! Adapter for the dedicated Windows viewer. The injected loader reads the
//! existing capture/remote decode session; it must not create another session.
//! Commands should call start/stop on a blocking worker, not the UI thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::PreviewSnapshot;
use lanvox_video::{NativeRenderSurface, NativeSurfaceLayout, NativeSurfaceStatus};
use serde::Serialize;

pub(super) enum FrameLoad {
    Pending,
    Invalidated,
    Frame(PreviewSnapshot),
}

pub(super) type FrameLoader =
    Box<dyn FnMut(&str, Option<u64>) -> Result<FrameLoad, String> + Send + 'static>;

#[derive(Debug, Clone, Serialize)]
pub struct NativeViewerStatus {
    pub backend: &'static str,
    pub source: String,
    #[serde(flatten)]
    pub surface: NativeSurfaceStatus,
    pub loader_error: Option<String>,
}

struct Input {
    source: String,
    layout: NativeSurfaceLayout,
    generation: u64,
    loader_error: Option<String>,
}

struct Session {
    input: Arc<Mutex<Input>>,
    surface: Arc<NativeRenderSurface>,
    stopped: Arc<AtomicBool>,
    feeder: Option<JoinHandle<()>>,
}

impl Session {
    fn status(&self) -> NativeViewerStatus {
        let input = self.input.lock().unwrap_or_else(|error| error.into_inner());
        NativeViewerStatus {
            backend: "windows_gdi_cpu",
            source: input.source.clone(),
            surface: self.surface.status(),
            loader_error: input.loader_error.clone(),
        }
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.surface.close();
        if let Some(feeder) = self.feeder.take() {
            feeder.thread().unpark();
            let _ = feeder.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
pub struct NativeViewerManager {
    // One dedicated viewer is supported; this also bounds native thread count.
    // Serializes start/update/stop so racing React effects cannot orphan HWNDs.
    session: Mutex<Option<Session>>,
}

fn validate_window(label: &str) -> Result<(), String> {
    if label == "screen-viewer" {
        Ok(())
    } else {
        Err("native surfaces are restricted to the dedicated screen-viewer window".into())
    }
}

fn validate_source(source: &str) -> Result<(), String> {
    if source.is_empty() || source.len() > 256 || source.chars().any(char::is_control) {
        Err("native viewer source is invalid".into())
    } else {
        Ok(())
    }
}

impl NativeViewerManager {
    /// The command obtains `label` and HWND from its injected WebviewWindow.
    /// Never accept either value from JavaScript arguments.
    pub(super) fn start(
        &self,
        label: &str,
        parent_hwnd: isize,
        source: String,
        layout: NativeSurfaceLayout,
        mut loader: FrameLoader,
    ) -> Result<NativeViewerStatus, String> {
        validate_window(label)?;
        validate_source(&source)?;
        layout.validate()?;
        let mut slot = self
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // An earlier session is fully released before admitting another HWND.
        drop(slot.take());
        let surface = Arc::new(NativeRenderSurface::new(parent_hwnd, layout)?);
        let input = Arc::new(Mutex::new(Input {
            source,
            layout,
            generation: 0,
            loader_error: None,
        }));
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_input = Arc::clone(&input);
        let worker_surface = Arc::clone(&surface);
        let worker_stopped = Arc::clone(&stopped);
        let feeder = thread::Builder::new()
            .name("lanvox-viewer-frames".into())
            .spawn(move || {
                let mut last_timestamp = None;
                let mut generation = 0;
                let mut last_new_frame = Instant::now();
                let mut stale_cleared = false;
                let mut presented: Option<PreviewSnapshot> = None;
                while !worker_stopped.load(Ordering::Acquire) {
                    let (source, visible, next_generation) = {
                        let input = worker_input
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        (
                            input.source.clone(),
                            input.layout.visible
                                && input.layout.width > 0
                                && input.layout.height > 0,
                            input.generation,
                        )
                    };
                    if generation != next_generation {
                        generation = next_generation;
                        last_timestamp = None;
                        last_new_frame = Instant::now();
                        stale_cleared = false;
                    }
                    if !worker_surface.status().active {
                        break;
                    }
                    if presented.as_ref().is_some_and(|frame| !frame.is_current()) {
                        let _ = worker_surface.clear_frame();
                        presented = None;
                        last_timestamp = None;
                    }
                    if !visible {
                        thread::park_timeout(Duration::from_millis(250));
                        continue;
                    }
                    // The loader may acquire an engine lock or bridge an async
                    // read. That wait stays away from both UI and HWND message pump.
                    let loaded = loader(&source, last_timestamp);
                    let mut input = worker_input
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    if input.generation == generation && !worker_stopped.load(Ordering::Acquire) {
                        match loaded {
                            Ok(FrameLoad::Frame(snapshot))
                                if snapshot.is_current()
                                    && Some(snapshot.frame.timestamp_us) != last_timestamp =>
                            {
                                last_timestamp = Some(snapshot.frame.timestamp_us);
                                let valid = snapshot.clone();
                                match worker_surface.submit_frame_checked(
                                    snapshot.frame.clone(),
                                    Arc::new(move || valid.is_current()),
                                ) {
                                    Ok(()) => {
                                        last_new_frame = Instant::now();
                                        stale_cleared = false;
                                        input.loader_error = None;
                                        presented = Some(snapshot);
                                    }
                                    Err(error) => {
                                        input.loader_error = Some(error);
                                        break;
                                    }
                                }
                            }
                            Ok(FrameLoad::Invalidated) => {
                                let _ = worker_surface.clear_frame();
                                presented = None;
                                last_timestamp = None;
                                stale_cleared = true;
                            }
                            Ok(_) => {}
                            Err(error) => {
                                input.loader_error = Some(error);
                            }
                        }
                        if !stale_cleared && last_new_frame.elapsed() >= Duration::from_secs(5) {
                            let _ = worker_surface.clear_frame();
                            stale_cleared = true;
                        }
                    }
                    drop(input);
                    thread::park_timeout(Duration::from_millis(16));
                }
                worker_surface.close();
            })
            .map_err(|error| error.to_string())?;
        let session = Session {
            input,
            surface,
            stopped,
            feeder: Some(feeder),
        };
        let status = session.status();
        *slot = Some(session);
        Ok(status)
    }

    pub fn update(
        &self,
        label: &str,
        source: String,
        layout: NativeSurfaceLayout,
    ) -> Result<NativeViewerStatus, String> {
        validate_window(label)?;
        validate_source(&source)?;
        layout.validate()?;
        let slot = self
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let session = slot.as_ref().ok_or("native viewer has not been started")?;
        {
            let mut input = session
                .input
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if input.source != source {
                input.source = source;
                input.generation = input.generation.wrapping_add(1);
                input.loader_error = None;
                session.surface.clear_frame()?;
            }
            input.layout = layout;
            session.surface.update_layout(layout)?;
        }
        if let Some(feeder) = &session.feeder {
            feeder.thread().unpark();
        }
        Ok(session.status())
    }

    pub fn status(&self, label: &str) -> Result<Option<NativeViewerStatus>, String> {
        validate_window(label)?;
        Ok(self
            .session
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(Session::status))
    }

    pub fn stop(&self, label: &str) -> Result<(), String> {
        validate_window(label)?;
        drop(
            self.session
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take(),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_viewer_rejects_other_windows_and_invalid_sources_without_initializing_windows() {
        let manager = NativeViewerManager::default();
        assert!(manager.stop("main").is_err());
        assert!(manager.status("main").is_err());
        assert!(manager.status("screen-viewer").unwrap().is_none());
        assert!(validate_source("").is_err());
        assert!(validate_source(&"x".repeat(257)).is_err());
        assert!(validate_source("peer\nforged").is_err());
        assert!(validate_source("local").is_ok());
    }
}
