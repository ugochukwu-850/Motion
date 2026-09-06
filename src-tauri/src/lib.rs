mod audio;
mod audio_capture;
mod detection;

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use tauri::{Emitter, Manager};
use tauri::State;

use audio::index::TranscriptIndex;
use audio::llm::{answer_question, index_all_sessions, MeetingAskResponse};
use audio::pipeline::{run_pipeline, PipelineStatus};
use audio_capture::capture::create_audio_capture;
use audio_capture::types::{AudioCapture, AudioDevice, AudioLevels};

#[derive(Clone, serde::Serialize)]
struct StatusEvent {
    microphone_level: f32,
    microphone_active: bool,
    system_output_level: f32,
    system_output_active: bool,
    meeting_phase: String,
    meeting_confidence: f32,
    meeting_started_at: Option<u64>,
}

#[derive(Clone, serde::Serialize)]
#[allow(dead_code)]
struct SessionStarted {
    session_id: String,
    timestamp: u64,
}

#[derive(Clone, serde::Serialize)]
#[allow(dead_code)]
struct SessionEnded {
    session_id: String,
    timestamp: u64,
}

struct AudioState {
    capture: Mutex<Box<dyn AudioCapture>>,
    status: Arc<Mutex<PipelineStatus>>,
    frame_tx: Mutex<Option<mpsc::SyncSender<audio::types::AudioFrame>>>,
    pipeline_thread: Mutex<Option<JoinHandle<()>>>,
    transcript_index: Arc<Mutex<TranscriptIndex>>,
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

    let (frame_tx, frame_rx) = mpsc::sync_channel(512);
    let status = state.status.clone();
    let pipeline_thread = std::thread::Builder::new()
        .name("motion-audio-pipeline".to_string())
        .spawn(move || run_pipeline(frame_rx, status))
        .map_err(|e| e.to_string())?;

    tracing::info!("calling capture.start");
    match capture.start(Some(frame_tx.clone())) {
        Ok(()) => {
            tracing::info!("capture.start succeeded");
            *state.frame_tx.lock().unwrap() = Some(frame_tx);
            *state.pipeline_thread.lock().unwrap() = Some(pipeline_thread);
            Ok(())
        }
        Err(e) => {
            tracing::error!(error = %e, "capture.start FAILED");
            drop(frame_tx);
            let _ = pipeline_thread.join();
            Err(e.to_string())
        }
    }
}

#[tauri::command]
fn audio_stop(state: State<'_, AudioState>) -> Result<(), String> {
    tracing::info!("audio_stop invoked");
    let mut capture = state.capture.lock().unwrap();
    let result = capture.stop().map_err(|e| {
        tracing::error!(error = %e, "capture.stop FAILED");
        e.to_string()
    });

    *state.frame_tx.lock().unwrap() = None;
    if let Some(handle) = state.pipeline_thread.lock().unwrap().take() {
        let _ = handle.join();
    }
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
    const ACTIVE_RMS: f32 = 0.003;
    status.microphone.level = levels.microphone;
    status.microphone.active = levels.microphone >= ACTIVE_RMS;
    status.microphone.frames_received = levels.microphone_frames;
    status.system_output.level = levels.system_output;
    status.system_output.active = levels.system_output >= ACTIVE_RMS;
    status.system_output.frames_received = levels.system_output_frames;
    status
}

#[tauri::command]
fn meeting_ask(
    state: State<'_, AudioState>,
    question: String,
    session_id: Option<String>,
) -> Result<MeetingAskResponse, String> {
    answer_question(&state.transcript_index, session_id.as_deref(), &question)
}

#[tauri::command]
fn meeting_index(state: State<'_, AudioState>) -> Result<usize, String> {
    index_all_sessions(&state.transcript_index)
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

    let transcript_index = audio::index::create_index()
        .map(|idx| {
            tracing::info!("Transcript index created");
            idx
        })
        .unwrap_or_else(|e| {
            tracing::error!(error = %e, "Failed to create transcript index");
            Arc::new(Mutex::new(TranscriptIndex::new().unwrap()))
        });

    tracing::info!("tauri builder starting");
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AudioState {
            capture: Mutex::new(capture),
            status: Arc::new(Mutex::new(PipelineStatus::default())),
            frame_tx: Mutex::new(None),
            pipeline_thread: Mutex::new(None),
            transcript_index,
        })
        .invoke_handler(tauri::generate_handler![
            audio_list_devices,
            audio_start,
            audio_stop,
            audio_get_levels,
            audio_get_status,
            meeting_ask,
            meeting_index,
        ])
        .setup(|app| {
            if let Some(main_window) = app.get_webview_window("main") {
                let window = main_window.clone();
                let state = app.state::<AudioState>();
                let status = state.status.clone();

                let _handle = std::thread::spawn(move || {
                    tracing::info!("Background status emitter starting");
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(1000));
                        if let Ok(status) = status.lock() {
                            let event = StatusEvent {
                                microphone_level: status.microphone.level,
                                microphone_active: status.microphone.active,
                                system_output_level: status.system_output.level,
                                system_output_active: status.system_output.active,
                                meeting_phase: format!("{:?}", status.meeting.phase).to_lowercase(),
                                meeting_confidence: status.meeting.confidence,
                                meeting_started_at: status.meeting.started_at_ms,
                            };
                            let _ = window.emit("status-update", &event);
                        }
                    }
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
