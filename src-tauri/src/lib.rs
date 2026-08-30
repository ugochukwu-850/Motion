mod audio;
mod audio_capture;
mod detection;

use std::sync::{Arc, Mutex};
use tauri::State;

use audio::pipeline::PipelineStatus;
use audio_capture::capture::create_audio_capture;
use audio_capture::types::{AudioCapture, AudioDevice, AudioLevels};

struct AudioState {
    capture: Mutex<Box<dyn AudioCapture>>,
    status: Arc<Mutex<PipelineStatus>>,
}

#[tauri::command]
fn audio_list_devices(state: State<'_, AudioState>) -> Vec<AudioDevice> {
    let capture = state.capture.lock().unwrap();
    capture.devices()
}

#[tauri::command]
fn audio_start(state: State<'_, AudioState>) -> Result<(), String> {
    tracing::info!("audio_start invoked");
    let mut capture = state.capture.lock().unwrap();

    if capture.is_running() {
        tracing::info!("capture already running");
        return Ok(());
    }

    tracing::info!("calling capture.start");
    match capture.start() {
        Ok(()) => tracing::info!("capture.start succeeded"),
        Err(e) => {
            tracing::error!(error = %e, "capture.start FAILED");
            return Err(e.to_string());
        }
    }

    Ok(())
}

#[tauri::command]
fn audio_stop(state: State<'_, AudioState>) -> Result<(), String> {
    tracing::info!("audio_stop invoked");
    let mut capture = state.capture.lock().unwrap();
    let result = capture.stop().map_err(|e| {
        tracing::error!(error = %e, "capture.stop FAILED");
        e.to_string()
    });
    *state.status.lock().unwrap() = PipelineStatus::default();
    result
}

#[tauri::command]
fn audio_get_levels(state: State<'_, AudioState>) -> AudioLevels {
    let capture = state.capture.lock().unwrap();
    capture.get_levels()
}

#[tauri::command]
fn audio_get_status(state: State<'_, AudioState>) -> PipelineStatus {
    let levels = {
        let capture = state.capture.lock().unwrap();
        capture.get_levels()
    };

    let mut status = state.status.lock().unwrap().clone();
    // The capture callback reports direct RMS for every PipeWire block. This
    // is deliberately independent of the optional speech-detection pipeline.
    const ACTIVE_RMS: f32 = 0.003;
    status.microphone.level = levels.microphone;
    status.microphone.active = levels.microphone >= ACTIVE_RMS;
    status.microphone.frames_received = levels.microphone_frames;
    status.system_output.level = levels.system_output;
    status.system_output.active = levels.system_output >= ACTIVE_RMS;
    status.system_output.frames_received = levels.system_output_frames;
    status
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_file(true)
        .with_line_number(true)
        .init();

    tracing::info!("=== motion starting ===");
    tracing::info!(xdg_runtime_dir = ?std::env::var("XDG_RUNTIME_DIR"), dbus_session_bus_address = ?std::env::var("DBUS_SESSION_BUS_ADDRESS"), "env check");

    let mut capture = create_audio_capture();
    tracing::info!("audio capture created");

    match capture.init() {
        Ok(()) => tracing::info!("capture init succeeded"),
        Err(e) => {
            tracing::error!(error = %e, "capture init FAILED");
        }
    }

    tracing::info!("tauri builder starting");
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AudioState {
            capture: Mutex::new(capture),
            status: Arc::new(Mutex::new(PipelineStatus::default())),
        })
        .invoke_handler(tauri::generate_handler![
            audio_list_devices,
            audio_start,
            audio_stop,
            audio_get_levels,
            audio_get_status,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
