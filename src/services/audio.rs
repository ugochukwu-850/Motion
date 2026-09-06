use serde::de::DeserializeOwned;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
pub enum AudioSource {
    Microphone,
    SystemOutput,
}

impl AudioSource {
    pub fn label(&self) -> &'static str {
        match self {
            AudioSource::Microphone => "Microphone",
            AudioSource::SystemOutput => "System output",
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct AudioDevice {
    pub name: String,
    pub id: String,
    pub source: AudioSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MeetingPhase {
    #[default]
    Idle,
    Candidate,
    Active,
}

impl MeetingPhase {
    pub fn label(&self) -> &'static str {
        match self {
            MeetingPhase::Idle => "Idle",
            MeetingPhase::Candidate => "Candidate",
            MeetingPhase::Active => "Active",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
pub struct SourceStatus {
    pub level: f32,
    pub active: bool,
    pub speech: bool,
    pub buffer_ms: u32,
    pub frames_received: u64,
}

#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
pub struct MeetingSnapshot {
    pub phase: MeetingPhase,
    pub confidence: f32,
    pub started_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
pub struct AudioStatus {
    pub microphone: SourceStatus,
    pub system_output: SourceStatus,
    pub meeting: MeetingSnapshot,
}

#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
pub struct AudioLevels {
    pub microphone: f32,
    pub system_output: f32,
    pub microphone_frames: u64,
    pub system_output_frames: u64,
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"])]
    fn invoke(cmd: &str, args: &JsValue) -> js_sys::Promise;
}

async fn call<T: DeserializeOwned>(cmd: &str) -> Result<T, String> {
    let args = JsValue::from(js_sys::Object::new());

    let value = JsFuture::from(invoke(cmd, &args))
        .await
        .map_err(|e| e.as_string().unwrap_or_else(|| format!("{e:?}")))?;

    serde_wasm_bindgen::from_value(value).map_err(|e| e.to_string())
}

pub async fn list_devices() -> Result<Vec<AudioDevice>, String> {
    call("audio_list_devices").await
}

pub async fn start_capture() -> Result<(), String> {
    let _: serde::de::IgnoredAny = call("audio_start").await?;
    Ok(())
}

pub async fn stop_capture() -> Result<(), String> {
    let _: serde::de::IgnoredAny = call("audio_stop").await?;
    Ok(())
}

pub async fn get_status() -> Result<AudioStatus, String> {
    call("audio_get_status").await
}

pub async fn get_levels() -> Result<AudioLevels, String> {
    call("audio_get_levels").await
}
